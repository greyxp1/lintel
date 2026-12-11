import argparse
import base64
import fcntl
import hashlib
import json
import os
import re
import select
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import traceback
import zlib
from contextlib import redirect_stderr, redirect_stdout
from functools import cache, partial
from http.client import HTTPException
from io import StringIO
from pathlib import Path
from queue import Empty, Queue
from threading import Thread
from urllib.parse import urlencode
from urllib.request import Request, urlopen


CONFIG = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config") / "lintel"
CLIENT = CONFIG / "youtube-client.json"
OAUTH = CONFIG / "youtube-oauth.json"
SESSION = CONFIG / "youtube-browser.json"
CACHE = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache") / "lintel" / "playlists"
LIBRARY = CACHE.parent / "library.json"
LYRIC_CACHE = CACHE.parent / "lyrics"
ORIGIN = "https://music.youtube.com"
SIGN_IN_URL = (
    "https://accounts.google.com/ServiceLogin?ltmpl=music&service=youtube&passive=true"
    "&continue=https%3A%2F%2Fwww.youtube.com%2Fsignin%3Faction_handle_signin%3Dtrue"
    "%26next%3Dhttps%253A%252F%252Fmusic.youtube.com%252F"
)

class ExpiredSession(Exception):
    pass


class UserError(Exception):
    pass


def signed_in():
    return SESSION.is_file() or (CLIENT.is_file() and OAUTH.is_file())


@cache
def http_session():
    import requests

    session = requests.Session()
    # ytmusicapi only adds its timeout to sessions it creates.
    session.request = partial(session.request, timeout=30)
    return session


def connect_library():
    from ytmusicapi import OAuthCredentials, YTMusic

    # Helpers reuse connections, but cookies from earlier requests could belong to another account.
    http = http_session()
    http.cookies.clear()
    if SESSION.is_file():
        return YTMusic(str(SESSION), requests_session=http)
    data = json.loads(CLIENT.read_text())
    client = OAuthCredentials(data["client_id"], data["client_secret"])
    return YTMusic(str(OAUTH), oauth_credentials=client, requests_session=http)


class Browser:
    def __init__(self, transport):
        self.transport = transport
        self.pending = b""
        self.sequence = 0

    def call(self, method, params=None, session=None):
        self.sequence += 1
        request = {"id": self.sequence, "method": method, "params": params or {}}
        if session is not None:
            request["sessionId"] = session
        self.transport.sendall(json.dumps(request).encode() + b"\0")
        while True:
            while b"\0" not in self.pending:
                chunk = self.transport.recv(65536)
                if not chunk:
                    raise EOFError
                self.pending += chunk
            raw, self.pending = self.pending.split(b"\0", 1)
            response = json.loads(raw)
            if response.get("id") == self.sequence:
                return response.get("result", {})


def browser_session(browser, on_closed):
    with tempfile.TemporaryDirectory(prefix="lintel-login-", dir=os.environ.get("XDG_RUNTIME_DIR")) as profile:
        environment = {
            **os.environ, "XDG_CONFIG_HOME": profile, "XDG_CACHE_HOME": profile,
            "XDG_DATA_HOME": profile, "XDG_STATE_HOME": profile,
        }
        command = [
            browser, f"--user-data-dir={profile}", "--no-first-run",
            "--no-default-browser-check", "--disable-sync", "--disable-background-mode",
        ]
        # Account sign-in runs in a normal browser window. Connect to the dedicated
        # profile only after that window closes, to read the YouTube Music session.
        try:
            subprocess.run(
                [*command, "--new-window", SIGN_IN_URL], env=environment, timeout=600, check=True,
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
        except subprocess.TimeoutExpired as error:
            raise UserError("YouTube Music sign-in timed out.") from error
        except subprocess.CalledProcessError as error:
            raise UserError("The sign-in browser closed unexpectedly.") from error
        on_closed()
        return read_browser_session(command, environment)


def read_browser_session(command, environment):
    local, remote = socket.socketpair()
    with local, remote:
        # Chromium's debugging transport stays on inherited file descriptors.
        fd = remote.fileno()
        redirections = f"3<&{fd} 4>&{fd}"
        if fd > 4:
            redirections += f" {fd}<&-"
        process = subprocess.Popen(
            [
                "sh", "-c", f'exec {redirections}; exec "$@"', "lintel-login",
                # Use Chromium's normal browser mode with an offscreen platform.
                *command, "--ozone-platform=headless", "--disable-gpu",
                "--restore-last-session", "--remote-debugging-pipe", ORIGIN + "/",
            ],
            env=environment, pass_fds=(fd,), stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        remote.close()
        with process:
            local.settimeout(8)
            connection = Browser(local)
            try:
                return wait_for_session(connection, process)
            except (EOFError, TimeoutError) as error:
                raise UserError("Could not load the YouTube Music session. Try signing in again.") from error
            finally:
                if process.poll() is None:
                    try:
                        local.settimeout(0.5)
                        connection.call("Browser.close")
                    except (OSError, EOFError):
                        pass
                    try:
                        process.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        process.kill()


def wait_for_session(browser, process):
    target_id = None
    session = None
    deadline = time.monotonic() + 15
    while process.poll() is None and time.monotonic() < deadline:
        targets = browser.call("Target.getTargets").get("targetInfos", [])
        pages = [target for target in targets if target["type"] == "page"]
        for target in pages:
            if not target["url"].startswith(ORIGIN + "/"):
                continue
            if target["targetId"] != target_id:
                attached = browser.call("Target.attachToTarget", {
                    "targetId": target["targetId"], "flatten": True,
                })
                session = attached.get("sessionId")
                if session is None:
                    continue
                target_id = target["targetId"]
            result = browser.call("Runtime.evaluate", {
                "expression": """location.origin === 'https://music.youtube.com' &&
                    window.ytcfg?.get('LOGGED_IN') && ({
                        account: ytcfg.get('SESSION_INDEX') ?? 0,
                        page: ytcfg.get('DELEGATED_SESSION_ID')
                    })""",
                "returnByValue": True,
            }, session)
            identity = result.get("result", {}).get("value")
            if not isinstance(identity, dict):
                continue
            cookies = browser.call("Network.getCookies", {
                "urls": [ORIGIN + "/youtubei/v1/browse"],
            }, session).get("cookies", [])
            if not any(cookie["name"] == "__Secure-3PAPISID" for cookie in cookies):
                continue
            headers = {
                "Authorization": "SAPISIDHASH",
                "Origin": ORIGIN,
                "X-Goog-AuthUser": str(identity["account"]),
                "Cookie": "; ".join(f'{cookie["name"]}={cookie["value"]}' for cookie in cookies),
            }
            if identity.get("page"):
                headers["X-Goog-PageId"] = identity["page"]
            return headers
        time.sleep(0.5)
    raise EOFError


def login(on_closed):
    from ytmusicapi import YTMusic

    browser = os.getenv("LINTEL_LOGIN_BROWSER") or next(
        (path for name in ("chromium", "google-chrome", "helium") if (path := shutil.which(name))),
        None,
    )
    if not browser:
        raise FileNotFoundError("Set LINTEL_LOGIN_BROWSER to a Chromium browser")
    headers = browser_session(browser, on_closed)
    client = YTMusic(headers)
    playlists = library_playlists(client)
    visitor = client.base_headers.get("X-Goog-Visitor-Id")
    if visitor:
        headers["X-Goog-Visitor-Id"] = visitor
    library = [playlist(item) for item in playlists if item.get("playlistId")]
    with (CONFIG / "youtube.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if CACHE.is_dir():
            shutil.rmtree(CACHE)
        LIBRARY.unlink(missing_ok=True)
        save_json(SESSION, headers)
        save_cache(LIBRARY, library)
    return library


def playlist(item):
    thumbnails = item.get("thumbnails") or []
    return {
        "ID": item["playlistId"],
        "Name": item.get("title") or "Playlist",
        "Art": thumbnails[-1]["url"] if thumbnails else "",
    }


def library_playlists(client):
    playlists = client.get_library_playlists(limit=None)
    if not playlists:
        # ytmusicapi also returns an empty list for YouTube's signed-out page.
        try:
            client.get_account_info()
        except KeyError as error:
            raise ExpiredSession from error
    return playlists


def logout():
    SESSION.unlink(missing_ok=True)
    OAUTH.unlink(missing_ok=True)
    LIBRARY.unlink(missing_ok=True)
    if CACHE.is_dir():
        shutil.rmtree(CACHE)


def cache_file(directory, item_id):
    return directory / hashlib.sha256(item_id.encode()).hexdigest()


def cached_playlist(path):
    try:
        if time.time() - path.stat().st_mtime < 86400:
            return json.loads(path.read_text())
    except (OSError, ValueError):
        pass
    return None


def save_json(path, value):
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=path.parent) as temp:
        saved = Path(temp) / "data.json"
        saved.write_text(json.dumps(value, ensure_ascii=False))
        saved.replace(path)


def song(item):
    thumbnails = item.get("thumbnails") or []
    return {
        "ID": item["videoId"],
        "Title": item.get("title") or "Unknown track",
        "Artist": ", ".join(artist["name"] for artist in item.get("artists") or []),
        "Art": thumbnails[-1]["url"] if thumbnails else "",
        "Seconds": item.get("duration_seconds") or 0,
    }


def fetch_playlist(yt, playlist_id, first_page=False):
    result = yt.get_playlist(playlist_id, limit=1 if first_page else None)
    return {
        "Playlist": {
            **playlist({**result, "playlistId": playlist_id}),
            "Partial": first_page,
        },
        "Songs": [
            {**song(item), "SetVideoId": item.get("setVideoId")}
            for item in result["tracks"]
            if item.get("videoId") and item.get("isAvailable", True)
        ],
    }


def save_cache(path, value):
    try:
        save_json(path, value)
    except OSError:
        pass


def remove_song(yt, playlist_id, video_id):
    path = cache_file(CACHE, playlist_id)
    cached = cached_playlist(path)
    if cached is not None and remove_entry(yt, playlist_id, video_id, cached):
        save_cache(path, cached)
        return cached
    fresh = fetch_playlist(yt, playlist_id)
    if not remove_entry(yt, playlist_id, video_id, fresh):
        raise UserError("The track is missing or this playlist isn’t editable.")
    save_cache(path, fresh)
    return fresh


def remove_entry(yt, playlist_id, video_id, reply):
    from ytmusicapi.exceptions import YTMusicServerError

    songs = reply["Songs"]
    for index, entry in enumerate(songs):
        if entry["ID"] != video_id or not entry.get("SetVideoId"):
            continue
        try:
            result = yt.remove_playlist_items(playlist_id, [{
                "videoId": video_id,
                "setVideoId": entry["SetVideoId"],
            }])
        except YTMusicServerError as error:
            if str(error).startswith(("Server returned HTTP 400:", "Server returned HTTP 404:")):
                return False
            raise
        status = result.get("status") if isinstance(result, dict) else result
        if status == "STATUS_SUCCEEDED":
            songs.pop(index)
            return True
        return False
    return False


def fetch_json(request):
    with urlopen(request, timeout=3) as response:
        return json.loads(response.read(1_000_000))


def kugou_request(method, **params):
    query = urlencode({**params, "ver": 1, "client": "pc"})
    return fetch_json(f"https://lyrics.kugou.com/{method}?{query}")


def parse_krc(content):
    encoded = base64.b64decode(content, validate=True)
    if not encoded.startswith(b"krc1"):
        return []
    # KRC wraps a zlib stream with a repeating XOR mask after its four-byte signature.
    mask = b"@Gaw^2tGQ61-\xce\xd2ni"
    packed = bytes(byte ^ mask[index % len(mask)] for index, byte in enumerate(encoded[4:]))
    stream = zlib.decompressobj()
    sheet = stream.decompress(packed, 1_000_000)
    if not stream.eof:
        return []
    return parse_timed_lyrics(sheet.decode("utf-8-sig"), relative=True)


def parse_timed_lyrics(sheet, *, relative):
    stamp = re.compile(r"<(\d+),(\d+),-?\d+>" if relative else r"\((\d+),(\d+),-?\d+\)")
    lines = []
    for row in sheet.splitlines():
        header = re.fullmatch(r"\[(\d+),(\d+)\](.*)", row)
        if not header:
            continue
        start, length = map(int, header.group(1, 2))
        pieces = stamp.split(header[3])
        fragments = [pieces[0]]
        words, offset = [], len(pieces[0].encode())
        for at, span, fragment in zip(pieces[1::3], pieces[2::3], pieces[3::3], strict=True):
            fragments.append(fragment)
            offset += len(fragment.encode())
            opened = int(at) + (start if relative else 0)
            if fragment.strip():
                words.append({"start": opened / 1000, "end": (opened + int(span)) / 1000,
                              "end_byte": offset})
        if words:
            lines.append({"text": "".join(fragments), "start": start / 1000,
                          "end": (start + length) / 1000, "words": words})
    return lines


def normalized(text):
    return "".join(char for char in text.casefold() if char.isalnum())


def recording_title(title):
    # Credits and video decorations do not identify the recording version.
    title = re.sub(r"\s*[\[(](?:(?:feat\.?|ft\.?|featuring)\s+[^)\]]+|official (?:music )?video|official audio|lyrics?)[)\]]",
                   "", title, flags=re.IGNORECASE)
    return re.sub(r"\s+[-–—]\s+(?:feat\.?|ft\.?|featuring)\s+.+$", "", title,
                  flags=re.IGNORECASE).strip()


def artist_names(artist):
    parts = re.split(r"[,;&、]|\s+(?:feat\.?|ft\.?|featuring)\s+", artist, flags=re.IGNORECASE)
    return {name for part in parts if (name := normalized(part))}


def lrc_lines(text):
    lines = []
    for row in text.splitlines():
        stamp = re.fullmatch(r"\[(\d+):(\d+(?:\.\d+)?)\]\s*(.+)", row)
        if stamp:
            lines.append({"text": stamp[3], "start": int(stamp[1]) * 60 + float(stamp[2])})
    return sorted(lines, key=lambda line: line["start"])


def lrclib_lyrics(title, artist, duration):
    result = lrclib_match(title, artist, duration)
    if result is None and (parts := re.fullmatch(r"(.+?)\s+[-–—]\s+(.+)", title)):
        # Video uploads can credit the uploader while naming the artist in the title.
        result = lrclib_match(parts[2], parts[1], duration)
    return result


def lrclib_match(title, artist, duration):
    query = urlencode({"track_name": title, "artist_name": artist})
    request = Request("https://lrclib.net/api/search?" + query, headers={"User-Agent": "Lintel"})
    matches = fetch_json(request)
    wanted = artist_names(artist)
    best = None
    instrumental = False
    for item in matches:
        if normalized(recording_title(item.get("trackName") or "")) != normalized(title):
            continue
        common = wanted & artist_names(item.get("artistName") or "")
        drift = abs((item.get("duration") or 0) - duration)
        if not common or drift > 3:
            continue
        instrumental |= common == wanted and item.get("instrumental") is True
        if lines := lrc_lines(item.get("syncedLyrics") or ""):
            score = (-len(common), drift)
            if best is None or score < best[0]:
                best = (score, lines)
    if best:
        return {"source": "LRCLIB", "lines": best[1]}
    if instrumental:
        return {"source": "LRCLIB", "instrumental": True, "lines": []}


def netease_request(path, **params):
    url = f"https://music.163.com/api/{path}?{urlencode(params)}"
    request = Request(url, headers={"Referer": "https://music.163.com", "User-Agent": "Lintel"})
    return fetch_json(request)


def netease_lyrics(title, artist, duration):
    artists = artist_names(artist)
    if not artists:
        return None
    try:
        reply = netease_request("search/get", s=f"{title} {artist}", type=1, limit=5)
    except (OSError, ValueError):
        return None
    matches = []
    for song in (reply.get("result") or {}).get("songs") or []:
        try:
            names = set().union(*(artist_names(person["name"]) for person in song["artists"]))
            drift = abs(song["duration"] / 1000 - duration)
            if normalized(recording_title(song["name"])) == normalized(title) and artists & names and drift <= 3:
                matches.append((-len(names & artists), drift, song["id"]))
        except (KeyError, TypeError, AttributeError):
            continue
    for _, _, song in sorted(matches)[:2]:
        try:
            reply = netease_request("song/lyric/v1", id=song, cp="false",
                                    lv=0, tv=0, rv=0, kv=0, yv=0, ytv=0, yrv=0)
            lines = parse_timed_lyrics((reply.get("yrc") or {}).get("lyric") or "", relative=False)
            if lines:
                return {"source": "NetEase", "lines": lines}
        except (OSError, ValueError, TypeError, AttributeError):
            continue
    return None


def kugou_lyrics(title, artist, duration):
    try:
        length = round(duration * 1000)
        response = kugou_request("search", man="yes", keyword=f"{artist} - {title}", duration=length)
        matches = [
            item for item in response.get("candidates", [])
            if item.get("krctype") == 2
            and normalized(recording_title(item["song"])) == normalized(title)
            and artist_names(item["singer"]) & artist_names(artist)
            and abs(item["duration"] - length) <= 3000
        ]
        match = min(matches, key=lambda item: abs(item["duration"] - length), default=None)
        if match:
            reply = kugou_request("download", id=match["id"], accesskey=match["accesskey"],
                                  fmt="krc", charset="utf8")
            lines = parse_krc(reply.get("content", ""))
            if lines:
                return {"source": "Kugou", "lines": lines}
    except (OSError, ValueError, KeyError, TypeError, zlib.error):
        pass
    return None


def word_lyrics(title, artist, duration):
    if not (title and artist and duration > 0):
        return None
    title = recording_title(title)
    replies = Queue()

    def lookup(provider):
        result = None
        try:
            result = provider(title, artist, duration)
        except (HTTPException, OSError, ValueError, KeyError, TypeError, AttributeError, zlib.error):
            pass
        finally:
            replies.put(result)

    for provider in (netease_lyrics, kugou_lyrics, lrclib_lyrics):
        Thread(target=lookup, args=(provider,), daemon=True).start()
    deadline = time.monotonic() + 5
    best = None
    for _ in range(3):
        try:
            result = replies.get(timeout=max(0, deadline - time.monotonic()))
        except Empty:
            break
        if result and any(line.get("words") for line in result["lines"]):
            return result
        if result and (best is None or result["lines"]):
            best = result
    return best


def song_lyrics(yt, args):
    from ytmusicapi.exceptions import YTMusicServerError

    lyrics_id = yt.get_watch_playlist(videoId=args.video_id).get("lyrics")
    if not lyrics_id:
        return None
    if args.title is None:
        return yt.get_lyrics(lyrics_id)
    try:
        reply = yt.get_lyrics(lyrics_id, timestamps=True)
    except (KeyError, YTMusicServerError):
        reply = None
    if not reply:
        reply = yt.get_lyrics(lyrics_id)
    if not reply:
        return None
    lines = ([{"text": line.text, "start": line.start_time / 1000,
               "end": line.end_time / 1000} for line in reply["lyrics"] if line.text.strip()]
             if reply["hasTimestamps"]
             else [{"text": line} for line in reply["lyrics"].strip().splitlines()])
    return {"source": (reply.get("source") or "YouTube Music").removeprefix("Source: "), "lines": lines}


def handle(yt, args):
    if args.command == "library":
        return [playlist(item) for item in library_playlists(yt)
                if item.get("playlistId")]
    if args.command == "playlist":
        reply = fetch_playlist(yt, args.playlist_id, args.first_page)
        if not args.first_page:
            save_cache(cache_file(CACHE, args.playlist_id), reply)
        return reply
    if args.command == "search":
        return [song(item) for item in yt.search(args.query, filter="songs", limit=20)
                if item.get("videoId")]
    if args.command == "lyrics":
        return song_lyrics(yt, args)
    if args.command == "remove":
        return remove_song(yt, args.playlist_id, args.video_id)
    result = yt.add_playlist_items(args.playlist_id, [args.video_id])
    status = result.get("status") if isinstance(result, dict) else result
    if status != "STATUS_SUCCEEDED":
        raise UserError("YouTube Music rejected the playlist change.")
    try:
        cache_file(CACHE, args.playlist_id).unlink(missing_ok=True)
    except OSError:
        pass
    return None


def read_cached_lyrics(path):
    try:
        age = time.time() - path.stat().st_mtime
        reply = json.loads(path.read_text())
        # Retry misses recorded before checking the artist named in upload titles.
        if reply["result"] is None and not reply.get("upload_title_checked"):
            return None
        if age < (30 * 86400 if reply["word_timed"] else 86400):
            return reply
    except (OSError, ValueError, KeyError, TypeError):
        pass
    return None


def keep_lyrics(path, result):
    try:
        word_timed = any(line.get("words") for line in (result or {}).get("lines", []))
        save_json(path, {"word_timed": word_timed, "result": result, "upload_title_checked": True})
        files = [entry for entry in LYRIC_CACHE.iterdir() if entry.is_file()]
        if len(files) > 128:
            for entry in sorted(files, key=lambda item: item.stat().st_mtime)[:-128]:
                entry.unlink(missing_ok=True)
    except OSError:
        pass


def main(argv=None):
    parser = argparse.ArgumentParser(prog="lintel music", description="YouTube Music library")
    sub = parser.add_subparsers(dest="command", required=True)
    login_command = sub.add_parser("login", help="Connect YouTube Music in your browser")
    login_command.add_argument("--library", action="store_true", help=argparse.SUPPRESS)
    sub.add_parser("logout", help="Remove the saved YouTube Music session")
    sub.add_parser("library", help="List saved playlists")
    listing = sub.add_parser("playlist", help="List playable tracks in a playlist")
    listing.add_argument("playlist_id")
    listing.add_argument("--prefer-cache", action="store_true", help=argparse.SUPPRESS)
    listing.add_argument("--first-page", action="store_true", help=argparse.SUPPRESS)
    sub.add_parser("search", help="Search for songs").add_argument("query")
    lyrics = sub.add_parser("lyrics", help="Read lyrics for a video ID")
    lyrics.add_argument("video_id")
    lyrics.add_argument("--title", help=argparse.SUPPRESS)
    lyrics.add_argument("--artist", default="", help=argparse.SUPPRESS)
    lyrics.add_argument("--duration", type=float, default=0, help=argparse.SUPPRESS)
    for name, help_text in [("add", "Add a track to a playlist"), ("remove", "Remove a track from a playlist")]:
        command = sub.add_parser(name, help=help_text)
        command.add_argument("playlist_id")
        command.add_argument("video_id")
    args = parser.parse_args(argv)

    os.umask(0o077)
    if args.command not in ("login", "logout") and not signed_in():
        print("Sign in to see saved playlists", file=sys.stderr)
        return 3
    CONFIG.mkdir(mode=0o700, parents=True, exist_ok=True)
    try:
        if args.command == "login":
            playlists = login(lambda: print(flush=True) if args.library else None)
            if args.library:
                print(json.dumps(playlists, ensure_ascii=False))
        else:
            lyric_path = None
            timed = None
            if args.command == "lyrics" and args.title and args.artist and args.duration > 0:
                lyric_path = cache_file(LYRIC_CACHE, args.video_id)
                cached = read_cached_lyrics(lyric_path)
                if cached is not None:
                    print(json.dumps(cached["result"], ensure_ascii=False))
                    return 0
                timed = word_lyrics(args.title, args.artist, args.duration)
                if timed and timed["lines"]:
                    keep_lyrics(lyric_path, timed)
                    print(json.dumps(timed, ensure_ascii=False))
                    return 0
            with (CONFIG / "youtube.lock").open("a") as lock:
                reading_browser = SESSION.is_file() and args.command in (
                    "library", "playlist", "search", "lyrics",
                )
                fcntl.flock(lock, fcntl.LOCK_SH if reading_browser else fcntl.LOCK_EX)
                if args.command == "logout":
                    logout()
                    return 0
                if reading_browser and not SESSION.is_file():
                    fcntl.flock(lock, fcntl.LOCK_EX)
                if not signed_in():
                    print("Sign in to see saved playlists", file=sys.stderr)
                    return 3
                if args.command == "playlist" and args.prefer_cache:
                    cached = cached_playlist(cache_file(CACHE, args.playlist_id))
                    if cached is not None:
                        print(json.dumps(cached, ensure_ascii=False))
                        return 0
                client = connect_library()
                try:
                    result = handle(client, args)
                except ExpiredSession:
                    LIBRARY.unlink(missing_ok=True)
                    raise
                if args.command == "lyrics" and not result:
                    result = timed
                if args.command == "library":
                    save_cache(LIBRARY, result)
                if SESSION.is_file():
                    headers = json.loads(SESSION.read_text())
                    visitor = client.base_headers.get("X-Goog-Visitor-Id")
                    if visitor and not headers.get("X-Goog-Visitor-Id"):
                        headers["X-Goog-Visitor-Id"] = visitor
                        save_cache(SESSION, headers)
                if lyric_path is not None:
                    keep_lyrics(lyric_path, result)
                print(json.dumps(result, ensure_ascii=False))
    except UserError as error:
        print(error, file=sys.stderr)
        return 1
    except ExpiredSession:
        print("YouTube Music sign-in expired", file=sys.stderr)
        return 4
    except (KeyboardInterrupt, EOFError):
        print("Sign-in cancelled", file=sys.stderr)
        return 1
    except FileNotFoundError:
        print("Could not start the sign-in browser.", file=sys.stderr)
        return 1
    except Exception:  # noqa: BLE001 - third-party failures share this CLI error
        print("YouTube Music request failed. Check your connection or sign in again.", file=sys.stderr)
        return 1
    return 0


def serve():
    # Lintel reuses this process for library requests until it has been idle for a minute.
    while select.select([sys.stdin], [], [], 60)[0] and (line := sys.stdin.buffer.readline()):
        out, err = StringIO(), StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            try:
                code = main(json.loads(line))
            except SystemExit as error:
                code = error.code
            except BaseException as error:  # noqa: BLE001 - the helper must keep replying
                code = 1
                print(traceback.format_exception_only(error)[-1], end="", file=sys.stderr)
        print(json.dumps({"code": code, "out": out.getvalue(), "err": err.getvalue()}), flush=True)


if __name__ == "__main__":
    sys.exit(serve() if sys.argv[1:] == ["serve"] else main())

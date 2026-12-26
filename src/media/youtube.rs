pub mod catalog;
use std::cell::RefCell;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;

use curl::easy::{Easy, List};
use gio::glib::{self, ChecksumType};
use rustix::fs::{FlockOperation, flock};
use serde_json::{Value, json};

use super::{Library, Playlist, PlaylistReply, Song};
use crate::{Result, state};

pub const ORIGIN: &str = "https://music.youtube.com";
const EXPIRED: &str = "YouTube Music session expired";
const SIGN_IN: &str = "Sign in to see saved playlists";

pub fn signed_in() -> bool {
  config("youtube-browser.json").is_file()
    || (config("youtube-client.json").is_file() && config("youtube-oauth.json").is_file())
}

pub fn config(name: &str) -> PathBuf {
  glib::user_config_dir().join("lintel").join(name)
}

pub fn cache(name: &str) -> PathBuf {
  glib::user_cache_dir().join("lintel").join(name)
}

pub fn cache_file(dir: &str, id: &str) -> PathBuf {
  cache(dir).join(
    glib::compute_checksum_for_string(ChecksumType::Sha256, id)
      .unwrap()
      .as_str(),
  )
}

pub fn recent(path: &Path, days: u64) -> bool {
  path
    .metadata()
    .and_then(|m| m.modified())
    .ok()
    .and_then(|t| t.elapsed().ok())
    .is_some_and(|age| age.as_secs() < days * 86400)
}

pub fn save(path: &Path, value: &impl serde::Serialize) -> Result<()> {
  fs::create_dir_all(path.parent().unwrap())?;
  glib::file_set_contents_full(
    path,
    &serde_json::to_vec(value)?,
    glib::FileSetContentsFlags::CONSISTENT,
    0o600,
  )?;
  Ok(())
}

fn lock(write: bool) -> Result<File> {
  fs::create_dir_all(config(""))?;
  let file = File::options()
    .create(true)
    .append(true)
    .open(config("youtube.lock"))?;
  flock(
    &file,
    if write {
      FlockOperation::LockExclusive
    } else {
      FlockOperation::LockShared
    },
  )?;
  Ok(file)
}

fn clear() -> Result<()> {
  for name in ["youtube-browser.json", "youtube-oauth.json"] {
    fs::remove_file(config(name)).or_else(ignore_missing)?;
  }
  fs::remove_file(cache("library.json")).or_else(ignore_missing)?;
  fs::remove_dir_all(cache("playlists")).or_else(ignore_missing)?;
  Ok(())
}

fn ignore_missing(e: std::io::Error) -> std::io::Result<()> {
  if e.kind() == std::io::ErrorKind::NotFound {
    Ok(())
  } else {
    Err(e)
  }
}

pub fn logout() -> Result<()> {
  let _guard = lock(true)?;
  clear()
}

pub fn request(url: &str, headers: &[String], body: Option<&[u8]>, seconds: u64) -> Result<Value> {
  // Reuse the connection across continuation pages, resetting all request headers.
  thread_local! { static HTTP: RefCell<Easy> = RefCell::new(Easy::new()); }
  HTTP.with_borrow_mut(|http| {
    http.reset();
    http.url(url)?;
    http.timeout(Duration::from_secs(seconds))?;
    http.accept_encoding("")?;
    http.useragent("Lintel")?;
    let mut list = List::new();
    for header in headers {
      list.append(header)?;
    }
    http.http_headers(list)?;
    if let Some(body) = body {
      http.post_fields_copy(body)?;
    }
    let mut bytes = Vec::new();
    let limit = if body.is_none() {
      1_000_000
    } else {
      32_000_000
    };
    {
      let mut transfer = http.transfer();
      transfer.write_function(|chunk| {
        if bytes.len() + chunk.len() > limit {
          return Ok(0);
        }
        bytes.extend_from_slice(chunk);
        Ok(chunk.len())
      })?;
      transfer.perform()?;
    }
    match http.response_code()? {
      200..=299 => Ok(serde_json::from_slice(&bytes)?),
      401 => Err(EXPIRED.into()),
      code => Err(format!("HTTP {code}").into()),
    }
  })
}

pub fn items(value: &Value) -> impl Iterator<Item = &Value> {
  value.as_array().into_iter().flatten()
}

pub fn string(value: &Value) -> &str {
  value.as_str().unwrap_or_default()
}

pub fn find<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
  match value {
    Value::Object(map) => map
      .get(key)
      .or_else(|| map.values().find_map(|v| find(v, key))),
    Value::Array(rows) => rows.iter().find_map(|v| find(v, key)),
    _ => None,
  }
}

fn title(v: &Value) -> String {
  items(&v["runs"]).map(|r| string(&r["text"])).collect()
}

fn art(v: &Value) -> String {
  find(v, "thumbnails")
    .and_then(|a| items(a).last())
    .map(|t| string(&t["url"]).into())
    .unwrap_or_default()
}

pub struct Client {
  auth: Value,
  _lock: Option<File>,
}

impl Client {
  pub fn public() -> Result<Self> {
    if signed_in() {
      Self::open(false)
    } else {
      Ok(Self {
        auth: Value::Null,
        _lock: None,
      })
    }
  }

  pub fn open(write: bool) -> Result<Self> {
    let browser = config("youtube-browser.json");
    let guard = lock(write || !browser.is_file())?;
    let auth = if browser.is_file() {
      state::read(&browser).ok_or(EXPIRED)?
    } else {
      let path = config("youtube-oauth.json");
      let mut token: Value = state::read(&path).ok_or(SIGN_IN)?;
      let now = glib::real_time() / 1_000_000;
      if token["expires_at"].as_f64().unwrap_or_default() < now as f64 + 60. {
        let client: Value = state::read(config("youtube-client.json")).ok_or(SIGN_IN)?;
        let body = json!({
          "client_id":client["client_id"], "client_secret":client["client_secret"],
          "refresh_token":token["refresh_token"], "grant_type":"refresh_token"
        });
        let reply = request(
          "https://oauth2.googleapis.com/token",
          &["Content-Type: application/json".into()],
          Some(&serde_json::to_vec(&body)?),
          30,
        )?;
        token["access_token"] = reply["access_token"].clone();
        token["expires_at"] = json!(now + reply["expires_in"].as_i64().ok_or(EXPIRED)?);
        save(&path, &token)?;
      }
      json!({"Authorization":format!("Bearer {}",token["access_token"].as_str().ok_or(EXPIRED)?)})
    };
    Ok(Self {
      auth,
      _lock: Some(guard),
    })
  }

  pub fn api(&self, endpoint: &str, mut body: Value, mobile: bool) -> Result<Value> {
    let version = glib::DateTime::now_utc()?.format("1.%Y%m%d.01.00")?;
    let (name, version) = if mobile {
      ("ANDROID_MUSIC", "7.21.50")
    } else {
      ("WEB_REMIX", version.as_str())
    };
    body["context"] = json!({
      "client": {"clientName":name,"clientVersion":version,"hl":"en"}, "user":{}
    });
    let mut headers = vec![
      "Content-Type: application/json".into(), format!("Origin: {ORIGIN}"),
      format!("Referer: {ORIGIN}/"),
      "User-Agent: Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/142.0.0.0 Safari/537.36".into()
    ];
    if let Some(cookie) = self.auth["Cookie"].as_str() {
      let key = cookie
        .split(';')
        .find_map(|v| v.trim().strip_prefix("__Secure-3PAPISID="))
        .ok_or(EXPIRED)?;
      let now = glib::real_time() / 1_000_000;
      let hash =
        glib::compute_checksum_for_string(ChecksumType::Sha1, format!("{now} {key} {ORIGIN}"))
          .unwrap();
      headers.push(format!("Authorization: SAPISIDHASH {now}_{hash}"));
      for name in [
        "Cookie",
        "X-Goog-AuthUser",
        "X-Goog-PageId",
        "X-Goog-Visitor-Id",
      ] {
        if let Some(value) = self.auth[name].as_str() {
          headers.push(format!("{name}: {value}"));
        }
      }
    } else if self.auth.is_object() {
      headers.push(format!(
        "Authorization: {}",
        string(&self.auth["Authorization"])
      ));
    }
    let reply = request(
      &format!("{ORIGIN}/youtubei/v1/{endpoint}"),
      &headers,
      Some(&serde_json::to_vec(&body)?),
      30,
    )?;
    if self.auth.is_object()
      && find(&reply["responseContext"], "loggedOut") == Some(&Value::Bool(true))
    {
      return Err(EXPIRED.into());
    }
    Ok(reply)
  }

  fn browse(
    &self,
    id: &str,
    section: &str,
    first: bool,
    mut page: impl FnMut(&Value, &Value),
  ) -> Result<()> {
    let body = json!({"browseId":id});
    let mut reply = self.api("browse", body.clone(), false)?;
    let mut last = String::new();
    loop {
      let data = find(&reply, section)
        .or_else(|| {
          find(
            &reply,
            if section == "gridRenderer" {
              "gridContinuation"
            } else {
              "musicPlaylistShelfContinuation"
            },
          )
        })
        .or_else(|| reply.get("onResponseReceivedActions"))
        .ok_or("Missing YouTube Music listing")?;
      page(&reply, data);
      let token = find(&data["continuations"], "continuation")
        .or_else(|| find(data, "continuationCommand").and_then(|v| v.get("token")))
        .and_then(Value::as_str);
      let Some(token) = token.filter(|_| !first) else {
        break;
      };
      if token == last {
        return Err("Repeated playlist page".into());
      }
      last = token.to_owned();
      reply = if section == "gridRenderer" {
        self.api(
          &format!("browse?ctoken={token}&continuation={token}&type=next"),
          body.clone(),
          false,
        )?
      } else {
        self.api("browse", json!({"continuation":token}), false)?
      };
    }
    Ok(())
  }

  fn lists(&self) -> Result<Vec<Playlist>> {
    let mut lists = Vec::new();
    self.browse(
      "FEmusic_liked_playlists",
      "gridRenderer",
      false,
      |_, data| {
        for item in items(&data["items"]) {
          let row = &item["musicTwoRowItemRenderer"];
          let Some(id) =
            string(&row["navigationEndpoint"]["browseEndpoint"]["browseId"]).strip_prefix("VL")
          else {
            continue;
          };
          lists.push(Playlist {
            id: id.into(),
            name: title(&row["title"]),
            art: art(&row["thumbnailRenderer"]),
            ..Default::default()
          });
        }
      },
    )?;
    if lists.is_empty()
      && find(
        &self.api("account/account_menu", json!({}), false)?,
        "accountName",
      )
      .is_none()
    {
      return Err(EXPIRED.into());
    }
    Ok(lists)
  }

  fn playlist(&self, id: &str, first: bool) -> Result<PlaylistReply> {
    let mut playlist = Playlist {
      id: id.into(),
      partial: first,
      name: "Playlist".into(),
      ..Default::default()
    };
    let mut songs = Vec::new();
    self.browse(
      &format!("VL{}", id.strip_prefix("VL").unwrap_or(id)),
      "musicPlaylistShelfRenderer",
      first,
      |reply, data| {
        if let Some(header) = find(reply, "musicResponsiveHeaderRenderer")
          .or_else(|| find(reply, "musicDetailHeaderRenderer"))
        {
          playlist.name = title(&header["title"]);
          playlist.art = art(&header["thumbnail"]);
        }
        let rows = find(data, "continuationItems").unwrap_or(&data["contents"]);
        songs.extend(items(rows).filter_map(song));
      },
    )?;
    Ok(PlaylistReply { playlist, songs })
  }

  fn edit(&self, id: &str, action: Value) -> Result<()> {
    let reply = self.api(
      "browse/edit_playlist",
      json!({"playlistId":id,"actions":[action]}),
      false,
    )?;
    if reply["status"] != "STATUS_SUCCEEDED" {
      return Err("YouTube Music rejected the playlist change".into());
    }
    Ok(())
  }
}

fn song(item: &Value) -> Option<Song> {
  let row = item.get("musicResponsiveListItemRenderer")?;
  if row["musicItemRendererDisplayPolicy"] == "MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT" {
    return None;
  }
  let column =
    |i: usize| &row["flexColumns"][i]["musicResponsiveListItemFlexColumnRenderer"]["text"];
  let id = row["playlistItemData"]["videoId"]
    .as_str()
    .or_else(|| find(column(0), "videoId")?.as_str())
    .or_else(|| find(&row["overlay"], "videoId")?.as_str())?;
  let mut artist = Vec::new();
  let playlist = row.get("fixedColumns").is_some();
  let mut seconds = 0;
  for text in (1..items(&row["flexColumns"]).count())
    .map(column)
    .chain(std::iter::once(
      &row["fixedColumns"][0]["musicResponsiveListItemFixedColumnRenderer"]["text"],
    ))
  {
    for run in items(&text["runs"]) {
      let name = string(&run["text"]);
      let endpoint = &run["navigationEndpoint"]["browseEndpoint"];
      if !playlist
        && (string(&endpoint["browseId"]).starts_with("UC")
          || find(endpoint, "pageType").is_some_and(|v| v == "MUSIC_PAGE_TYPE_ARTIST"))
      {
        artist.push(name);
      }
      if name.contains(':')
        && let Some(n) = name
          .split(':')
          .try_fold(0i32, |n, s| n.checked_mul(60)?.checked_add(s.parse().ok()?))
      {
        seconds = n;
      }
    }
  }
  if artist.is_empty() {
    let col = (1..items(&row["flexColumns"]).count())
      .map(column)
      .find(|col| {
        items(&col["runs"])
          .any(|run| find(run, "pageType").is_some_and(|v| v == "MUSIC_PAGE_TYPE_ARTIST"))
      })
      .unwrap_or(column(1));
    for run in items(&col["runs"]).step_by(2) {
      let name = string(&run["text"]);
      if !matches!(name, "Song" | "Video" | "Explicit") && !name.contains(':') {
        artist.push(name)
      }
    }
  }
  Some(Song {
    id: id.into(),
    title: title(column(0)),
    artist: artist.join(", "),
    seconds,
    art: art(&row["thumbnail"]),
    set_video_id: row["playlistItemData"]["playlistSetVideoId"]
      .as_str()
      .or_else(|| find(row, "setVideoId")?.as_str())
      .map(str::to_owned),
    ..Default::default()
  })
}

pub fn search(query: &str) -> Result<Vec<Song>> {
  let client = Client::open(false)?;
  let reply = client.api(
    "search",
    json!({"query":query,"params":"EgWKAQIIAWoMEA4QChADEAQQCRAF"}),
    false,
  )?;
  let Some(shelf) = find(&reply, "musicShelfRenderer") else {
    return Ok(vec![]);
  };
  Ok(
    items(&shelf["contents"])
      .filter_map(song)
      .take(20)
      .collect(),
  )
}

pub fn playlists() -> Result<Library> {
  let result = (|| -> Result<_> {
    let client = Client::open(false)?;
    let lists = client.lists()?;
    let _ = save(&cache("library.json"), &lists);
    Ok(lists)
  })();
  match result {
    Ok(lists) => Ok(Library::Connected(lists)),
    Err(e) if e.to_string() == SIGN_IN => Ok(Library::Disconnected),
    Err(e) if e.to_string() == EXPIRED => {
      let _ = fs::remove_file(cache("library.json"));
      Ok(Library::Expired)
    }
    Err(e) => Err(e),
  }
}

pub fn sign_in(closed: impl FnOnce()) -> Result<Library> {
  let auth = super::login::login(closed)?;
  let client = Client { auth, _lock: None };
  let lists = client.lists()?;
  let _guard = lock(true)?;
  clear()?;
  save(&config("youtube-browser.json"), &client.auth)?;
  let _ = save(&cache("library.json"), &lists);
  Ok(Library::Connected(lists))
}

pub fn playlist(id: &str, prefer: bool, first: bool) -> Result<PlaylistReply> {
  let client = Client::open(false)?;
  let path = cache_file("playlists", id);
  if prefer
    && recent(&path, 1)
    && let Some(reply) = state::read(&path)
  {
    return Ok(reply);
  }
  let reply = client.playlist(id, first)?;
  if !first {
    let _ = save(&path, &reply);
  }
  Ok(reply)
}

pub fn add_song(id: &str, song: &str) -> Result<()> {
  let client = Client::open(true)?;
  client.edit(id, json!({"action":"ACTION_ADD_VIDEO","addedVideoId":song}))?;
  let _ = fs::remove_file(cache_file("playlists", id));
  Ok(())
}

pub fn remove(id: &str, song: &str) -> Result<PlaylistReply> {
  let client = Client::open(true)?;
  let path = cache_file("playlists", id);
  for cached in [true, false] {
    let mut reply: PlaylistReply = if cached {
      let Some(reply) = state::read(&path).filter(|_| recent(&path, 1)) else {
        continue;
      };
      reply
    } else {
      client.playlist(id, false)?
    };
    let Some(index) = reply
      .songs
      .iter()
      .position(|s| s.id == song && s.set_video_id.is_some())
    else {
      continue;
    };
    let result=client.edit(id,json!({"action":"ACTION_REMOVE_VIDEO","removedVideoId":song,"setVideoId":reply.songs[index].set_video_id}));
    if cached
      && let Err(e) = &result
      && matches!(
        e.to_string().as_str(),
        "HTTP 400" | "HTTP 404" | "YouTube Music rejected the playlist change"
      )
    {
      continue;
    }
    result?;
    reply.songs.remove(index);
    let _ = save(&path, &reply);
    return Ok(reply);
  }
  Err("The track is missing or this playlist isn’t editable".into())
}

pub fn cli(args: Vec<String>) -> Result<()> {
  if let Err(e) = run_cli(args) {
    let code = match e.to_string().as_str() {
      SIGN_IN => 3,
      EXPIRED => 4,
      _ => return Err(e),
    };
    eprintln!("{e}");
    std::process::exit(code);
  }
  Ok(())
}

fn run_cli(args: Vec<String>) -> Result<()> {
  let args: Vec<_> = args.iter().map(String::as_str).collect();
  let value = match args.as_slice() {
    ["login"] => {
      sign_in(|| {})?;
      return Ok(());
    }
    ["login", "--library"] => {
      let Library::Connected(lists) = sign_in(|| println!())? else {
        unreachable!()
      };
      json!(lists)
    }
    ["logout"] => return logout(),
    ["library"] => match playlists()? {
      Library::Connected(lists) => json!(lists),
      Library::Expired => return Err(EXPIRED.into()),
      Library::Disconnected => return Err(SIGN_IN.into()),
    },
    ["search", query] | ["search", "--", query] => json!(search(query)?),
    ["playlist", id, options @ ..]
      if options
        .iter()
        .all(|s| matches!(*s, "--prefer-cache" | "--first-page")) =>
    {
      json!(playlist(
        id,
        options.contains(&"--prefer-cache"),
        options.contains(&"--first-page")
      )?)
    }
    ["add", id, song] | ["add", "--", id, song] => json!(add_song(id, song)?),
    ["remove", id, song] | ["remove", "--", id, song] => json!(remove(id, song)?),
    ["lyrics", args @ ..] => lyric_args(args)?,
    ["-h" | "--help" | "help"] | [] => {
      println!(
        "Usage: lintel music login|logout|library
       lintel music playlist ID
       lintel music search QUERY
       lintel music lyrics VIDEO
       lintel music add|remove PLAYLIST VIDEO"
      );
      return Ok(());
    }
    _ => return Err("See lintel music --help".into()),
  };
  println!("{value}");
  Ok(())
}

fn lyric_args(args: &[&str]) -> Result<Value> {
  let (mut title, mut artist, mut duration, mut id) = (None, "", 0., None);
  let mut words = args.iter().copied();
  while let Some(arg) = words.next() {
    if arg == "--" {
      if id.is_some() {
        return Err("Expected one video ID".into());
      }
      id = words.next();
      if words.next().is_some() {
        return Err("Expected one video ID".into());
      }
      break;
    }
    if arg.starts_with("--") {
      let (name, value) = match arg.split_once('=') {
        Some(pair) => pair,
        None => (arg, words.next().ok_or("Missing option value")?),
      };
      match name {
        "--title" => title = Some(value),
        "--artist" => artist = value,
        "--duration" => duration = value.parse()?,
        _ => return Err("Unknown lyrics option".into()),
      }
    } else if id.replace(arg).is_some() {
      return Err("Expected one video ID".into());
    }
  }
  let id = id.ok_or("Missing video ID")?;
  let lyrics = super::lyrics(id, title.unwrap_or_default(), artist, duration)?;
  if title.is_some() {
    return Ok(json!(lyrics));
  }
  Ok(lyrics.map_or(Value::Null, |l| {
    json!({
      "source":l.source, "hasTimestamps":false,
      "lyrics":l.lines.iter().map(|l|l.text.as_str()).collect::<Vec<_>>().join("\n")
    })
  }))
}

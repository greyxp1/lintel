use std::collections::HashSet;
use std::io::Read;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use std::{fs, thread};

use gio::glib::{Regex, RegexCompileFlags, RegexMatchFlags};
use serde_json::{Value, json};

use super::youtube::{Client, cache_file, find, items, recent, request, save, string};
use super::{LyricLine, LyricWord, Lyrics};
use crate::{Result, state};

fn line(text: &str, start: Option<f64>) -> LyricLine {
  LyricLine {
    text: text.into(),
    start,
    end: None,
    words: Vec::new(),
  }
}

fn pattern(expression: &str) -> Regex {
  Regex::new(
    expression,
    RegexCompileFlags::empty(),
    RegexMatchFlags::empty(),
  )
  .unwrap()
  .unwrap()
}

fn timed(sheet: &str, relative: bool) -> Vec<LyricLine> {
  let stamp = pattern(if relative {
    r"<(\d+),(\d+),-?\d+>"
  } else {
    r"\((\d+),(\d+),-?\d+\)"
  });
  sheet
    .trim_start_matches('\u{feff}')
    .lines()
    .filter_map(|row| {
      let (header, body) = row.strip_prefix('[')?.split_once(']')?;
      let (start, length) = header.split_once(',')?;
      let start = start.parse::<u32>().ok()? as f64 / 1000.;
      let end = start + length.parse::<u32>().ok()? as f64 / 1000.;
      let mut words = Vec::new();
      // GLib includes the captured start and length before each fragment.
      let parts = stamp.split(body, RegexMatchFlags::empty());
      let (prefix, parts) = parts.split_first()?;
      let mut text = prefix.to_string();
      for [at, span, fragment] in parts.as_chunks::<3>().0 {
        text.push_str(fragment);
        if fragment.trim().is_empty() {
          continue;
        }
        let at = at.parse::<u32>().ok()? as f64 / 1000. + if relative { start } else { 0. };
        words.push(LyricWord {
          start: at,
          end: Some(at + span.parse::<u32>().ok()? as f64 / 1000.),
          end_byte: text.len() as u32,
        });
      }
      (!words.is_empty()).then_some(LyricLine {
        text,
        start: Some(start),
        end: Some(end),
        words,
      })
    })
    .collect()
}

fn clean(title: &str) -> String {
  let credits = pattern(
    r"(?i)\s*[\[(](?:(?:feat\.?|ft\.?|featuring)\s+[^)\]]+|official (?:music )?video|official audio|lyrics?)[)\]]|\s+[-–—]\s+(?:feat\.?|ft\.?|featuring)\s+.+$",
  );
  credits
    .replace_literal(title, 0, "", RegexMatchFlags::empty())
    .unwrap()
    .trim()
    .into()
}

fn normalized(name: &str) -> String {
  name
    .to_lowercase()
    .chars()
    .filter(|c| c.is_alphanumeric())
    .collect()
}

fn names(artist: &str) -> HashSet<String> {
  pattern(r"(?i)[,;&、]|\s+(?:feat\.?|ft\.?|featuring)\s+")
    .split(artist, RegexMatchFlags::empty())
    .iter()
    .map(|name| normalized(name))
    .filter(|s| !s.is_empty())
    .collect()
}

fn query(url: &str) -> Option<Value> {
  let headers = if url.starts_with("https://music.163.com/") {
    vec!["Referer: https://music.163.com".into()]
  } else {
    vec![]
  };
  request(url, &headers, None, 3).ok()
}

fn escape(s: &str) -> String {
  gio::glib::Uri::escape_string(s, None, false).into()
}

fn result(source: &str, lines: Vec<LyricLine>) -> Option<Lyrics> {
  (!lines.is_empty()).then(|| Lyrics {
    lines,
    source: source.into(),
    instrumental: false,
  })
}

fn lrclib(title: &str, artist: &str, duration: f64) -> Option<Lyrics> {
  let reply = query(&format!(
    "https://lrclib.net/api/search?track_name={}&artist_name={}",
    escape(title),
    escape(artist)
  ))?;
  let artists = names(artist);
  let mut instrumental = false;
  let mut best = None;
  for row in items(&reply) {
    let common = artists
      .intersection(&names(string(&row["artistName"])))
      .count();
    let drift = (row["duration"].as_f64().unwrap_or_default() - duration).abs();
    if common == 0
      || drift > 3.
      || normalized(&clean(string(&row["trackName"]))) != normalized(title)
    {
      continue;
    }
    instrumental |= common == artists.len() && row["instrumental"] == true;
    let lines = string(&row["syncedLyrics"])
      .lines()
      .filter_map(|s| {
        let (time, text) = s.strip_prefix('[')?.split_once(']')?;
        let (m, s) = time.split_once(':')?;
        let start = m.parse::<u32>().ok()? as f64 * 60. + s.parse::<f64>().ok()?;
        (start.is_finite() && !text.is_empty()).then(|| line(text.trim_start(), Some(start)))
      })
      .collect();
    let score = (std::cmp::Reverse(common), drift);
    if let Some(lyrics) = result("LRCLIB", lines)
      && best.as_ref().is_none_or(|(s, _)| score < *s)
    {
      best = Some((score, lyrics));
    }
  }
  best.map(|(_, l)| l).or_else(|| {
    instrumental.then(|| Lyrics {
      instrumental: true,
      source: "LRCLIB".into(),
      lines: vec![],
    })
  })
}

fn netease(title: &str, artist: &str, duration: f64) -> Option<Lyrics> {
  let artists = names(artist);
  let reply = query(&format!(
    "https://music.163.com/api/search/get?s={}&type=1&limit=5",
    escape(&format!("{title} {artist}"))
  ))?;
  let mut matches: Vec<_> = items(&reply["result"]["songs"])
    .filter_map(|s| {
      let names = items(&s["artists"])
        .flat_map(|a| names(string(&a["name"])))
        .collect();
      let common = artists.intersection(&names).count();
      let drift = (s["duration"].as_f64()? - duration * 1000.).abs();
      (common > 0 && drift <= 3000. && normalized(&clean(string(&s["name"]))) == normalized(title))
        .then_some((std::cmp::Reverse(common), drift as u32, s["id"].as_u64()?))
    })
    .collect();
  matches.sort_unstable();
  matches.into_iter().take(2).find_map(|(_, _, id)| {
    let reply = query(&format!(
      "https://music.163.com/api/song/lyric/v1?id={id}&cp=false&lv=0&tv=0&rv=0&kv=0&yv=0&ytv=0&yrv=0"
    ))?;
    result("NetEase", timed(string(&reply["yrc"]["lyric"]), false))
  })
}

fn kugou(title: &str, artist: &str, duration: f64) -> Option<Lyrics> {
  let length = (duration * 1000.).round();
  let reply = query(&format!(
    "https://lyrics.kugou.com/search?man=yes&keyword={}&duration={length}&ver=1&client=pc",
    escape(&format!("{artist} - {title}"))
  ))?;
  let artists = names(artist);
  let (_, song) = items(&reply["candidates"])
    .filter_map(|s| {
      let drift = (s["duration"].as_f64()? - length).abs();
      (s["krctype"] == 2
        && drift <= 3000.
        && normalized(&clean(string(&s["song"]))) == normalized(title)
        && !artists.is_disjoint(&names(string(&s["singer"]))))
      .then_some((drift as u32, s))
    })
    .min_by_key(|(drift, _)| *drift)?;
  let id = song["id"].to_string();
  let reply = query(&format!(
    "https://lyrics.kugou.com/download?id={}&accesskey={}&fmt=krc&charset=utf8&ver=1&client=pc",
    escape(id.trim_matches('"')),
    escape(string(&song["accesskey"]))
  ))?;
  let bytes = gio::glib::base64_decode(reply["content"].as_str()?);
  let mut packed = bytes.strip_prefix(b"krc1")?.to_vec();
  for (b, mask) in packed
    .iter_mut()
    .zip(b"@Gaw^2tGQ61-\xce\xd2ni".iter().cycle())
  {
    *b ^= mask;
  }
  let mut sheet = String::new();
  flate2::read::ZlibDecoder::new(packed.as_slice())
    .take(1_000_001)
    .read_to_string(&mut sheet)
    .ok()?;
  if sheet.len() > 1_000_000 {
    return None;
  }
  result("Kugou", timed(&sheet, true))
}

fn external(title: &str, artist: &str, duration: f64) -> Option<Lyrics> {
  let (tx, rx) = mpsc::channel();
  for provider in [kugou, netease, |t: &str, a: &str, d| {
    lrclib(t, a, d).or_else(|| {
      let (a, t) = [" - ", " – ", " — "]
        .into_iter()
        .find_map(|s| t.split_once(s))?;
      lrclib(t, a, d)
    })
  }] {
    let (title, artist, tx) = (clean(title), artist.to_owned(), tx.clone());
    thread::spawn(move || {
      let _ = tx.send(provider(&title, &artist, duration));
    });
  }
  drop(tx);
  let end = Instant::now() + Duration::from_secs(5);
  let mut best = None;
  while let Ok(reply) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
    if let Some(lyrics) = reply {
      if lyrics.lines.iter().any(|l| !l.words.is_empty()) {
        return Some(lyrics);
      }
      best = Some(lyrics);
    }
  }
  best
}

fn youtube(id: &str, mobile: bool) -> Result<Option<Lyrics>> {
  let client = Client::public()?;
  let next = client.api(
    "next",
    json!({
      "videoId": id, "playlistId": format!("RDAMVM{id}"),
      "tunerSettingValue": "AUTOMIX_SETTING_NORMAL", "isAudioOnly": true,
      "enablePersistentPlaylistPanel": true,
      "watchEndpointMusicSupportedConfigs": {"watchEndpointMusicConfig": {
        "hasPersistentPlaylistPanel": true, "musicVideoType": "MUSIC_VIDEO_TYPE_ATV"
      }}
    }),
    false,
  )?;
  let Some(tab) = find(&next, "tabs").and_then(|tabs| {
    items(tabs).find(|t| find(t, "pageType").is_some_and(|v| v == "MUSIC_PAGE_TYPE_TRACK_LYRICS"))
  }) else {
    return Ok(None);
  };
  let Some(id) = find(tab, "browseId") else {
    return Ok(None);
  };
  for timed in [true, false] {
    if timed && !mobile {
      continue;
    }
    let reply = match client.api("browse", json!({"browseId":id}), timed) {
      Err(_) if timed => continue,
      reply => reply?,
    };
    if let Some(rows) = find(&reply, "timedLyricsData") {
      let lines = items(rows)
        .filter_map(|r| {
          let text = r["lyricLine"].as_str()?;
          let time = |key: &str| {
            let v = &r["cueRange"][key];
            Some(
              v.as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .or_else(|| v.as_f64())?
                / 1000.,
            )
          };
          (!text.trim().is_empty()).then(|| LyricLine {
            end: time("endTimeMilliseconds"),
            ..line(text, time("startTimeMilliseconds"))
          })
        })
        .collect();
      return Ok(result(
        find(&reply, "sourceMessage")
          .and_then(Value::as_str)
          .unwrap_or("YouTube Music")
          .trim_start_matches("Source: "),
        lines,
      ));
    }
    if let Some(shelf) = find(&reply, "musicDescriptionShelfRenderer") {
      let source = string(&shelf["footer"]["runs"][0]["text"]).trim_start_matches("Source: ");
      let text = string(&shelf["description"]["runs"][0]["text"]);
      return Ok(result(
        if source.is_empty() {
          "YouTube Music"
        } else {
          source
        },
        text.trim().lines().map(|t| line(t, None)).collect(),
      ));
    }
  }
  Ok(None)
}

pub fn lyrics(id: &str, title: &str, artist: &str, duration: f64) -> Result<Option<Lyrics>> {
  let path = cache_file("lyrics", id);
  let use_cache = !title.is_empty() && !artist.is_empty() && duration > 0.;
  let mut reply = if use_cache
    && let Some(cached) = state::read::<Value>(&path)
    && recent(&path, if cached["word_timed"] == true { 30 } else { 1 })
    && (!cached["result"].is_null() || cached["upload_title_checked"] == true)
  {
    serde_json::from_value(cached["result"].clone())?
  } else {
    let external = use_cache
      .then(|| external(title, artist, duration))
      .flatten();
    let reply = if external.as_ref().is_some_and(|l| !l.lines.is_empty()) {
      external
    } else {
      match youtube(id, !title.is_empty()) {
        Ok(Some(lyrics)) => Some(lyrics),
        Ok(None) => external,
        Err(_) if external.is_some() => external,
        Err(error) => return Err(error),
      }
    };
    if use_cache {
      let word = reply
        .as_ref()
        .is_some_and(|l| l.lines.iter().any(|l| !l.words.is_empty()));
      let _ = save(
        &path,
        &json!({"word_timed":word,"result":reply,"upload_title_checked":true}),
      );
      if let Ok(files) = fs::read_dir(path.parent().unwrap()) {
        let mut files: Vec<_> = files
          .flatten()
          .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
          .collect();
        if files.len() > 128 {
          files.sort_unstable();
          for (_, path) in &files[..files.len() - 128] {
            let _ = fs::remove_file(path);
          }
        }
      }
    }
    reply
  };
  if let Some(l) = &mut reply
    && l.lines.iter().all(|l| l.start.is_some())
  {
    l.lines
      .sort_by(|a, b| a.start.unwrap().total_cmp(&b.start.unwrap()));
  }
  Ok(reply)
}

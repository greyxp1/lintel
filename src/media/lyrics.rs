use std::collections::HashSet;
use std::io::Read;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use std::{fs, thread};

use gio::glib::{Regex, RegexCompileFlags, RegexMatchFlags};
use serde_json::{Value, json};

use super::youtube::{Client, cache_file, find, items, recent, request, save, string};
use super::{LyricLine, LyricWord, Lyrics};
use crate::{Result, process, state};

/// How far apart two sources may be, in seconds, and still agree.
const CLOSE: f64 = 0.5;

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

#[derive(PartialEq)]
enum Timing {
  Krc,
  Yrc,
  Qrc,
}

fn timed(sheet: &str, format: Timing) -> Vec<LyricLine> {
  let stamp = pattern(match format {
    Timing::Krc => r"<(\d+),(\d+),-?\d+>",
    Timing::Yrc => r"\((\d+),(\d+),-?\d+\)",
    Timing::Qrc => r"\((\d+),(\d+)\)",
  });
  let mut first = true;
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
      // QQ puts the time after each fragment.
      let (prefix, parts) = if format == Timing::Qrc {
        ("", parts.as_slice())
      } else {
        let (prefix, parts) = parts.split_first()?;
        (prefix.as_str(), parts)
      };
      let mut text = prefix.to_string();
      for [a, b, c] in parts.as_chunks::<3>().0 {
        let (at, span, fragment) = if format == Timing::Qrc {
          (b, c, a)
        } else {
          (a, b, c)
        };
        text.push_str(fragment);
        if fragment.trim().is_empty() {
          continue;
        }
        let at =
          at.parse::<u32>().ok()? as f64 / 1000. + if format == Timing::Krc { start } else { 0. };
        words.push(LyricWord {
          start: at,
          end: Some(at + span.parse::<u32>().ok()? as f64 / 1000.),
          end_byte: text.len() as u32,
        });
      }
      // The first lines name the song and its writers.
      let credit = text.contains('：') || std::mem::take(&mut first) && text.contains(" - ");
      (!words.is_empty() && !credit).then_some(LyricLine {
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

fn stamped(row: &str) -> Option<LyricLine> {
  let (time, text) = row.strip_prefix('[')?.split_once(']')?;
  let (m, s) = time.split_once(':')?;
  let start = m.parse::<u32>().ok()? as f64 * 60. + s.parse::<f64>().ok()?;
  (start.is_finite() && !text.is_empty()).then(|| line(text.trim_start(), Some(start)))
}

/// Reads lines and words from Apple's markup, without the backing vocals.
fn marked(sheet: &str) -> Option<Vec<LyricLine>> {
  let sheet = roxmltree::Document::parse(sheet).ok()?;
  let time = |node: roxmltree::Node, name| {
    let parts = node.attribute(name)?.split(':');
    parts
      .map(|p| p.parse::<f64>().ok())
      .try_fold(0., |sum, part| Some(sum * 60. + part?))
  };
  let lines = sheet.descendants().filter(|n| n.tag_name().name() == "p");
  let lines = lines.filter_map(|row| {
    let mut text = String::new();
    let mut words = Vec::new();
    for part in row.children() {
      if part.is_text() {
        let space = part.text().unwrap_or_default();
        text.push_str(if text.is_empty() {
          space.trim_start()
        } else {
          space
        });
      } else if let Some(start) = time(part, "begin") {
        text.push_str(part.text().unwrap_or_default());
        words.push(LyricWord {
          start,
          end: time(part, "end"),
          end_byte: text.len() as u32,
        });
      }
    }
    (!text.trim().is_empty()).then(|| LyricLine {
      end: time(row, "end"),
      words,
      ..line(&text, time(row, "begin"))
    })
  });
  Some(lines.collect())
}

fn lead(artist: &str) -> &str {
  artist.split([',', '&']).next().unwrap_or_default().trim()
}

fn better(title: &str, artist: &str, duration: f64) -> Option<Lyrics> {
  let load = |artist: &str| {
    let reply = query(&format!(
      "https://api.betterlyrics.org/getLyrics?s={}&a={}&d={duration:.0}",
      escape(title),
      escape(artist)
    ))?;
    result("Better Lyrics", marked(reply["ttml"].as_str()?)?)
  };
  let lead = lead(artist);
  load(lead).or_else(|| (lead != artist).then(|| load(artist)).flatten())
}

fn red(title: &str, artist: &str, duration: f64) -> Option<Lyrics> {
  let reply = query(&format!(
    "https://lrc.red/api/v1?track={}&artist={}&duration={duration:.0}",
    escape(title),
    escape(lead(artist))
  ))?;
  let artists = names(artist);
  let url = items(&reply["results"]).find_map(|s| {
    let drift = (s["duration"].as_f64()? - duration).abs();
    (drift <= 3.
      && normalized(&clean(string(&s["track_name"]))) == normalized(title)
      && !artists.is_disjoint(&names(string(&s["artist_name"]))))
    .then(|| string(&s["lyricsUrl"]))
    .filter(|url| url.starts_with("https://lrc.red/s/"))
  })?;
  let sheet = process::download(url, "1000000", &[]).ok()?;
  result("lrc.red", marked(&String::from_utf8(sheet.stdout).ok()?)?)
}

fn qq(title: &str, artist: &str, duration: f64) -> Option<Lyrics> {
  let reply = query(&format!(
    "https://api.betterlyrics.org/qq/getLyrics?s={}&a={}&d={duration:.0}",
    escape(title),
    escape(lead(artist))
  ))?;
  // QQ leaves quotes and ampersands in the attribute unescaped, which no XML parser accepts.
  let (_, sheet) = string(&reply["lyrics"]).split_once("LyricContent=\"")?;
  let sheet = sheet
    .rsplit_once("\"/>")?
    .0
    .replace("&quot;", "\"")
    .replace("&apos;", "'")
    .replace("&lt;", "<")
    .replace("&gt;", ">")
    .replace("&amp;", "&");
  result("QQ", timed(&sheet, Timing::Qrc))
}

fn unison(id: &str) -> Option<Lyrics> {
  let reply = query(&format!("https://unison.betterlyrics.org/lyrics?v={id}"))?;
  let data = &reply["data"];
  let sheet = string(&data["lyrics"]);
  let lines = match string(&data["format"]) {
    _ if data["videoId"] != id => return None,
    "ttml" => marked(sheet)?,
    "lrc" => sheet.lines().filter_map(stamped).collect(),
    _ => sheet.lines().map(|text| line(text, None)).collect(),
  };
  result("Unison", lines)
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
      .filter_map(stamped)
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
    result("NetEase", timed(string(&reply["yrc"]["lyric"]), Timing::Yrc))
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
  result("Kugou", timed(&sheet, Timing::Krc))
}

/// Asks every source, allowing the rest a little longer once one has word timing.
fn sources(id: &str, title: &str, artist: &str, duration: f64) -> Result<Option<Lyrics>> {
  type Source = fn(&str, &str, &str, f64) -> std::result::Result<Option<Lyrics>, String>;
  // Ties go to the earlier source.
  const SOURCES: [Source; 8] = [
    |_, t, a, d| Ok(better(t, a, d)),
    |_, t, a, d| Ok(red(t, a, d)),
    |_, t, a, d| Ok(netease(t, a, d)),
    |_, t, a, d| Ok(qq(t, a, d)),
    |_, t, a, d| Ok(kugou(t, a, d)),
    |_, t, a, d| {
      Ok(lrclib(t, a, d).or_else(|| {
        let (a, t) = [" - ", " – ", " — "]
          .into_iter()
          .find_map(|s| t.split_once(s))?;
        lrclib(t, a, d)
      }))
    },
    |id, _, _, _| youtube(id, true).map_err(|e| e.to_string()),
    |id, _, _, _| Ok(unison(id)),
  ];
  let (tx, rx) = mpsc::channel();
  for (rank, source) in SOURCES.into_iter().enumerate() {
    let (id, title, artist, tx) = (id.to_owned(), clean(title), artist.to_owned(), tx.clone());
    thread::spawn(move || {
      let _ = tx.send((rank, source(&id, &title, &artist, duration)));
    });
  }
  drop(tx);
  let mut end = Instant::now() + Duration::from_secs(5);
  let mut found = Vec::new();
  let mut failure = None;
  while let Ok((rank, reply)) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
    match reply {
      Ok(Some(lyrics)) => {
        if worded(&lyrics) {
          end = end.min(Instant::now() + Duration::from_secs(2));
        }
        found.push((rank, lyrics));
      }
      Ok(None) => {}
      Err(e) => failure = Some(e),
    }
  }
  if found.is_empty()
    && let Some(e) = failure
  {
    return Err(e.into());
  }
  found.sort_by_key(|(rank, _)| *rank);
  Ok(choose(
    found.into_iter().map(|(_, lyrics)| lyrics).collect(),
  ))
}

fn worded(lyrics: &Lyrics) -> bool {
  lyrics.lines.iter().any(|l| !l.words.is_empty())
}

/// Takes the source most others agree with, preferring words over lines over untimed text.
fn choose(mut found: Vec<Lyrics>) -> Option<Lyrics> {
  let synced = |l: &Lyrics| l.lines.iter().any(|l| l.start.is_some());
  let words = found.iter().any(worded);
  let mut best: Option<(usize, usize)> = None;
  for (i, lyrics) in found.iter().enumerate() {
    if !synced(lyrics) || worded(lyrics) != words {
      continue;
    }
    let others = found.iter().enumerate().filter(|(j, _)| *j != i);
    let votes = others
      .filter(|(_, other)| ahead(&lyrics.lines, &other.lines).is_some_and(|by| by.abs() < CLOSE))
      .count();
    if best.is_none_or(|(most, _)| votes > most) {
      best = Some((votes, i));
    }
  }
  let Some((votes, i)) = best else {
    let text = found.iter().position(|l| !l.lines.is_empty());
    return (!found.is_empty()).then(|| found.swap_remove(text.unwrap_or(0)));
  };
  let mut lyrics = found.remove(i);
  // Word timing nothing agrees with is moved to where the line timing has it.
  if words
    && votes == 0
    && let Some(by) = found
      .iter()
      .filter(|other| !worded(other))
      .find_map(|other| ahead(&lyrics.lines, &other.lines))
      .filter(|by| by.abs() < 10.)
  {
    for line in &mut lyrics.lines {
      for time in [&mut line.start, &mut line.end].into_iter().flatten() {
        *time -= by;
      }
      for word in &mut line.words {
        word.start -= by;
        word.end = word.end.map(|end| end - by);
      }
    }
  }
  for other in &found {
    uncensor(&mut lyrics.lines, &other.lines);
  }
  Some(lyrics)
}

/// The usual time between the lines two sources share, or nothing if they share too few.
fn ahead(lines: &[LyricLine], other: &[LyricLine]) -> Option<f64> {
  let read = |lines: &[LyricLine]| -> Vec<_> {
    lines
      .iter()
      .filter_map(|l| Some((l.start?, normalized(&l.text))))
      .filter(|(_, text)| text.chars().count() > 5)
      .collect()
  };
  let (lines, other) = (read(lines), read(other));
  let mut apart = Vec::new();
  let mut from = 0;
  for (start, text) in &lines {
    // Choruses repeat, so only the next few lines can be the same one.
    let same = other
      .iter()
      .enumerate()
      .skip(from)
      .take(6)
      .find(|(_, (_, t))| t.starts_with(text) || text.starts_with(t));
    if let Some((i, (at, _))) = same {
      apart.push(start - at);
      from = i + 1;
    }
  }
  apart.sort_by(f64::total_cmp);
  (apart.len() > 3).then(|| apart[apart.len() / 2])
}

/// A word without the punctuation around it.
fn bare(word: &str) -> &str {
  word.trim_matches(|c: char| !c.is_alphanumeric() && c != '*')
}

/// The letters left at either end of a censored word such as "f**k".
fn censored(word: &str) -> Option<(String, String)> {
  let word = bare(word);
  let (start, end) = (word.find('*')?, word.rfind('*')?);
  // A single star within a word hides a letter, while others mark things like "*sighs*".
  let hidden = word.contains("**") || (start == end && start > 0 && end + 1 < word.len());
  hidden.then(|| (normalized(&word[..start]), normalized(&word[end + 1..])))
}

/// Fills in censored words from another source, wherever the words around them are the same.
fn uncensor(lines: &mut [LyricLine], other: &[LyricLine]) {
  let split = |lines: &[LyricLine]| -> Vec<String> {
    let words = lines.iter().flat_map(|line| line.text.split_whitespace());
    words.map(String::from).collect()
  };
  let (words, other) = (split(lines), split(other));
  let hidden: Vec<_> = words.iter().map(|word| censored(word)).collect();
  if other.is_empty() || hidden.iter().all(Option::is_none) {
    return;
  }
  let read = |words: &[String]| -> Vec<_> { words.iter().map(|word| normalized(word)).collect() };
  let (ours, theirs) = (read(&words), read(&other));
  // Exact words count for more, so that a censored one never takes their place.
  let same = |i: usize, j: usize| match &hidden[i] {
    Some((start, end)) => u32::from(
      censored(&other[j]).is_none()
        && theirs[j].len() > start.len() + end.len()
        && theirs[j].starts_with(start.as_str())
        && theirs[j].ends_with(end.as_str()),
    ),
    None => 2 * u32::from(!ours[i].is_empty() && ours[i] == theirs[j]),
  };
  // The longest run of words both sources share, in order.
  let width = other.len() + 1;
  let mut best = vec![0; (words.len() + 1) * width];
  for i in (0..words.len()).rev() {
    for j in (0..other.len()).rev() {
      let score = same(i, j);
      let pair = if score > 0 {
        score + best[(i + 1) * width + j + 1]
      } else {
        0
      };
      best[i * width + j] = pair
        .max(best[(i + 1) * width + j])
        .max(best[i * width + j + 1]);
    }
  }
  let mut pairs = vec![None; words.len()];
  let (mut i, mut j) = (0, 0);
  while i < words.len() && j < other.len() {
    let score = same(i, j);
    if score > 0 && best[i * width + j] == score + best[(i + 1) * width + j + 1] {
      pairs[i] = Some(j);
      (i, j) = (i + 1, j + 1);
    } else if best[i * width + j] == best[(i + 1) * width + j] {
      i += 1;
    } else {
      j += 1;
    }
  }
  let found = |i: usize| {
    hidden[i].as_ref()?;
    let j = pairs[i]?;
    let before = i > 0 && j > 0 && pairs[i - 1] == Some(j - 1);
    let after = pairs.get(i + 1) == Some(&Some(j + 1));
    (before || after).then(|| bare(&other[j]))
  };
  let mut at = 0;
  for line in lines {
    let count = line.text.split_whitespace().count();
    fill(line, (at..at + count).map(found).collect());
    at += count;
  }
}

/// Replaces the words that have a replacement.
fn fill(line: &mut LyricLine, fills: Vec<Option<&str>>) {
  let text = line.text.clone();
  // Going backwards keeps the earlier offsets valid.
  for (word, fill) in text
    .split_whitespace()
    .zip(fills)
    .collect::<Vec<_>>()
    .into_iter()
    .rev()
  {
    let Some(fill) = fill else { continue };
    let word = bare(word);
    let from = word.as_ptr() as usize - text.as_ptr() as usize;
    let to = from + word.len();
    line.text.replace_range(from..to, fill);
    // Each star can have its own time, so a word's pieces are joined.
    let mut start = None;
    line.words.retain_mut(|piece| {
      let end = piece.end_byte as usize;
      if end > from && end < to {
        start.get_or_insert(piece.start);
        return false;
      }
      if end >= to {
        piece.start = start.take().unwrap_or(piece.start);
        piece.end_byte = (end + fill.len() - word.len()) as u32;
      }
      true
    });
  }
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
    && cached["sources_compared"] == true
  {
    serde_json::from_value(cached["result"].clone())?
  } else {
    let reply = if use_cache {
      sources(id, title, artist, duration)?
    } else {
      youtube(id, !title.is_empty())?
    };
    if use_cache {
      let word = reply.as_ref().is_some_and(worded);
      let _ = save(
        &path,
        &json!({"word_timed":word,"result":reply,"sources_compared":true}),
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

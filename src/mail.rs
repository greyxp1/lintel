use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::thread;
use std::time::Duration;

use gio::glib::{self, MainContext};
use serde::{Deserialize, Serialize};

use crate::inbox;
use crate::picker::vault;
use crate::services::Services;
use crate::ui::{Notice, NoticeSection};

const MIN_INTERVAL: u64 = 60;
const MAX_BACKOFF: u64 = 15 * 60;
const INBOX: &str = "imaps://imap.gmail.com:993/INBOX";
const PREFIX: &str = "mail:";
/// Only the newest unread messages are mirrored so a large backlog cannot flood the history.
const WINDOW: usize = 50;

/// UIDs only compare within one account and mailbox `UIDVALIDITY`, so a change to either starts
/// over with a quiet hydration.
#[derive(Deserialize, Serialize)]
struct State {
  account: String,
  uid_validity: u32,
  /// The highest unread UID seen so far, above which new mail pops up.
  last_uid: u32,
}

struct Message {
  uid: u32,
  subject: String,
  sender: String,
  popup: bool,
}

enum Event {
  Message(Message),
  /// Keys of every mirrored message still unread in Gmail.
  Unread(HashSet<String>),
}

pub fn watch(services: Rc<Services>, email: String, password_file: Option<PathBuf>) {
  let (send, receive) = async_channel::bounded::<Event>(64);
  inbox::spawn("mail", move || poll(&email, password_file.as_deref(), &send));
  MainContext::default().spawn_local(async move {
    while let Ok(event) = receive.recv().await {
      let message = match event {
        Event::Message(message) => message,
        Event::Unread(keys) => {
          services.reconcile_local(PREFIX, &keys);
          continue;
        }
      };
      let notice = Notice {
        summary: message.subject,
        body: message.sender,
        source: Some("mail.google.com".to_owned()),
        actions: vec![("default".to_owned(), "Open".to_owned())],
        section: NoticeSection::Email,
        // Opening Gmail leaves the message unread until it is read there.
        resident: true,
        mirrored: true,
        ..Notice::default()
      };
      services.notify_local(
        format!("{PREFIX}{}", message.uid),
        notice,
        message.popup,
        |_| inbox::open_url("https://mail.google.com/mail/u/0/#inbox"),
      );
    }
  });
}

fn state_path() -> PathBuf {
  glib::user_state_dir().join("lintel/mail.json")
}

fn poll(email: &str, password_file: Option<&Path>, send: &async_channel::Sender<Event>) {
  let mut state = std::fs::read(state_path())
    .ok()
    .and_then(|bytes| serde_json::from_slice::<State>(&bytes).ok());
  // Messages already shown in Lintel, whose headers need no new fetch.
  let mut shown = HashSet::<u32>::new();
  let mut backoff = MIN_INTERVAL;
  let mut last_error = String::new();
  loop {
    if password_file.is_none() && !vault::unlocked() {
      thread::sleep(Duration::from_secs(MIN_INTERVAL));
      continue;
    }
    let delay = match sync(email, password_file, &mut state, &mut shown, send) {
      Ok(true) => {
        last_error.clear();
        backoff = MIN_INTERVAL;
        MIN_INTERVAL
      }
      Ok(false) => return,
      Err(error) => {
        if error != last_error {
          eprintln!("Mail: {error}");
          last_error = error;
        }
        let delay = backoff;
        backoff = (backoff * 2).min(MAX_BACKOFF);
        delay
      }
    };
    thread::sleep(Duration::from_secs(delay));
  }
}

/// Mirrors the unread inbox once, returning false when Lintel stopped listening.
fn sync(
  email: &str,
  password_file: Option<&Path>,
  state: &mut Option<State>,
  shown: &mut HashSet<u32>,
  send: &async_channel::Sender<Event>,
) -> Result<bool, String> {
  let login = login(email, password_file)?;
  let search = curl(&format!(
    "{login}{}next\n{login}{}",
    request("STATUS INBOX (UIDVALIDITY)"),
    request(r#"UID SEARCH X-GM-RAW "in:inbox is:unread category:primary""#)
  ))?;
  let search = String::from_utf8_lossy(&search);
  let uid_validity = search
    .lines()
    .filter(|line| line.starts_with("* STATUS"))
    .find_map(|line| word_after(line, "UIDVALIDITY")?.parse::<u32>().ok())
    .ok_or("missing UIDVALIDITY")?;
  if state
    .as_ref()
    .is_some_and(|state| state.account != email || state.uid_validity != uid_validity)
  {
    *state = None;
    shown.clear();
  }
  let mut unread: Vec<u32> = search
    .lines()
    .filter_map(|line| line.strip_prefix("* SEARCH"))
    .flat_map(str::split_whitespace)
    .filter_map(|uid| uid.parse().ok())
    .collect();
  unread.sort_unstable();
  let newest = unread.last().copied().unwrap_or_default();
  let unread = &unread[unread.len().saturating_sub(WINDOW)..];
  let missing: Vec<u32> = unread
    .iter()
    .copied()
    .filter(|uid| !shown.contains(uid))
    .collect();
  if !missing.is_empty() {
    // Every fetch shares one connection, and BODY.PEEK keeps the messages unread.
    let config: String = missing
      .iter()
      .map(|uid| {
        let fetch = format!("UID FETCH {uid} (BODY.PEEK[HEADER.FIELDS (FROM SUBJECT)])");
        format!("{login}{}", request(&fetch))
      })
      .collect::<Vec<_>>()
      .join("next\n");
    let output = curl(&config)?;
    let mut headers = parse_fetch(&output);
    let last_uid = state.as_ref().map(|state| state.last_uid);
    for &uid in &missing {
      let (subject, sender) = headers.remove(&uid).unwrap_or_default();
      let message = Message {
        uid,
        subject: if subject.is_empty() {
          "(No subject)".to_owned()
        } else {
          subject.chars().take(256).collect()
        },
        sender,
        popup: last_uid.is_some_and(|last| uid > last),
      };
      if send.send_blocking(Event::Message(message)).is_err() {
        return Ok(false);
      }
    }
  }
  *shown = unread.iter().copied().collect();
  let keys = shown.iter().map(|uid| format!("{PREFIX}{uid}")).collect();
  if send.send_blocking(Event::Unread(keys)).is_err() {
    return Ok(false);
  }
  let seeded = state.is_some();
  let current = state.get_or_insert_with(|| State {
    account: email.to_owned(),
    uid_validity,
    last_uid: 0,
  });
  if !seeded || newest > current.last_uid {
    current.last_uid = current.last_uid.max(newest);
    inbox::save(&state_path(), current);
  }
  Ok(true)
}

/// Builds the curl config lines that sign in, keeping the app password off the command line.
fn login(email: &str, password_file: Option<&Path>) -> Result<String, String> {
  let password = match password_file {
    Some(path) => std::fs::read_to_string(path)
      .map_err(|error| format!("cannot read {}: {error}", path.display()))?,
    None => {
      let mut command = Command::new("rbw");
      command.args(["get", "--field", "App Password", "accounts.google.com", email]);
      let output = inbox::run(command, None)?;
      if !output.status.success() {
        return Err(failure("rbw", &output.stderr));
      }
      String::from_utf8_lossy(&output.stdout).into_owned()
    }
  };
  let password = password.trim_end_matches(['\r', '\n']);
  if password.is_empty() || password.contains(['\n', '\r']) {
    return Err(match password_file {
      Some(path) => format!("{} holds no app password", path.display()),
      None => "rbw returned no app password".to_owned(),
    });
  }
  Ok(format!(
    "user = {}\nurl = {}\n",
    quote(&format!("{email}:{password}")),
    quote(INBOX)
  ))
}

fn request(command: &str) -> String {
  format!("request = {}\n", quote(command))
}

fn quote(value: &str) -> String {
  format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn curl(config: &str) -> Result<Vec<u8>, String> {
  let mut command = Command::new("curl");
  command.args(["--silent", "--show-error", "--config", "-"]);
  let output = inbox::run(command, Some(config.as_bytes()))?;
  if output.status.success() {
    Ok(output.stdout)
  } else {
    Err(failure("curl", &output.stderr))
  }
}

fn failure(program: &str, stderr: &[u8]) -> String {
  String::from_utf8_lossy(stderr)
    .lines()
    .map(str::trim)
    .rfind(|line| !line.is_empty())
    .map_or_else(|| format!("{program} failed"), str::to_owned)
}

/// Reads `* N FETCH (...)` responses into each UID's subject and sender. Header literals split a
/// response across lines, `UID` can come before or after them and curl may omit the closing line.
fn parse_fetch(mut output: &[u8]) -> HashMap<u32, (String, String)> {
  let mut messages = HashMap::new();
  let mut flush = |open: Option<(Option<u32>, Option<(String, String)>)>| {
    if let Some((Some(uid), Some(fields))) = open {
      messages.insert(uid, fields);
    }
  };
  // The UID and headers of a response that may continue after a literal.
  let mut open = None;
  while !output.is_empty() {
    let end = output
      .iter()
      .position(|&byte| byte == b'\n')
      .map_or(output.len(), |index| index + 1);
    let line = String::from_utf8_lossy(&output[..end]);
    output = &output[end..];
    let line = line.trim_end();
    let start = line.starts_with("* ");
    if start {
      flush(open.take());
    } else if open.is_none() {
      continue;
    }
    let (uid, fields) = open.get_or_insert_default();
    *uid = uid.or_else(|| word_after(line, "UID")?.parse().ok());
    let size = line
      .strip_suffix('}')
      .and_then(|line| line.rsplit_once('{'))
      .and_then(|(_, size)| size.parse::<usize>().ok());
    if let Some(size) = size {
      let literal = &output[..size.min(output.len())];
      output = &output[literal.len()..];
      *fields = Some(headers(&String::from_utf8_lossy(literal)));
    } else if !start {
      flush(open.take());
    }
  }
  flush(open);
  messages
}

/// Returns the word after `key` in an IMAP response line, without list parentheses.
fn word_after<'a>(line: &'a str, key: &str) -> Option<&'a str> {
  let mut words = line
    .split_whitespace()
    .map(|word| word.trim_matches(['(', ')']));
  words.position(|word| word.eq_ignore_ascii_case(key))?;
  words.next()
}

/// Returns the decoded subject and sender name from unfolded header lines.
fn headers(text: &str) -> (String, String) {
  let mut fields: Vec<String> = Vec::new();
  for line in text.lines() {
    if line.starts_with([' ', '\t'])
      && let Some(field) = fields.last_mut()
    {
      field.push_str(line);
    } else if !line.is_empty() {
      fields.push(line.to_owned());
    }
  }
  let field = |name: &str| {
    fields
      .iter()
      .find_map(|field| {
        let (key, value) = field.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| decode(value))
      })
      .unwrap_or_default()
  };
  (field("subject"), sender(&field("from")))
}

/// Prefers the display name over the address in a From header.
fn sender(from: &str) -> String {
  let (name, address) = match from.rsplit_once('<') {
    Some((name, address)) => (name, address.trim_end_matches('>')),
    None => ("", from),
  };
  let name = name.trim();
  let quoted = name.strip_prefix('"').and_then(|name| name.strip_suffix('"'));
  let mut chars = quoted.unwrap_or(name).chars();
  let name: String = std::iter::from_fn(|| match chars.next()? {
    '\\' => chars.next(),
    char => Some(char),
  })
  .collect();
  if name.is_empty() {
    address.trim().to_owned()
  } else {
    name
  }
}

/// Decodes RFC 2047 encoded words and collapses whitespace.
fn decode(value: &str) -> String {
  let mut out = String::new();
  let mut rest = value;
  let mut after_word = false;
  while let Some(start) = rest.find("=?") {
    let Some((decoded, length)) = encoded_word(&rest[start..]) else {
      out.push_str(&rest[..start + 2]);
      rest = &rest[start + 2..];
      after_word = false;
      continue;
    };
    let gap = &rest[..start];
    // Whitespace between adjacent encoded words is not part of the text.
    if !(after_word && gap.trim().is_empty()) {
      out.push_str(gap);
    }
    out.push_str(&decoded);
    rest = &rest[start + length..];
    after_word = true;
  }
  out.push_str(rest);
  out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Decodes one `=?charset?encoding?text?=` word, returning its text and length.
fn encoded_word(text: &str) -> Option<(String, usize)> {
  let mut parts = text[2..].splitn(3, '?');
  let charset = parts.next()?;
  let encoding = parts.next()?;
  let rest = parts.next()?;
  let end = rest.find("?=")?;
  let payload = &rest[..end];
  if charset.is_empty() || payload.contains(char::is_whitespace) {
    return None;
  }
  let length = 2 + charset.len() + 1 + encoding.len() + 1 + end + 2;
  let bytes = match encoding {
    "B" | "b" => glib::base64_decode(payload),
    "Q" | "q" => {
      let mut bytes = Vec::with_capacity(payload.len());
      let mut input = payload.bytes();
      while let Some(byte) = input.next() {
        match byte {
          b'_' => bytes.push(b' '),
          b'=' => {
            let hex = [input.next()?, input.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
          }
          byte => bytes.push(byte),
        }
      }
      bytes
    }
    _ => return None,
  };
  // RFC 2231 allows a language suffix such as UTF-8*en.
  let charset = charset.split('*').next()?;
  let decoded = glib::convert(&bytes, "UTF-8", charset)
    .ok()
    .and_then(|(converted, _)| String::from_utf8(converted.to_vec()).ok())
    .unwrap_or_else(|| String::from_utf8_lossy(&bytes).into_owned());
  Some((decoded, length))
}

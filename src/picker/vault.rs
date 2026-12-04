use std::fs;
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use serde::Deserialize;

use super::{Haystack, output, run};
use crate::media::{Art, decode_art};
use crate::pinentry::{Prompt, Socket};
use crate::process::copy;

// Typing starts once the compositor confirms the unmap, or after this if it never does.
const UNMAP_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Clone)]
pub struct Login {
  pub id: String,
  pub name: String,
  pub user: String,
  pub host: Option<String>,
  pub search: Haystack,
}

#[derive(Clone, Copy)]
pub enum Action {
  Login,
  Password,
  Username,
  Code,
}

pub const ACTIONS: [(Action, &str); 4] = [
  (Action::Login, "Type username and password"),
  (Action::Password, "Type password"),
  (Action::Username, "Type username"),
  (Action::Code, "Copy one-time code"),
];

pub fn unlocked() -> bool {
  Command::new("rbw")
    .arg("unlocked")
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .status()
    .is_ok_and(|status| status.success())
}

/// Runs `rbw unlock` with its pinentry routed to `prompts`.
pub fn unlock(prompts: &async_channel::Sender<Prompt>) -> Result<(), String> {
  let socket =
    Socket::bind().map_err(|error| format!("Could not open the unlock prompt: {error}"))?;
  let mut rbw = Command::new("rbw");
  rbw.arg("unlock").env("PINENTRY_USER_DATA", socket.route());
  socket.serve(prompts, || output(rbw, None)).map(drop)
}

pub fn sync() {
  let _ = run("rbw", &["sync"], None);
}

#[derive(Deserialize)]
struct Entry {
  id: String,
  name: String,
  user: Option<String>,
  uris: Option<Vec<String>>,
}

pub fn list() -> Result<Vec<Login>, String> {
  let output = run("rbw", &["list", "--raw"], None)?;
  let entries: Vec<Entry> = serde_json::from_slice(&output)
    .map_err(|error| format!("Could not read the vault list: {error}"))?;
  Ok(
    entries
      .into_iter()
      .filter(|entry| !entry.id.is_empty())
      .map(|entry| {
        let user = entry.user.unwrap_or_default();
        let host = entry
          .uris
          .iter()
          .flatten()
          .find_map(|uri| host(uri, true))
          .or_else(|| host(&entry.name, false));
        Login {
          search: Haystack::new([(entry.name.as_str(), 2, true), (user.as_str(), 1, true)]),
          id: entry.id,
          name: entry.name,
          user,
          host,
        }
      })
      .collect(),
  )
}

/// The website host of a URI, or of a bare name like `example.com` when `uri` is false.
fn host(text: &str, uri: bool) -> Option<String> {
  let text = text.trim();
  let rest = match text.split_once("://") {
    Some((scheme, rest)) if uri && scheme.eq_ignore_ascii_case("https") => rest,
    Some((scheme, rest)) if uri && scheme.eq_ignore_ascii_case("http") => rest,
    Some(_) => return None,
    None => text,
  };
  let authority = rest.split(['/', '?', '#']).next()?;
  if !uri && authority.len() != rest.len() {
    return None;
  }
  let host = authority.rsplit('@').next()?;
  let host = host
    .split(':')
    .next()?
    .trim_end_matches('.')
    .to_ascii_lowercase();
  let tld = host.rsplit('.').next()?;
  // The host also names the cache file, so only plain DNS names pass.
  let valid = host.contains('.')
    && !host.starts_with(['.', '-'])
    && !host.contains("..")
    && host
      .chars()
      .all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '-'))
    && tld.len() >= 2
    && tld.chars().all(|character| character.is_ascii_alphabetic());
  valid.then_some(host)
}

pub enum Favicon {
  Found(Art),
  /// The icon service has no usable icon for the host.
  Missing,
  /// The request failed in a way worth retrying later, like a timeout or a server error.
  Unreachable,
}

/// A website icon from the disk cache, fetched from the Bitwarden icon service when missing.
pub fn favicon(host: &str, size: u32) -> Favicon {
  let cache = gio::glib::user_cache_dir().join("lintel/favicons");
  let path = cache.join(format!("{host}.png"));
  if let Ok(bytes) = fs::read(&path) {
    if let Some(art) = decode_art(bytes, size) {
      return Favicon::Found(art);
    }
    let _ = fs::remove_file(&path);
  }
  let Ok(response) = Command::new("curl")
    .args([
      "--fail",
      "--silent",
      "--max-time",
      "6",
      "--max-filesize",
      "524288",
      "--write-out",
      "%{stderr}%{http_code}",
      "--",
      &format!("https://icons.bitwarden.net/{host}/icon.png"),
    ])
    .stdin(Stdio::null())
    .output()
  else {
    return Favicon::Unreachable;
  };
  if !response.status.success() {
    // Client errors and oversized icons stay missing, while other failures are retried.
    let code = String::from_utf8_lossy(&response.stderr);
    let client_error = code.starts_with('4') && code != "408" && code != "429";
    return if client_error || response.status.code() == Some(63) {
      Favicon::Missing
    } else {
      Favicon::Unreachable
    };
  }
  let Some(art) = decode_art(response.stdout.clone(), size) else {
    return Favicon::Missing;
  };
  if fs::create_dir_all(&cache).is_ok() {
    let _ = fs::write(path, response.stdout);
  }
  Favicon::Found(art)
}

pub fn perform(action: Action, id: &str, unmapped: &Receiver<()>) -> Result<(), String> {
  let field = |username: bool| {
    let args: &[&str] = if username {
      &["get", "--field", "username", id]
    } else {
      &["get", id]
    };
    let value = run("rbw", args, None)?;
    Ok::<_, String>(
      String::from_utf8_lossy(&value)
        .trim_end_matches('\n')
        .to_owned(),
    )
  };
  let write = |text: &str| run("wtype", &["-"], Some(text.as_bytes())).map(drop);
  let settle = || {
    unmapped
      .recv_timeout(UNMAP_TIMEOUT)
      .map_err(|_| "The picker did not close in time".to_owned())
  };
  match action {
    Action::Login => {
      let (user, password) = (field(true)?, field(false)?);
      settle()?;
      write(&user)?;
      run("wtype", &["-k", "Tab"], None)?;
      write(&password)
    }
    Action::Password | Action::Username => {
      let value = field(matches!(action, Action::Username))?;
      settle()?;
      write(&value)
    }
    Action::Code => copy(&run("rbw", &["code", id], None)?, &["--trim-newline"]),
  }
}

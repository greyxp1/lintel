use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::youtube::{ORIGIN, items, string};
use crate::Result;

const LOGIN: &str = concat!(
  "https://accounts.google.com/ServiceLogin?ltmpl=music&service=youtube&passive=true",
  "&continue=https%3A%2F%2Fwww.youtube.com%2Fsignin%3Faction_handle_signin%3Dtrue",
  "%26next%3Dhttps%253A%252F%252Fmusic.youtube.com%252F"
);

pub fn login(closed: impl FnOnce()) -> Result<Value> {
  let browser = std::env::var_os("LINTEL_LOGIN_BROWSER")
    .or_else(|| {
      ["chromium", "google-chrome", "helium"]
        .into_iter()
        .find_map(gio::glib::find_program_in_path)
        .map(|p| p.into_os_string())
    })
    .ok_or("Set LINTEL_LOGIN_BROWSER to a Chromium browser")?;
  let profile = tempfile::Builder::new()
    .prefix("lintel-login-")
    .tempdir_in(gio::glib::user_runtime_dir())?;
  // The visible browser serves DevTools on fds 3 and 4, so the session is read while it is open.
  let (local, remote) = UnixStream::pair()?;
  local.set_read_timeout(Some(Duration::from_secs(8)))?;
  local.set_write_timeout(Some(Duration::from_secs(8)))?;
  let mut cmd = Command::new("sh");
  cmd
    .args([
      "-c",
      r#"exec 3<&0 4>&0 </dev/null; exec "$@""#,
      "lintel-login",
    ])
    .arg(browser);
  for key in [
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
  ] {
    cmd.env(key, profile.path());
  }
  // Ardia only starts when its engine profile is the Chromium folder in its data directory.
  let data = profile.path().join("Chromium");
  let mut child = cmd
    .env("ARDIA_DATA_DIR", profile.path())
    .arg(format!("--user-data-dir={}", data.display()))
    .args([
      "--no-first-run",
      "--no-default-browser-check",
      "--disable-sync",
      "--disable-background-mode",
      "--remote-debugging-pipe",
      "--new-window",
      LOGIN,
    ])
    .stdin(Stdio::from(std::os::fd::OwnedFd::from(remote)))
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()?;
  drop(cmd);
  let mut session = Session::new(local);
  let mut auth = None;
  let start = Instant::now();
  loop {
    if let Some(status) = child.try_wait()? {
      if !status.success() {
        return Err("The sign-in browser closed unexpectedly".into());
      }
      break;
    }
    if start.elapsed() > Duration::from_secs(600) {
      let _ = child.kill();
      let _ = child.wait();
      return Err("YouTube Music sign-in timed out".into());
    }
    // Cookies rotate while the page is open, so the last reading before the window closes wins.
    if let Ok(Some(value)) = session.auth() {
      auth = Some(value);
    }
    thread::sleep(Duration::from_secs(1));
  }
  closed();
  auth.ok_or_else(|| "Could not load the YouTube Music session. Try signing in again".into())
}

struct Session {
  stream: BufReader<UnixStream>,
  id: u64,
  target: String,
  session: String,
  signed: String,
}

impl Session {
  fn new(stream: UnixStream) -> Self {
    Self {
      stream: BufReader::new(stream),
      id: 0,
      target: String::new(),
      session: String::new(),
      signed: String::new(),
    }
  }

  fn call(&mut self, method: &str, params: Value, session: bool) -> Result<Value> {
    self.id += 1;
    let mut msg = json!({"id":self.id,"method":method,"params":params});
    if session {
      msg["sessionId"] = json!(self.session);
    }
    serde_json::to_writer(self.stream.get_mut(), &msg)?;
    self.stream.get_mut().write_all(&[0])?;
    let mut buf = Vec::new();
    loop {
      buf.clear();
      if self.stream.read_until(0, &mut buf)? == 0 {
        return Err("The sign-in browser closed".into());
      }
      buf.pop();
      let mut reply: Value = serde_json::from_slice(&buf)?;
      if reply["id"] == self.id {
        if reply["error"].is_object() {
          return Err(reply["error"]["message"].to_string().into());
        }
        return Ok(reply["result"].take());
      }
    }
  }

  fn auth(&mut self) -> Result<Option<Value>> {
    let targets = self.call("Target.getTargets", json!({}), false)?;
    // Browsers may open windows of their own, so closing the signed-in tab ends the sign-in.
    if !self.signed.is_empty()
      && !items(&targets["targetInfos"]).any(|p| p["targetId"] == self.signed)
    {
      self.call("Browser.close", json!({}), false)?;
      return Ok(None);
    }
    let Some(page) = items(&targets["targetInfos"])
      .find(|p| p["type"] == "page" && string(&p["url"]).starts_with("https://music.youtube.com/"))
    else {
      return Ok(None);
    };
    let target = string(&page["targetId"]).to_owned();
    if self.target != target {
      let attached = self.call(
        "Target.attachToTarget",
        json!({"targetId":target,"flatten":true}),
        false,
      )?;
      self.session = string(&attached["sessionId"]).into();
      self.target = target;
    }
    let result = self.identity();
    match result {
      Ok(Some(_)) => self.signed.clone_from(&self.target),
      // A detached or replaced page needs a new session on the next reading.
      Err(_) => self.target.clear(),
      Ok(None) => {}
    }
    result
  }

  fn identity(&mut self) -> Result<Option<Value>> {
    let identity = self.call(
      "Runtime.evaluate",
      json!({
        "expression": "location.origin === 'https://music.youtube.com' && \
           window.ytcfg?.get('LOGGED_IN') && ({account: ytcfg.get('SESSION_INDEX') ?? 0, \
           page: ytcfg.get('DELEGATED_SESSION_ID'), visitor: ytcfg.get('VISITOR_DATA')})",
        "returnByValue": true
      }),
      true,
    )?;
    let user = &identity["result"]["value"];
    if !user.is_object() {
      return Ok(None);
    }
    let reply = self.call(
      "Network.getCookies",
      json!({"urls":[format!("{ORIGIN}/youtubei/v1/browse")]}),
      true,
    )?;
    let cookies = items(&reply["cookies"])
      .map(|c| format!("{}={}", string(&c["name"]), string(&c["value"])))
      .collect::<Vec<_>>();
    if !cookies.iter().any(|c| c.starts_with("__Secure-3PAPISID=")) {
      return Ok(None);
    }
    let account = user["account"]
      .as_str()
      .map(str::to_owned)
      .unwrap_or_else(|| user["account"].to_string());
    Ok(Some(json!({
      "Cookie": cookies.join("; "), "X-Goog-AuthUser": account,
      "X-Goog-PageId": user["page"], "X-Goog-Visitor-Id": user["visitor"]
    })))
  }
}

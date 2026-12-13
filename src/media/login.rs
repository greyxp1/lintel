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
  let configure = |cmd: &mut Command| {
    for key in [
      "XDG_CONFIG_HOME",
      "XDG_CACHE_HOME",
      "XDG_DATA_HOME",
      "XDG_STATE_HOME",
    ] {
      cmd.env(key, profile.path());
    }
    cmd
      .arg(format!("--user-data-dir={}", profile.path().display()))
      .args([
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-sync",
        "--disable-background-mode",
      ])
      .stdout(Stdio::null())
      .stderr(Stdio::null());
  };
  let mut cmd = Command::new(&browser);
  configure(&mut cmd);
  let mut child = cmd
    .args(["--new-window", LOGIN])
    .stdin(Stdio::null())
    .spawn()?;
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
    thread::sleep(Duration::from_millis(150));
  }
  closed();
  // Only the temporary login profile is reopened, after the interactive session has ended.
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
  configure(&mut cmd);
  let mut child = cmd
    .args([
      "--ozone-platform=headless",
      "--disable-gpu",
      "--restore-last-session",
      "--remote-debugging-pipe",
      ORIGIN,
    ])
    .stdin(Stdio::from(std::os::fd::OwnedFd::from(remote)))
    .spawn()?;
  drop(cmd);
  let result = session(local);
  let _ = child.kill();
  let _ = child.wait();
  result
}

fn session(stream: UnixStream) -> Result<Value> {
  let mut input = BufReader::new(stream);
  let mut id = 0;
  let deadline = Instant::now() + Duration::from_secs(15);
  let mut call = |method: &str, params: Value, session: Option<&str>| -> Result<Value> {
    id += 1;
    let mut msg = json!({"id":id,"method":method,"params":params});
    if let Some(s) = session {
      msg["sessionId"] = json!(s);
    }
    serde_json::to_writer(input.get_mut(), &msg)?;
    input.get_mut().write_all(&[0])?;
    let mut buf = Vec::new();
    while Instant::now() < deadline {
      buf.clear();
      if input.read_until(0, &mut buf)? == 0 {
        break;
      }
      buf.pop();
      let mut reply: Value = serde_json::from_slice(&buf)?;
      if reply["id"] == id {
        return Ok(reply["result"].take());
      }
    }
    Err("Could not load the YouTube Music session".into())
  };
  let mut attached = String::new();
  let mut session = Value::Null;
  while Instant::now() < deadline {
    let targets = call("Target.getTargets", json!({}), None)?;
    for page in items(&targets["targetInfos"]).filter(|p| {
      p["type"] == "page" && string(&p["url"]).starts_with("https://music.youtube.com/")
    }) {
      let target = string(&page["targetId"]);
      if attached != target {
        session = call(
          "Target.attachToTarget",
          json!({"targetId":target,"flatten":true}),
          None,
        )?;
        attached = target.into();
      }
      let Some(s) = session["sessionId"].as_str() else {
        continue;
      };
      let identity = call(
        "Runtime.evaluate",
        json!({
          "expression": "location.origin === 'https://music.youtube.com' && \
             window.ytcfg?.get('LOGGED_IN') && ({account: ytcfg.get('SESSION_INDEX') ?? 0, \
             page: ytcfg.get('DELEGATED_SESSION_ID'), visitor: ytcfg.get('VISITOR_DATA')})",
          "returnByValue": true
        }),
        Some(s),
      )?;
      let user = &identity["result"]["value"];
      if !user.is_object() {
        continue;
      }
      let reply = call(
        "Network.getCookies",
        json!({"urls":[format!("{ORIGIN}/youtubei/v1/browse")]}),
        Some(s),
      )?;
      let cookies = items(&reply["cookies"])
        .map(|c| format!("{}={}", string(&c["name"]), string(&c["value"])))
        .collect::<Vec<_>>();
      if cookies.iter().any(|c| c.starts_with("__Secure-3PAPISID=")) {
        let account = user["account"]
          .as_str()
          .map(str::to_owned)
          .unwrap_or_else(|| user["account"].to_string());
        return Ok(json!({
          "Cookie": cookies.join("; "), "X-Goog-AuthUser": account,
          "X-Goog-PageId": user["page"], "X-Goog-Visitor-Id": user["visitor"]
        }));
      }
    }
    thread::sleep(Duration::from_millis(500));
  }
  Err("Could not load the YouTube Music session. Try signing in again".into())
}

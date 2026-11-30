//! Helpers shared by the GitHub and Gmail inboxes that Lintel mirrors.

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use gio::glib::{FileSetContentsFlags, file_set_contents_full};
use serde::Serialize;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

pub fn spawn(name: &str, task: impl FnOnce() + Send + 'static) {
  if let Err(error) = thread::Builder::new().name(name.into()).spawn(task) {
    eprintln!("{name}: {error}");
  }
}

/// Runs `command` with optional stdin, killing it when it outlives the timeout.
pub fn run(mut command: Command, input: Option<&[u8]>) -> Result<Output, String> {
  let program = command.get_program().to_string_lossy().into_owned();
  let mut child = command
    .stdin(if input.is_some() {
      Stdio::piped()
    } else {
      Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .map_err(|error| format!("{program}: {error}"))?;
  if let Some(input) = input
    && let Some(mut stdin) = child.stdin.take()
  {
    let _ = stdin.write_all(input);
  }
  let pid = rustix::process::Pid::from_child(&child);
  let (send, receive) = mpsc::channel();
  thread::spawn(move || send.send(child.wait_with_output()));
  let result = receive.recv_timeout(COMMAND_TIMEOUT).or_else(|_| {
    let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    receive.recv()
  });
  result
    .map_err(|_| format!("{program} did not finish"))?
    .map_err(|error| format!("{program}: {error}"))
}

pub fn open_url(url: &str) {
  if !url.starts_with("https://") {
    return;
  }
  match Command::new("xdg-open")
    .arg(url)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
  {
    Ok(mut child) => spawn("xdg-open", move || {
      let _ = child.wait();
    }),
    Err(error) => eprintln!("Open {url}: {error}"),
  }
}

pub fn save(path: &Path, state: &impl Serialize) {
  let result: Result<(), Box<dyn std::error::Error>> = (|| {
    std::fs::create_dir_all(path.parent().unwrap())?;
    let contents = serde_json::to_vec(state)?;
    file_set_contents_full(path, &contents, FileSetContentsFlags::CONSISTENT, 0o600)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
  })();
  if let Err(error) = result {
    eprintln!("Save {}: {error}", path.display());
  }
}

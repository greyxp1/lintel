//! Helpers shared by the GitHub and Gmail inboxes that Lintel mirrors.

use std::collections::HashSet;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::media::Art;
use crate::services::Services;
use crate::ui::{Notice, NoticeSection, image};

pub enum Event {
  Item {
    key: String,
    title: String,
    body: String,
    image: Option<Art>,
    seen: bool,
    popup: bool,
    open: Box<dyn Fn() + Send>,
  },
  /// Keys still present in the upstream inbox.
  Inbox(HashSet<String>),
}

pub fn watch(
  services: Rc<Services>,
  prefix: &'static str,
  source: &'static str,
  section: NoticeSection,
  poll: impl FnOnce(&async_channel::Sender<Event>) + Send + 'static,
) {
  let (send, receive) = async_channel::bounded(64);
  spawn(prefix.trim_end_matches(':'), move || poll(&send));
  gio::glib::MainContext::default().spawn_local(async move {
    while let Ok(event) = receive.recv().await {
      match event {
        Event::Inbox(keys) => services.reconcile_local(prefix, &keys),
        Event::Item {
          key,
          title,
          body,
          image: art,
          seen,
          popup,
          open,
        } => {
          let notice = Notice {
            summary: title,
            body,
            image: art.and_then(image),
            seen,
            source: Some(source.to_owned()),
            actions: vec![("default".into(), "Open".into())],
            section,
            resident: true,
            mirrored: true,
            ..Notice::default()
          };
          services.notify_local(key, notice, popup, move |_| open());
        }
      }
    }
  });
}

const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// Returns the next poll delay, backing off and logging each distinct error until a success.
pub fn poll_delay(
  source: &'static str,
  interval: Duration,
) -> impl FnMut(Result<Duration, String>) -> Duration {
  let mut retry = interval;
  let mut last_error = String::new();
  move |result| match result {
    Ok(delay) => {
      retry = interval;
      last_error.clear();
      delay
    }
    Err(error) => {
      if error != last_error {
        eprintln!("{source}: {error}");
        last_error = error;
      }
      let delay = retry;
      retry = (retry * 2).min(Duration::from_secs(15 * 60));
      delay
    }
  }
}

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

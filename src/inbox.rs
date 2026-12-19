//! Helpers shared by the GitHub and Gmail inboxes that Lintel mirrors.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, ExitStatus, Output, Stdio};

use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::media::Art;
use crate::services::{DEFAULT_TIMEOUT, Services};
use crate::ui::{Notice, NoticeSection, image};

pub enum Event {
  Item {
    key: String,
    title: String,
    body: String,
    image: Option<Art>,
    github: Option<crate::github::Info>,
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
          github,
          seen,
          popup,
          open,
        } => {
          let notice = Notice {
            summary: title,
            body,
            image: art.and_then(image),
            github,
            seen,
            source: Some(source.to_owned()),
            actions: vec![("default".into(), "Open".into())],
            section,
            resident: true,
            mirrored: true,
            ..Notice::default()
          };
          services.notify_local(key, notice, popup.then_some(DEFAULT_TIMEOUT), move |_| {
            open()
          });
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

/// Cancels pipe I/O as well as the child when a command times out.
pub fn run(
  program: &str,
  args: &[&str],
  env: &[(&str, &str)],
  input: Option<&[u8]>,
) -> Result<Output, String> {
  use gio::SubprocessFlags as Flags;
  use gio::prelude::CancellableExt;
  let mut flags = Flags::STDOUT_PIPE | Flags::STDERR_PIPE;
  if input.is_some() {
    flags |= Flags::STDIN_PIPE;
  }
  let launcher = gio::SubprocessLauncher::new(flags);
  for &(key, value) in env {
    launcher.setenv(key, value, true);
  }
  let argv: Vec<_> = std::iter::once(program)
    .chain(args.iter().copied())
    .map(OsStr::new)
    .collect();
  let child = launcher
    .spawn(&argv)
    .map_err(|error| format!("{program}: {error}"))?;
  let cancel = gio::Cancellable::new();
  let output = thread::scope(|scope| {
    let (done, wait) = mpsc::channel::<()>();
    let cancel = &cancel;
    scope.spawn(move || {
      if matches!(
        wait.recv_timeout(COMMAND_TIMEOUT),
        Err(mpsc::RecvTimeoutError::Timeout)
      ) {
        cancel.cancel();
      }
    });
    let output = child.communicate(input.map(gio::glib::Bytes::from).as_ref(), Some(cancel));
    drop(done);
    output
  });
  let (stdout, stderr) = output.map_err(|error| {
    child.force_exit();
    if cancel.is_cancelled() {
      format!("{program} timed out")
    } else {
      format!("{program}: {error}")
    }
  })?;
  Ok(Output {
    status: ExitStatus::from_raw(child.status()),
    stdout: stdout.map_or_else(Vec::new, |bytes| bytes.to_vec()),
    stderr: stderr.map_or_else(Vec::new, |bytes| bytes.to_vec()),
  })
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

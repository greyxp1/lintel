use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use gio::glib::{self, DateTime, MainContext};
use serde::Deserialize;

use crate::services::{DEFAULT_TIMEOUT, Services};
use crate::ui::{BarRegion, Notice};
use crate::{Display, Result};

const RECORDER: &str = "gpu-screen-recorder";
const POLL: Duration = Duration::from_millis(100);
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const START_TIMEOUT: Duration = Duration::from_secs(30);
// Finalizing a long faststart recording rewrites the whole file.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
const REPLAY_BACKOFF: Duration = Duration::from_secs(2);
const REPLAY_BACKOFF_LIMIT: Duration = Duration::from_secs(60);
const REPLAY_SOCKET: &str = "lintel-replay.sock";

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
  output_dir: Option<PathBuf>,
  recording: Option<Capture>,
  replay: Option<Replay>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Capture {
  resolution: Option<String>,
  audio: Option<String>,
  codec: Option<String>,
  extra_args: Vec<String>,
}

#[derive(Deserialize)]
struct Replay {
  duration: u32,
  quality: String,
  #[serde(flatten)]
  capture: Capture,
}

impl Capture {
  fn args(&self) -> Vec<OsString> {
    let mut args = Vec::new();
    if let Some(codec) = &self.codec {
      args.extend(["-k".into(), codec.into()]);
    }
    if let Some(resolution) = &self.resolution {
      args.extend(["-s".into(), resolution.into()]);
    }
    if let Some(audio) = &self.audio {
      args.extend(["-a".into(), audio.into()]);
    }
    args.extend(self.extra_args.iter().map(Into::into));
    args
  }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum State {
  #[default]
  Idle,
  Starting,
  Recording {
    started_at: Instant,
  },
  Stopping,
}

enum Event {
  Started,
  Saved(PathBuf),
  Failed(&'static str),
}

/// A recorder thread and the channel that asks it to stop.
struct Session {
  stop: Sender<()>,
  thread: JoinHandle<()>,
}

impl Session {
  fn finish(self) {
    let _ = self.stop.send(());
    let _ = self.thread.join();
  }
}

pub struct Recorder {
  display: Rc<Display>,
  services: Rc<Services>,
  output: PathBuf,
  runtime: PathBuf,
  manual: Option<Vec<OsString>>,
  replay: Option<Vec<OsString>>,
  session: RefCell<Option<Session>>,
  replay_session: RefCell<Option<Session>>,
  saving: Cell<bool>,
}

impl Recorder {
  pub fn new(
    config: Config,
    runtime: &Path,
    display: Rc<Display>,
    services: Rc<Services>,
  ) -> Rc<Self> {
    let output = config
      .output_dir
      .unwrap_or_else(|| glib::home_dir().join("Videos"));
    let replay = config.replay.map(|replay| {
      let mut args: Vec<OsString> = [
        "-v",
        "no",
        "-w",
        "portal",
        "-c",
        "mp4",
        "-bm",
        "cbr",
        "-restore-portal-session",
        "yes",
        "-r",
      ]
      .map(Into::into)
      .into();
      args.extend([
        replay.duration.to_string().into(),
        "-q".into(),
        replay.quality.into(),
      ]);
      args.extend(replay.capture.args());
      args.extend(["-o".into(), output.clone().into()]);
      args.extend(["-ipc".into(), runtime.join(REPLAY_SOCKET).into()]);
      args
    });
    let recorder = Rc::new(Self {
      display,
      services,
      output,
      runtime: runtime.to_owned(),
      manual: config.recording.as_ref().map(Capture::args),
      replay,
      session: RefCell::default(),
      replay_session: RefCell::default(),
      saving: Cell::new(false),
    });
    if let Some(args) = recorder.replay.clone() {
      let (stop, requests) = mpsc::channel();
      let output = recorder.output.clone();
      let socket = recorder.replay_socket();
      let thread = thread::spawn(move || supervise_replay(&args, &output, &socket, &requests));
      recorder
        .replay_session
        .replace(Some(Session { stop, thread }));
    }
    recorder
  }

  fn manual_socket(&self) -> PathBuf {
    self.runtime.join("lintel-recording.sock")
  }

  fn replay_socket(&self) -> PathBuf {
    self.runtime.join(REPLAY_SOCKET)
  }

  fn state(&self) -> State {
    self.display.model.borrow().recording
  }

  fn set_state(&self, state: State) {
    self.display.model.borrow_mut().recording = state;
    self.display.refresh();
  }

  pub fn toggle(self: &Rc<Self>) {
    match self.state() {
      State::Idle => {
        if let Err(error) = self.start() {
          self.failed(&error.to_string());
        }
      }
      State::Recording { .. } => self.stop(),
      State::Starting | State::Stopping => {}
    }
  }

  pub fn stop(&self) {
    if !matches!(self.state(), State::Recording { .. }) {
      return;
    }
    if let Some(session) = &*self.session.borrow() {
      let _ = session.stop.send(());
    }
    self.set_state(State::Stopping);
  }

  fn start(self: &Rc<Self>) -> Result<()> {
    let args = self
      .manual
      .as_ref()
      .ok_or("Manual recording is disabled.")?;
    if let Some(previous) = self.session.take() {
      let _ = previous.thread.join();
    }
    std::fs::create_dir_all(&self.output)?;
    let socket = self.manual_socket();
    let _ = std::fs::remove_file(&socket);
    let now = SystemTime::now()
      .duration_since(SystemTime::UNIX_EPOCH)
      .unwrap_or_default();
    let stamp = DateTime::from_unix_local(now.as_secs() as i64)
      .and_then(|time| time.format("%Y-%m-%d_%H-%M-%S"))
      .map_err(|_| "Could not read the local time.")?;
    let token = glib::user_config_dir().join("gpu-screen-recorder/manual-restore-token");
    let child = recorder()
      .args(["-v", "no", "-w", "portal"])
      .args(args)
      .args([
        "-restore-portal-session",
        "yes",
        "-portal-session-token-filepath",
      ])
      .arg(token)
      .arg("-ipc")
      .arg(&socket)
      .arg("-o")
      .arg(
        self
          .output
          .join(format!("Video_{stamp}-{:09}.mp4", now.subsec_nanos())),
      )
      .spawn()
      .map_err(|error| format!("Could not run {RECORDER}: {error}"))?;
    let (stop, requests) = mpsc::channel();
    let (events, updates) = async_channel::unbounded();
    let thread = thread::spawn(move || {
      record(child, &socket, &requests, |event| {
        let _ = events.send_blocking(event);
      });
    });
    self.session.replace(Some(Session { stop, thread }));
    self.set_state(State::Starting);
    let recorder = self.clone();
    MainContext::default().spawn_local(async move {
      while let Ok(event) = updates.recv().await {
        match event {
          Event::Started => {
            let started_at = Instant::now();
            recorder.set_state(State::Recording { started_at });
            recorder.notify("Recording started", String::new(), DEFAULT_TIMEOUT / 2);
            tick(recorder.display.clone(), started_at);
          }
          Event::Saved(path) => {
            recorder.set_state(State::Idle);
            recorder.saved(&path);
          }
          Event::Failed(error) => {
            recorder.set_state(State::Idle);
            recorder.failed(error);
          }
        }
      }
    });
    Ok(())
  }

  pub fn save_replay(self: &Rc<Self>) {
    if self.replay.is_none() {
      self.failed("Replay is disabled.");
      return;
    }
    if self.saving.replace(true) {
      return;
    }
    let socket = self.replay_socket();
    let recorder = self.clone();
    crate::background(
      move || saved_file(gsr_cli(&socket, &["save-replay"], COMMAND_TIMEOUT)),
      move |path| {
        recorder.saving.set(false);
        match path {
          Some(path) => recorder.saved(&path),
          None => recorder.failed("Could not save replay."),
        }
      },
    );
  }

  /// Stops manual recording, saving it, and discards the replay buffer.
  pub fn shutdown(&self) {
    for session in [&self.session, &self.replay_session] {
      if let Some(session) = session.take() {
        session.finish();
      }
    }
  }

  fn saved(&self, path: &Path) {
    self.notify("Video saved", path.display().to_string(), DEFAULT_TIMEOUT);
  }

  fn failed(&self, error: &str) {
    self.notify("Recording failed", error.into(), DEFAULT_TIMEOUT);
  }

  fn notify(&self, summary: &str, body: String, timeout: Duration) {
    self.services.notify_local(
      "recording".into(),
      Notice {
        summary: summary.into(),
        body,
        ..Notice::default()
      },
      Some(timeout),
      |_| {},
    );
  }
}

/// Repaints the elapsed time each second while the recording lasts.
fn tick(display: Rc<Display>, started_at: Instant) {
  let elapsed = started_at.elapsed();
  let wait = Duration::from_secs(elapsed.as_secs() + 1) - elapsed;
  glib::timeout_add_local_once(wait, move || {
    let state = display.model.borrow();
    if state.recording != (State::Recording { started_at }) {
      return;
    }
    let visible = state.bar_visible;
    drop(state);
    if visible {
      display.desktop.borrow_mut().repaint_bar(BarRegion::Header);
      display.draw(false);
    }
    tick(display, started_at);
  });
}

fn recorder() -> Command {
  let mut command = Command::new(RECORDER);
  // GPU Screen Recorder defaults to :0 when DISPLAY is absent, even for portal capture.
  command.env("DISPLAY", "");
  // Terminal interrupts reach Lintel, which stops recorders itself.
  command
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .process_group(0);
  command
}

fn record(mut child: Child, socket: &Path, stop: &Receiver<()>, send: impl Fn(Event)) {
  // The socket listens before capture starts, so readiness needs a command reply.
  let deadline = Instant::now() + START_TIMEOUT;
  while gsr_cli(socket, &["set-paused", "false"], PROBE_TIMEOUT).is_none() {
    if exited(&mut child) {
      send(Event::Failed("Recording did not start."));
      return;
    }
    if Instant::now() >= deadline || stop.recv_timeout(POLL).is_ok() {
      reap(&mut child, Duration::ZERO);
      send(Event::Failed("Recording did not start."));
      return;
    }
  }
  send(Event::Started);
  loop {
    match stop.recv_timeout(POLL * 5) {
      Err(RecvTimeoutError::Timeout) if exited(&mut child) => {
        send(Event::Failed("Recording stopped unexpectedly."));
        return;
      }
      Err(RecvTimeoutError::Timeout) => {}
      _ => break,
    }
  }
  let path = gsr_cli(socket, &["stop"], COMMAND_TIMEOUT);
  reap(
    &mut child,
    if path.is_some() {
      Duration::from_secs(5)
    } else {
      Duration::ZERO
    },
  );
  send(match saved_file(path) {
    Some(path) => Event::Saved(path),
    None => Event::Failed("Could not save recording."),
  });
}

fn supervise_replay(args: &[OsString], output: &Path, socket: &Path, stop: &Receiver<()>) {
  let mut backoff = REPLAY_BACKOFF;
  loop {
    if let Err(error) = std::fs::create_dir_all(output) {
      eprintln!("Replay: {}: {error}", output.display());
    }
    let _ = std::fs::remove_file(socket);
    let started = Instant::now();
    let mut child = match recorder().args(args).spawn() {
      Ok(child) => child,
      Err(error) => {
        eprintln!("Replay: could not run {RECORDER}: {error}");
        return;
      }
    };
    let status = loop {
      match stop.recv_timeout(POLL * 5) {
        Err(RecvTimeoutError::Timeout) => {
          if let Some(status) = child.try_wait().ok().flatten() {
            break status;
          }
        }
        _ => {
          reap(&mut child, Duration::ZERO);
          return;
        }
      }
    };
    if status.success() {
      return;
    }
    if started.elapsed() >= REPLAY_BACKOFF_LIMIT {
      backoff = REPLAY_BACKOFF;
    }
    eprintln!("Replay: {RECORDER} {status}, restarting in {backoff:?}");
    if stop.recv_timeout(backoff) != Err(RecvTimeoutError::Timeout) {
      return;
    }
    backoff = (backoff * 2).min(REPLAY_BACKOFF_LIMIT);
  }
}

/// Runs `gsr-cli`, returning its trimmed output when it succeeds in time.
fn gsr_cli(socket: &Path, args: &[&str], timeout: Duration) -> Option<String> {
  let mut child = Command::new("gsr-cli")
    .arg("-ipc")
    .arg(socket)
    .args(args)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn()
    .ok()?;
  let Some(status) = wait(&mut child, timeout) else {
    let _ = child.kill();
    let _ = child.wait();
    return None;
  };
  let mut output = String::new();
  child.stdout.take()?.read_to_string(&mut output).ok()?;
  status.success().then(|| output.trim().to_owned())
}

/// Accepts a reported non-empty video and copies its URI to the clipboard.
fn saved_file(path: Option<String>) -> Option<PathBuf> {
  let path = PathBuf::from(path?);
  if !std::fs::metadata(&path).is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0) {
    return None;
  }
  if let Ok(uri) = glib::filename_to_uri(&path, None)
    && let Err(error) = crate::process::copy(uri.as_bytes(), &["--type", "text/uri-list"])
  {
    eprintln!("Recording: {error}");
  }
  Some(path)
}

fn exited(child: &mut Child) -> bool {
  !matches!(child.try_wait(), Ok(None))
}

fn wait(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
  let deadline = Instant::now() + timeout;
  loop {
    match child.try_wait() {
      Ok(Some(status)) => return Some(status),
      Ok(None) if Instant::now() < deadline => thread::sleep(POLL / 2),
      _ => return None,
    }
  }
}

/// Waits `grace` for the recorder to exit, then interrupts it so it can finalize the file, and
/// kills it if that takes too long.
fn reap(child: &mut Child, grace: Duration) {
  if wait(child, grace).is_some() {
    return;
  }
  let _ = rustix::process::kill_process(
    rustix::process::Pid::from_child(child),
    rustix::process::Signal::INT,
  );
  if wait(child, STOP_TIMEOUT).is_none() {
    let _ = child.kill();
    let _ = child.wait();
  }
}

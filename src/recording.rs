use std::cell::{Cell, RefCell};
use std::ffi::{OsStr, OsString};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use async_channel::{Receiver, Sender};
use gio::glib::{self, DateTime, JoinHandle, MainContext};
use rustix::process::{Pid, Signal, kill_process};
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
  Stop,
  Exited(ExitStatus),
}

/// A recorder task and the channel that carries stop requests and its recorder's exit.
struct Session {
  events: Sender<Event>,
  task: JoinHandle<()>,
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
  closing: Cell<bool>,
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
      closing: Cell::new(false),
    });
    if let Some(args) = recorder.replay.clone() {
      let (events, updates) = async_channel::unbounded();
      let output = recorder.output.clone();
      let socket = recorder.replay_socket();
      let sender = events.clone();
      let task = MainContext::default().spawn_local(async move {
        supervise_replay(&args, &output, &socket, &sender, &updates).await;
      });
      recorder
        .replay_session
        .replace(Some(Session { events, task }));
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
    if !self.closing.get() {
      self.display.refresh();
    }
  }

  pub fn toggle(self: &Rc<Self>) {
    match self.state() {
      State::Idle if !self.closing.get() => {
        if let Err(error) = self.start() {
          self.failed(&error.to_string());
        }
      }
      State::Recording { .. } => self.stop(),
      _ => {}
    }
  }

  pub fn stop(&self) {
    if !matches!(self.state(), State::Recording { .. }) {
      return;
    }
    if let Some(session) = &*self.session.borrow() {
      let _ = session.events.try_send(Event::Stop);
    }
    self.set_state(State::Stopping);
  }

  fn start(self: &Rc<Self>) -> Result<()> {
    let args = self
      .manual
      .as_ref()
      .ok_or("Manual recording is disabled.")?;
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
    let (events, updates) = async_channel::unbounded();
    let pid = spawn(
      recorder()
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
        ),
      &events,
    )
    .map_err(|error| format!("Could not run {RECORDER}: {error}"))?;
    self.set_state(State::Starting);
    let recorder = self.clone();
    let task = MainContext::default().spawn_local(async move {
      let result = recorder.record(pid, &socket, &updates).await;
      recorder.set_state(State::Idle);
      match result {
        Ok(path) => recorder.saved(&path),
        Err(error) => recorder.failed(error),
      }
    });
    self.session.replace(Some(Session { events, task }));
    Ok(())
  }

  async fn record(
    &self,
    pid: Pid,
    socket: &Path,
    events: &Receiver<Event>,
  ) -> std::result::Result<PathBuf, &'static str> {
    // The socket listens before capture starts, so readiness needs a command reply.
    let deadline = Instant::now() + START_TIMEOUT;
    while gsr_cli(socket, &["set-paused", "false"], PROBE_TIMEOUT)
      .await
      .is_none()
    {
      match glib::future_with_timeout(POLL, events.recv()).await {
        Err(_) if Instant::now() < deadline => {}
        Ok(Ok(Event::Exited(_))) => return Err("Recording did not start."),
        _ => {
          reap(pid, events, Duration::ZERO).await;
          return Err("Recording did not start.");
        }
      }
    }
    let started_at = Instant::now();
    self.set_state(State::Recording { started_at });
    self.notify("Recording started", String::new(), DEFAULT_TIMEOUT / 2);
    tick(self.display.clone(), started_at);
    if let Ok(Event::Exited(_)) = events.recv().await {
      return Err("Recording stopped unexpectedly.");
    }
    let path = gsr_cli(socket, &["stop"], COMMAND_TIMEOUT).await;
    let grace = if path.is_some() {
      Duration::from_secs(5)
    } else {
      Duration::ZERO
    };
    reap(pid, events, grace).await;
    saved_file(path).await.ok_or("Could not save recording.")
  }

  pub fn save_replay(self: &Rc<Self>) {
    if self.replay.is_none() {
      self.failed("Replay is disabled.");
      return;
    }
    if self.closing.get() || self.saving.replace(true) {
      return;
    }
    let socket = self.replay_socket();
    let recorder = self.clone();
    MainContext::default().spawn_local(async move {
      let path = saved_file(gsr_cli(&socket, &["save-replay"], COMMAND_TIMEOUT).await).await;
      recorder.saving.set(false);
      match path {
        Some(path) => recorder.saved(&path),
        None => recorder.failed("Could not save replay."),
      }
    });
  }

  /// Stops manual recording, saving it, and discards the replay buffer.
  pub fn shutdown(&self) {
    // Draining the recorder tasks still dispatches input and D-Bus calls, which must not start
    // recorders or show popups.
    self.closing.set(true);
    self.display.model.borrow_mut().recording = State::Stopping;
    let sessions: Vec<_> = [&self.session, &self.replay_session]
      .into_iter()
      .filter_map(RefCell::take)
      .collect();
    if sessions.is_empty() {
      return;
    }
    for session in &sessions {
      let _ = session.events.try_send(Event::Stop);
    }
    // The main loop has quit, so the recorder tasks need the context driven until they finish.
    MainContext::default().block_on(async {
      for session in sessions {
        let _ = session.task.await;
      }
    });
  }

  fn saved(&self, path: &Path) {
    self.notify("Video saved", path.display().to_string(), DEFAULT_TIMEOUT);
  }

  fn failed(&self, error: &str) {
    self.notify("Recording failed", error.into(), DEFAULT_TIMEOUT);
  }

  fn notify(&self, summary: &str, body: String, timeout: Duration) {
    if self.closing.get() {
      return;
    }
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

/// Spawns a recorder whose exit is reported on `events`.
fn spawn(command: &mut Command, events: &Sender<Event>) -> std::io::Result<Pid> {
  let child = command.spawn()?;
  let pid = Pid::from_child(&child);
  let events = events.clone();
  glib::child_watch_add_local(glib::Pid(pid.as_raw_nonzero().get()), move |_, status| {
    let _ = events.try_send(Event::Exited(ExitStatus::from_raw(status)));
  });
  Ok(pid)
}

async fn supervise_replay(
  args: &[OsString],
  output: &Path,
  socket: &Path,
  sender: &Sender<Event>,
  events: &Receiver<Event>,
) {
  let mut backoff = REPLAY_BACKOFF;
  loop {
    if let Err(error) = std::fs::create_dir_all(output) {
      eprintln!("Replay: {}: {error}", output.display());
    }
    let _ = std::fs::remove_file(socket);
    let started = Instant::now();
    let pid = match spawn(recorder().args(args), sender) {
      Ok(pid) => pid,
      Err(error) => {
        eprintln!("Replay: could not run {RECORDER}: {error}");
        return;
      }
    };
    let Ok(Event::Exited(status)) = events.recv().await else {
      reap(pid, events, Duration::ZERO).await;
      return;
    };
    if status.success() {
      return;
    }
    if started.elapsed() >= REPLAY_BACKOFF_LIMIT {
      backoff = REPLAY_BACKOFF;
    }
    eprintln!("Replay: {RECORDER} {status}, restarting in {backoff:?}");
    if glib::future_with_timeout(backoff, events.recv())
      .await
      .is_ok()
    {
      return;
    }
    backoff = (backoff * 2).min(REPLAY_BACKOFF_LIMIT);
  }
}

/// Runs `gsr-cli`, returning its trimmed output when it succeeds in time.
async fn gsr_cli(socket: &Path, args: &[&str], timeout: Duration) -> Option<String> {
  let mut argv = vec![
    OsStr::new("gsr-cli"),
    OsStr::new("-ipc"),
    socket.as_os_str(),
  ];
  argv.extend(args.iter().map(OsStr::new));
  let child = gio::Subprocess::newv(
    &argv,
    gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
  )
  .ok()?;
  match glib::future_with_timeout(timeout, child.communicate_utf8_future(None)).await {
    Ok(Ok((output, _))) if child.is_successful() => output.map(|output| output.trim().to_owned()),
    Err(_) => {
      child.force_exit();
      None
    }
    _ => None,
  }
}

/// Accepts a reported non-empty video and copies its URI to the clipboard.
async fn saved_file(path: Option<String>) -> Option<PathBuf> {
  let path = PathBuf::from(path?);
  gio::spawn_blocking(move || {
    if !std::fs::metadata(&path).is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0) {
      return None;
    }
    if let Ok(uri) = glib::filename_to_uri(&path, None)
      && let Err(error) = crate::process::copy(uri.as_bytes(), &["--type", "text/uri-list"])
    {
      eprintln!("Recording: {error}");
    }
    Some(path)
  })
  .await
  .ok()
  .flatten()
}

/// Waits `timeout` for the recorder to exit, ignoring repeated stop requests.
async fn exited(events: &Receiver<Event>, timeout: Duration) -> bool {
  let deadline = Instant::now() + timeout;
  loop {
    let wait = deadline.saturating_duration_since(Instant::now());
    match glib::future_with_timeout(wait, events.recv()).await {
      Ok(Ok(Event::Stop)) => {}
      result => return result.is_ok(),
    }
  }
}

/// Waits `grace` for the recorder to exit, then interrupts it so it can finalize the file, and
/// kills it if that takes too long.
async fn reap(pid: Pid, events: &Receiver<Event>, grace: Duration) {
  for (wait, signal) in [(grace, Signal::INT), (STOP_TIMEOUT, Signal::KILL)] {
    if exited(events, wait).await {
      return;
    }
    let _ = kill_process(pid, signal);
  }
  exited(events, STOP_TIMEOUT).await;
}

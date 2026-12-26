use crate::state;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use std::{io, thread};

use rustix::io::Errno;
use rustix::process::{Signal, getpid, getppid, set_parent_process_death_signal};
use serde_json::Value;

pub const MUSIC_SINK: &str = "desktop_shell_music_sink";
const SEND_CAPTURE: &str = "desktop_shell_music_send_capture";

pub fn music_mix_enabled() -> bool {
  std::env::var_os("LINTEL_MUSIC_MIX").is_some_and(|value| value == "1")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Device {
  Output,
  Input,
}

impl Device {
  fn target(self) -> &'static str {
    match self {
      Self::Output => "@DEFAULT_AUDIO_SINK@",
      Self::Input => "@DEFAULT_AUDIO_SOURCE@",
    }
  }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct Volume {
  pub percent: u8,
  pub muted: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MusicChannel {
  Listen,
  Send,
}

impl MusicChannel {
  pub const ALL: [Self; 2] = [Self::Listen, Self::Send];

  fn node(self) -> &'static str {
    match self {
      Self::Listen => "desktop_shell_music_listen",
      Self::Send => "desktop_shell_music_send",
    }
  }

  /// Node volume at a full slider. A full-scale send would mask the voice it is mixed with, so
  /// the send tops out at the level of comfortable listening.
  fn full(self) -> f64 {
    match self {
      Self::Listen => 1.0,
      Self::Send => 0.8,
    }
  }

  fn slider(self, node_percent: f64) -> u8 {
    (node_percent / self.full()).round().min(255.0) as u8
  }

  fn set_level(self, target: &str, percent: u8) -> io::Result<()> {
    let value = format!("{:.2}%", f64::from(percent) * self.full());
    let status = Command::new("wpctl")
      .args(["set-volume", target, &value])
      .status()?;
    if !status.success() {
      return Err(io::Error::other("Could not set audio volume"));
    }
    Ok(())
  }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct StreamId {
  index: u32,
  pub recording: bool,
}

#[derive(PartialEq, Eq)]
pub struct Stream {
  pub id: StreamId,
  pub members: Vec<StreamId>,
  pub name: String,
  pub icon: String,
  pub volume: Volume,
  pub music: bool,
}

pub fn streams(player: u32, graph: Option<&[Value]>) -> Vec<Stream> {
  let music_inputs = graph.and_then(music_stream_ids).unwrap_or_default();
  let mut streams: Vec<Stream> = Vec::new();
  for (kind, recording) in [("sink-inputs", false), ("source-outputs", true)] {
    let Ok(output) = Command::new("pactl")
      .args(["--format=json", "list", kind])
      .output()
    else {
      continue;
    };
    let Ok(items) = serde_json::from_slice::<Vec<Value>>(&output.stdout) else {
      continue;
    };
    for stream in items.into_iter().filter_map(|item| {
      let index = u32::try_from(item["index"].as_u64()?).ok()?;
      let properties = &item["properties"];
      let music = !recording
        && (music_inputs.contains(&u64::from(index))
          || (player != 0
            && properties["application.process.id"]
              .as_str()
              .and_then(|pid| pid.parse().ok())
              == Some(player)));
      if properties["application.id"].as_str() == Some("lintel-mic-monitor")
        || properties["node.passive"].as_str() == Some("true")
        || (item["client"].is_null() && properties["media.role"].as_str() == Some("production"))
      {
        return None;
      }
      let label = ["application.name", "media.name", "node.name"]
        .into_iter()
        .find_map(|key| properties[key].as_str().filter(|name| !name.is_empty()))?;
      let percent = item["volume"]
        .as_object()?
        .values()
        .filter_map(|channel| {
          channel["value_percent"]
            .as_str()?
            .trim_end_matches('%')
            .parse::<u32>()
            .ok()
        })
        .max()?
        .min(u32::from(u8::MAX)) as u8;
      let icon = properties["application.icon_name"]
        .as_str()
        .or_else(|| properties["application.id"].as_str())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| label.to_ascii_lowercase());
      let id = StreamId { index, recording };
      Some(Stream {
        id,
        members: vec![id],
        name: label.to_owned(),
        icon,
        volume: Volume {
          percent,
          muted: item["mute"].as_bool().unwrap_or(false),
        },
        music,
      })
    }) {
      if let Some(group) = streams.iter_mut().find(|group| {
        group.id.recording == recording
          && group.music == stream.music
          && (stream.music || group.name.eq_ignore_ascii_case(&stream.name))
      }) {
        group.members.push(stream.id);
        if stream.id.index < group.id.index {
          group.id = stream.id;
        }
        group.volume.percent = group.volume.percent.max(stream.volume.percent);
        group.volume.muted &= stream.volume.muted;
      } else {
        streams.push(stream);
      }
    }
  }
  streams.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.index.cmp(&b.id.index)));
  streams
}

/// Whether a `pactl subscribe` line can change what the sound tab shows, skipping the client
/// events that every `pactl` call, including Lintel's own, produces.
pub fn mixer_event(line: &str) -> bool {
  line.split_whitespace().any(|word| {
    matches!(
      word,
      "sink" | "source" | "sink-input" | "source-output" | "server" | "card"
    )
  })
}

pub fn set_stream(id: StreamId, value: Option<u8>, muted: bool) -> io::Result<()> {
  let kind = if id.recording {
    "source-output"
  } else {
    "sink-input"
  };
  let (property, value) = match value {
    Some(volume) => ("volume", format!("{volume}%")),
    None => ("mute", if muted { "1" } else { "0" }.into()),
  };
  let status = Command::new("pactl")
    .args([
      format!("set-{kind}-{property}"),
      id.index.to_string(),
      value,
    ])
    .status()?;
  if !status.success() {
    return Err(io::Error::other("Application audio stream unavailable"));
  }
  Ok(())
}

pub fn get(device: Device) -> io::Result<Volume> {
  get_target(device.target())
}

fn get_target(target: &str) -> io::Result<Volume> {
  let output = Command::new("wpctl")
    .args(["get-volume", target])
    .output()?;
  let line = String::from_utf8_lossy(&output.stdout);
  let percent = line
    .split_whitespace()
    .nth(1)
    .and_then(|number| number.parse::<f32>().ok())
    .filter(|_| output.status.success())
    .ok_or_else(|| io::Error::other("Audio device unavailable"))?;
  Ok(Volume {
    percent: (100.0 * percent).round() as u8,
    muted: line.contains("[MUTED]"),
  })
}

pub fn set(device: Device, value: Option<u8>) -> io::Result<Volume> {
  set_target(device.target(), LevelChange::Slider(value))
}

pub enum LevelChange {
  Slider(Option<u8>),
  Unmute,
}

fn set_target(target: &str, change: LevelChange) -> io::Result<Volume> {
  let mut command = Command::new("wpctl");
  match change {
    LevelChange::Slider(Some(value)) => command.args(["set-volume", target, &format!("{value}%")]),
    LevelChange::Slider(None) => command.args(["set-mute", target, "toggle"]),
    LevelChange::Unmute => command.args(["set-mute", target, "0"]),
  };
  if !command.status()?.success() {
    return Err(io::Error::other("Could not set audio volume"));
  }
  get_target(target)
}

struct SavedMusic {
  levels: [Option<Volume>; 2],
  unsaved: bool,
}

impl SavedMusic {
  fn set(&mut self, channel: MusicChannel, volume: Volume) {
    let level = &mut self.levels[channel as usize];
    if *level != Some(volume) {
      *level = Some(volume);
      self.unsaved = true;
    }
  }

  fn save(&mut self) -> io::Result<()> {
    if self.unsaved {
      state::write("music-levels.json", &self.levels)?;
      self.unsaved = false;
    }
    Ok(())
  }
}

fn saved_music() -> std::sync::MutexGuard<'static, SavedMusic> {
  static LEVELS: OnceLock<Mutex<SavedMusic>> = OnceLock::new();
  LEVELS
    .get_or_init(|| {
      let levels = state::load("music-levels.json").unwrap_or_default();
      Mutex::new(SavedMusic {
        levels,
        unsaved: false,
      })
    })
    .lock()
    .unwrap()
}

pub fn set_music(channel: MusicChannel, node: u64, change: LevelChange) -> io::Result<Volume> {
  let target = node.to_string();
  let mut saved = saved_music();
  let volume = if let LevelChange::Slider(Some(percent)) = change {
    channel.set_level(&target, percent)?;
    Volume {
      percent,
      muted: get_target(&target)?.muted,
    }
  } else {
    let node = set_target(&target, change)?;
    // The read back volume is too coarse to recover the slider position exactly.
    let percent = saved.levels[channel as usize].map_or_else(
      || channel.slider(node.percent.into()),
      |level| level.percent,
    );
    Volume {
      percent,
      muted: node.muted,
    }
  };
  saved.set(channel, volume);
  saved.save()?;
  Ok(volume)
}

pub fn music_levels(objects: &[Value]) -> [Option<(u64, Volume)>; 2] {
  let mut saved = saved_music();
  let levels = MusicChannel::ALL.map(|channel| {
    let object = find_node(objects, channel.node())?;
    let node = id(object)?;
    let props = &object["info"]["params"]["Props"][0];
    let gain = props["channelVolumes"]
      .as_array()?
      .iter()
      .filter_map(Value::as_f64)
      .reduce(f64::max)?;
    let mut volume = Volume {
      // WirePlumber's displayed gain is cubic.
      percent: channel.slider(gain.cbrt() * 100.0),
      muted: props["mute"].as_bool().unwrap_or(false),
    };
    if let Some(wanted) = saved.levels[channel as usize] {
      let target = node.to_string();
      if wanted.percent != volume.percent && channel.set_level(&target, wanted.percent).is_ok() {
        volume.percent = wanted.percent;
      }
      if wanted.muted != volume.muted
        && Command::new("wpctl")
          .args(["set-mute", &target, if wanted.muted { "1" } else { "0" }])
          .status()
          .is_ok_and(|status| status.success())
      {
        volume.muted = wanted.muted;
      }
    } else {
      saved.set(channel, volume);
    }
    Some((node, volume))
  });
  if let Err(error) = saved.save() {
    eprintln!("Saving music levels: {error}");
  }
  levels
}

pub fn step_output(step: i32) -> io::Result<Volume> {
  let value = format!(
    "{}%{}",
    step.unsigned_abs(),
    if step > 0 { '+' } else { '-' }
  );
  let mut command = Command::new("wpctl");
  command.arg("set-volume");
  if step > 0 {
    command.args(["-l", "1"]);
  }
  let status = command.args([Device::Output.target(), &value]).status()?;
  if !status.success() {
    return Err(io::Error::other("Could not set output volume"));
  }
  get(Device::Output)
}

pub enum Route {
  Update { enabled: bool, revision: u64 },
  Lost(u64),
  Stop,
}

pub struct RouteStatus {
  pub enabled: bool,
  pub revision: u64,
  pub error: Option<String>,
}

const CONNECT_RETRIES: u8 = 12;
const RECONNECT_RETRIES: u8 = 20;
const RETRY_DELAY: Duration = Duration::from_millis(275);

pub fn route_worker() -> (
  Sender<Route>,
  async_channel::Receiver<RouteStatus>,
  thread::JoinHandle<()>,
) {
  let (send, receive) = mpsc::channel();
  let notify = send.clone();
  let (report, updates) = async_channel::bounded(1);
  let worker = thread::spawn(move || {
    let mut links = Vec::new();
    let mut watcher: Option<AudioHelper> = None;
    let mut active = None;
    let mut retry: u8 = 0;
    let mut generation: u64 = 0;
    let mut next_attempt: Option<Instant> = None;
    let reset =
      |links: &mut Vec<MusicLink>, watcher: &mut Option<AudioHelper>, generation: &mut u64| {
        *generation = generation.wrapping_add(1);
        links.clear();
        *watcher = None;
      };
    loop {
      let route = match next_attempt {
        None => receive.recv().map_err(Into::into),
        Some(at) => receive.recv_timeout(at.saturating_duration_since(Instant::now())),
      };
      match route {
        Ok(Route::Stop) | Err(RecvTimeoutError::Disconnected) => return,
        Ok(Route::Update {
          enabled: false,
          revision,
        }) => {
          retry = 0;
          next_attempt = None;
          active = None;
          reset(&mut links, &mut watcher, &mut generation);
          let _ = report.force_send(RouteStatus {
            enabled: false,
            revision,
            error: None,
          });
          continue;
        }
        Ok(Route::Update {
          enabled: true,
          revision,
        }) => {
          active = Some(revision);
          retry = CONNECT_RETRIES;
          next_attempt = None;
        }
        Ok(Route::Lost(lost)) => {
          if active.is_none() || lost != generation {
            continue;
          }
          if retry == 0 {
            reset(&mut links, &mut watcher, &mut generation);
            retry = RECONNECT_RETRIES;
            next_attempt = None;
          } else {
            if watcher.as_mut().is_some_and(AudioHelper::exited) {
              reset(&mut links, &mut watcher, &mut generation);
            }
            continue;
          }
        }
        Err(RecvTimeoutError::Timeout) => {
          next_attempt = None;
        }
      }
      if let Some(revision) = active {
        if watcher.is_none()
          && let Ok(helper) = AudioHelper::pipewire_monitor()
        {
          watcher = Some(helper.watch_exit(notify.clone(), generation));
        }
        match sync_links(&mut links, &notify, generation) {
          Ok(true) => {
            if watcher.is_none()
              && let Ok(helper) = AudioHelper::pipewire_monitor()
            {
              watcher = Some(helper.watch_exit(notify.clone(), generation));
            }
            let _ = report.force_send(RouteStatus {
              enabled: true,
              revision,
              error: None,
            });
            retry = 0;
            next_attempt = None;
          }
          Ok(false) if retry > 1 => {
            retry -= 1;
            next_attempt = Some(Instant::now() + RETRY_DELAY);
          }
          Err(_) if retry > 1 => {
            reset(&mut links, &mut watcher, &mut generation);
            retry -= 1;
            next_attempt = Some(Instant::now() + RETRY_DELAY);
          }
          failed => {
            reset(&mut links, &mut watcher, &mut generation);
            active = None;
            retry = 0;
            next_attempt = None;
            let error = failed.map_or_else(
              |error| error.to_string(),
              |_| "Music microphone ports did not connect".into(),
            );
            let _ = report.force_send(RouteStatus {
              enabled: false,
              revision,
              error: Some(error),
            });
          }
        }
      }
    }
  });
  (send, updates, worker)
}

pub fn graph() -> io::Result<Vec<Value>> {
  let output = Command::new("pw-dump").output()?;
  if !output.status.success() {
    return Err(io::Error::other("PipeWire is unavailable"));
  }
  serde_json::from_slice(&output.stdout).map_err(io::Error::other)
}

fn props(object: &Value) -> &Value {
  &object["info"]["props"]
}

fn id(object: &Value) -> Option<u64> {
  object["id"].as_u64()
}

fn find_node<'a>(objects: &'a [Value], name: &str) -> Option<&'a Value> {
  objects.iter().find(|object| {
    object["type"] == "PipeWire:Interface:Node" && props(object)["node.name"] == name
  })
}

fn music_stream_ids(objects: &[Value]) -> Option<Vec<u64>> {
  let sink = id(find_node(objects, MUSIC_SINK)?)?;
  Some(
    objects
      .iter()
      .filter_map(|object| {
        let from = object["info"]["output-node-id"].as_u64()?;
        if object["info"]["input-node-id"].as_u64()? != sink {
          return None;
        }
        // PipeWire-Pulse exposes the stream's serial as its sink-input index.
        let stream = objects.iter().find(|node| id(node) == Some(from))?;
        props(stream)["object.serial"].as_u64()
      })
      .collect(),
  )
}

struct MusicLink {
  ports: (u64, u64),
  helper: AudioHelper,
}

pub struct AudioHelper(Child);

impl AudioHelper {
  fn spawn(mut command: Command, stdout: Stdio) -> io::Result<Self> {
    command.stdin(Stdio::null()).stdout(stdout);
    let parent = getpid();
    // Release the PipeWire streams and links even if the shell crashes.
    unsafe {
      command.pre_exec(move || {
        set_parent_process_death_signal(Some(Signal::TERM))?;
        if getppid() != Some(parent) {
          return Err(Errno::SRCH.into());
        }
        Ok(())
      });
    }
    command.spawn().map(Self)
  }

  pub fn monitoring() -> io::Result<Self> {
    let mut command = Command::new("pw-loopback");
    command.args([
      "--name",
      "lintel-mic-monitor",
      "--capture-props",
      "{ application.id = lintel-mic-monitor node.dont-fallback = true }",
      "--playback-props",
      "{ application.id = lintel-mic-monitor }",
    ]);
    Self::spawn(command, Stdio::null())
  }

  /// Runs `pactl subscribe`, whose output lines end when it exits.
  pub fn subscribe() -> io::Result<(Self, gio::DataInputStream)> {
    let mut command = Command::new("pactl");
    command.arg("subscribe");
    let mut helper = Self::spawn(command, Stdio::piped())?;
    let stdout = helper.0.stdout.take().expect("piped stdout");
    let stream = gio::UnixInputStream::take_fd(stdout.into());
    Ok((helper, gio::DataInputStream::new(&stream)))
  }

  /// Connects to PipeWire and exits when the daemon disconnects, since `pw-link --monitor`
  /// stays alive across PipeWire restarts without re-establishing links.
  fn pipewire_monitor() -> io::Result<Self> {
    let mut command = Command::new("pw-mon");
    command
      .args(["--no-colors", "--hide-props", "--hide-params"])
      .stderr(Stdio::null());
    Self::spawn(command, Stdio::piped())
  }

  fn watch_exit(mut self, notify: Sender<Route>, generation: u64) -> Self {
    let mut stdout = self.0.stdout.take().expect("piped stdout");
    thread::spawn(move || {
      let _ = io::copy(&mut stdout, &mut io::sink());
      let _ = notify.send(Route::Lost(generation));
    });
    self
  }

  pub fn exited(&mut self) -> bool {
    self.0.try_wait().is_ok_and(|status| status.is_some())
  }

  pub fn pid(&self) -> u32 {
    self.0.id()
  }
}

impl Drop for AudioHelper {
  fn drop(&mut self) {
    // A child watch may have reaped it, so its pid could belong to another process.
    if let Ok(None) = self.0.try_wait() {
      let _ = self.0.kill();
      let _ = self.0.wait();
    }
  }
}

impl MusicLink {
  fn connect(ports: (u64, u64), notify: Sender<Route>, generation: u64) -> io::Result<Self> {
    let mut command = Command::new("pw-link");
    command.args([
      "--monitor",
      "--passive",
      &ports.0.to_string(),
      &ports.1.to_string(),
    ]);
    Ok(Self {
      ports,
      helper: AudioHelper::spawn(command, Stdio::piped())?.watch_exit(notify, generation),
    })
  }
}

fn sync_links(
  links: &mut Vec<MusicLink>,
  notify: &Sender<Route>,
  generation: u64,
) -> io::Result<bool> {
  let objects = graph()?;
  let sink = find_node(&objects, SEND_CAPTURE)
    .and_then(id)
    .ok_or_else(|| io::Error::other("Music microphone is unavailable"))?;
  let source = find_node(&objects, MUSIC_SINK)
    .and_then(id)
    .ok_or_else(|| io::Error::other("Music output is unavailable"))?;
  let port = |node, direction: &str, channel: &str| {
    objects
      .iter()
      .find(|object| {
        object["type"] == "PipeWire:Interface:Port"
          && props(object)["node.id"].as_u64() == Some(node)
          && props(object)["port.direction"] == direction
          && props(object)["audio.channel"] == channel
          && (direction != "out" || props(object)["port.monitor"].as_bool() == Some(true))
      })
      .and_then(id)
  };
  let channels = ["FL", "FR"]
    .into_iter()
    .map(|channel| Some((port(source, "out", channel)?, port(sink, "in", channel)?)))
    .collect::<Option<Vec<_>>>();
  let Some(channels) = channels else {
    links.clear();
    return Ok(false);
  };
  links.retain(|link| channels.contains(&link.ports));
  let mut ready = true;
  for ports in channels {
    let connected = objects.iter().any(|object| {
      object["type"] == "PipeWire:Interface:Link"
        && object["info"]["output-port-id"] == ports.0
        && object["info"]["input-port-id"] == ports.1
    });
    if !connected {
      ready = false;
      if let Some(link) = links.iter_mut().find(|link| link.ports == ports) {
        if link.helper.exited() {
          return Err(io::Error::other("Could not send music to the microphone"));
        }
      } else {
        links.push(MusicLink::connect(ports, notify.clone(), generation)?);
      }
    }
  }
  Ok(ready)
}

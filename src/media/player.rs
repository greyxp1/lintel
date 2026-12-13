use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
  QueueSong, Song, Track, shuffle,
  stream::{self, Stream},
};
use crate::{Result, state};

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Session {
  songs: Vec<Song>,
  index: usize,
  position: f64,
  volume: f64,
  muted: bool,
  repeat: u8,
  shuffled: bool,
}

impl Default for Session {
  fn default() -> Self {
    Self {
      songs: vec![],
      index: 0,
      position: 0.,
      volume: 0.7,
      muted: false,
      repeat: 0,
      shuffled: false,
    }
  }
}

impl Session {
  fn load() -> Self {
    // Import the last daemon queue once, in playback order.
    let mut saved: Self = state::load("player.json").unwrap_or_else(|| {
      let path = gio::glib::user_config_dir().join("yt-music-player/daemon.json");
      let Some(old) = state::read::<Value>(path) else {
        return Self::default();
      };
      let mut session: Self = serde_json::from_value(old.clone()).unwrap_or_default();
      let catalog: HashMap<_, _> = session.songs.drain(..).map(|s| (s.id.clone(), s)).collect();
      session.songs = super::youtube::items(&old["order"])
        .filter_map(|index| {
          let id = old["queue"][index.as_u64()? as usize].as_str()?;
          catalog.get(id).cloned()
        })
        .collect();
      session
    });
    if saved.index >= saved.songs.len() {
      saved.index = 0;
      saved.position = 0.;
    }
    saved.repeat = saved.repeat.min(2);
    saved.volume = saved.volume.clamp(0., 1.);
    saved
  }
}

#[derive(Serialize, Deserialize, Default)]
pub struct Snapshot {
  pub songs: Vec<Song>,
  pub index: usize,
  pub playing: bool,
  pub position: f64,
  pub duration: f64,
  pub volume: f64,
  pub repeat: String,
}

#[derive(Serialize, Deserialize)]
pub enum WindowCommand {
  AccountChanged,
  Get,
  Control(String),
  Play(Vec<Song>, usize, bool),
  Append(Song),
  Jump(usize, String),
  Seek(f64),
  Volume(f64),
  Repeat,
}

pub(super) struct Player {
  session: Session,
  pub track: Track,
  updates: async_channel::Sender<Track>,
  generation: u64,
  failures: usize,
  current: Option<(String, Arc<Stream>)>,
  next: Option<(String, Arc<Stream>)>,
}

static PLAYER: OnceLock<Mutex<Player>> = OnceLock::new();
pub(super) fn player() -> MutexGuard<'static, Player> {
  PLAYER.get().unwrap().lock().unwrap()
}

pub fn subscribe_tracks() -> async_channel::Receiver<Track> {
  let (updates, rx) = async_channel::unbounded();
  let session = Session::load();
  let mut p = Player {
    track: Track {
      position: session.position,
      ..Default::default()
    },
    session,
    updates,
    generation: 0,
    failures: 0,
    current: None,
    next: None,
  };
  p.queue();
  p.publish();
  assert!(PLAYER.set(Mutex::new(p)).is_ok());
  rx
}

impl Player {
  fn queue(&mut self) {
    self.track.queue = Arc::new(self.session.songs.iter().map(|s| s.id.clone()).collect());
    self.track.queue_songs = Arc::new(
      self
        .session
        .songs
        .iter()
        .map(|s| QueueSong {
          title: s.title.clone(),
          artist: s.artist.clone(),
          art: s.art.clone(),
          seconds: s.seconds,
        })
        .collect(),
    );
  }

  fn publish(&mut self) {
    let t = &mut self.track;
    t.queue_index = self.session.index;
    if let Some(s) = self.session.songs.get(self.session.index) {
      if t.id != s.id {
        t.duration = s.seconds as f64;
      }
      t.id.clone_from(&s.id);
      t.title.clone_from(&s.title);
      t.artist.clone_from(&s.artist);
      t.art.clone_from(&s.art);
      t.player_pid = std::process::id();
    } else {
      *t = Track::default();
    }
    t.at_end = !t.playing && t.duration > 0. && t.position + 0.5 >= t.duration;
    let _ = self.updates.try_send(t.clone());
  }

  fn save(&mut self) {
    self.session.position = self.track.elapsed();
    if let Err(e) = state::write("player.json", &self.session) {
      eprintln!("Saving player: {e}");
    }
  }

  fn restart(&mut self, position: f64) {
    // A seek or track change invalidates both the decoder and any pending resolution.
    self.generation = self.generation.wrapping_add(1);
    let generation = self.generation;
    self.track.position = position.max(0.);
    self.track.progressing_since = None;
    self.publish();
    self.save();
    if self.track.playing {
      let id = self.track.id.clone();
      let stream = if self.current.as_ref().is_some_and(|(key, _)| *key == id) {
        self.current.as_ref().map(|(_, s)| s.clone())
      } else {
        self.current = None;
        self
          .next
          .take()
          .filter(|(key, _)| *key == id)
          .map(|(_, s)| s)
      };
      thread::spawn(move || {
        let mut result = play(generation, &id, position, stream);
        if result.is_err() {
          let mut p = player();
          if p.generation != generation {
            return;
          }
          // A loaded stream can expire. Resolve it once more at the last position.
          if p.current.take().is_some() {
            let at = p.track.elapsed();
            p.track.position = at;
            p.track.progressing_since = None;
            p.publish();
            drop(p);
            result = play(generation, &id, at, None);
          }
        }
        let mut p = player();
        if p.generation != generation {
          return;
        }
        if let Err(e) = result {
          eprintln!("Music playback: {e}");
          p.current = None;
          p.failures += 1;
          if p.failures < p.session.songs.len().min(5)
            && (p.session.index + 1 < p.session.songs.len() || p.session.repeat != 0)
          {
            p.advance(false);
            return;
          }
          p.failures = 0;
          p.track.playing = false;
          let at = p.track.elapsed();
          p.restart(at);
        } else {
          p.failures = 0;
          p.advance(true);
        }
      });
    }
  }

  fn advance(&mut self, ended: bool) {
    let s = &mut self.session;
    if s.songs.is_empty() {
      return;
    }
    if !ended || s.repeat != 2 {
      s.index = (s.index + 1) % s.songs.len();
      if ended && s.index == 0 && s.repeat == 0 {
        self.track.playing = false;
      }
    }
    self.restart(0.);
  }

  pub fn command(&mut self, cmd: &str) -> Result<()> {
    let pos = self.track.elapsed();
    match cmd {
      "prev" => {
        if pos <= 3. {
          if self.session.index > 0 {
            self.session.index -= 1;
          } else if self.session.repeat != 0 {
            self.session.index = self.session.songs.len().saturating_sub(1);
          }
        }
        self.restart(0.);
      }
      "next" => self.advance(false),
      "play" | "pause" | "toggle" | "stop" | "rewind" => {
        let play = matches!(cmd, "play" | "rewind") || cmd == "toggle" && !self.track.playing;
        if play != self.track.playing || matches!(cmd, "stop" | "rewind") {
          self.track.playing = play;
          self.restart(
            if matches!(cmd, "stop" | "rewind") || play && self.track.at_end {
              0.
            } else {
              pos
            },
          );
        }
      }
      _ => return Err("Unknown playback command".into()),
    }
    Ok(())
  }

  pub fn seek(&mut self, seconds: f64) {
    if self.track.has_track() && seconds.is_finite() {
      self.restart(seconds.clamp(0., self.track.duration.max(0.)));
    }
  }

  pub fn volume(&self) -> f64 {
    if self.session.muted {
      0.
    } else {
      self.session.volume
    }
  }

  pub fn set_volume(&mut self, level: f64) {
    if level.is_finite() {
      self.session.volume = level.clamp(0., 1.);
      self.session.muted = false;
      self.publish();
      self.save();
    }
  }

  pub fn repeat(&self) -> &'static str {
    ["None", "Playlist", "Track"][self.session.repeat as usize]
  }

  pub fn shuffled(&self) -> bool {
    self.session.shuffled
  }

  pub fn set_repeat(&mut self, mode: &str) -> bool {
    self.session.repeat = match mode {
      "None" => 0,
      "Playlist" => 1,
      "Track" => 2,
      _ => return false,
    };
    self.publish();
    self.save();
    true
  }

  pub fn window(&mut self, action: WindowCommand) -> Result<String> {
    use WindowCommand::*;
    match action {
      AccountChanged => {}
      Get => {
        return Ok(serde_json::to_string(&Snapshot {
          songs: self.session.songs.clone(),
          index: self.session.index,
          playing: self.track.playing,
          position: self.track.elapsed(),
          duration: self.track.duration,
          volume: self.volume(),
          repeat: self.repeat().into(),
        })?);
      }
      Control(cmd) => self.command(&cmd)?,
      Play(mut songs, index, shuffle) => {
        if index >= songs.len() {
          return Err("Missing track".into());
        }
        if shuffle {
          super::shuffle(&mut songs)?;
        }
        self.start(songs, index, 0., shuffle);
      }
      Append(song) => {
        self.session.songs.push(song);
        self.queue();
        self.publish();
        self.save();
      }
      Jump(index, id) => {
        if self.session.songs.get(index).is_none_or(|s| s.id != id) {
          return Err("The playback queue changed".into());
        }
        self.session.index = index;
        self.track.playing = true;
        self.restart(0.);
      }
      Seek(at) => self.seek(at),
      Volume(value) => self.set_volume(value),
      Repeat => {
        self.set_repeat(match self.repeat() {
          "None" => "Playlist",
          "Playlist" => "Track",
          _ => "None",
        });
      }
    }
    Ok(String::new())
  }

  fn start(&mut self, songs: Vec<Song>, index: usize, position: f64, shuffled: bool) {
    self.failures = 0;
    self.session.songs = songs;
    self.session.index = index;
    self.session.shuffled = shuffled;
    self.queue();
    self.track.playing = true;
    self.restart(position);
  }

  pub fn status(&self) -> Value {
    let t = &self.track;
    let status = if !t.has_track() {
      "idle"
    } else if t.playing {
      "playing"
    } else {
      "paused"
    };
    let song = self.session.songs.get(t.queue_index).map(|s| {
      json!({
        "id": s.id, "title": s.title, "artists": s.artist.split(", ").collect::<Vec<_>>(),
        "album": s.album
      })
    });
    json!({
      "running": true, "version": env!("CARGO_PKG_VERSION"), "state": status,
      "position": t.elapsed(), "duration": t.duration,
      "volume": (self.session.volume * 100.).round() as u32, "muted": self.session.muted,
      "repeat": (["off", "all", "one"][self.session.repeat as usize]), "shuffle": self.shuffled(),
      "song": song, "queue": {"index": t.queue_index, "length": t.queue.len()},
      "account": {"signedIn": super::youtube::signed_in()}
    })
  }
}

fn play(generation: u64, id: &str, position: f64, cached: Option<Arc<Stream>>) -> Result<()> {
  let stream = match cached {
    Some(s) => s,
    None => Stream::open(id)?,
  };
  let duration = stream.duration;
  {
    let mut p = player();
    if generation != p.generation {
      return Ok(());
    }
    p.current = Some((id.into(), stream.clone()));
    p.track.duration = duration;
    let index = p.session.index;
    if p.session.songs[index].seconds == 0 {
      p.session.songs[index].seconds = duration.round() as i32;
    }
  }
  let mut first = true;
  let mut prefetch = false;
  let mut saved = position;
  stream::play(stream, position.min(duration), |position| {
    let mut p = player();
    if p.generation != generation {
      return None;
    }
    if first || (p.track.elapsed() - position).abs() > 0.25 {
      p.track.position = position;
      p.track.progressing_since = Some(Instant::now());
      p.publish();
      first = false;
    }
    if position - saved > 15. {
      p.save();
      saved = position;
    }
    if !prefetch && duration - position < 15. {
      prefetch = true;
      if let Some(next) = p.track.queue.get(p.session.index + 1).cloned()
        && p.next.as_ref().is_none_or(|(id, _)| id != &next)
      {
        thread::spawn(move || {
          if let Ok(stream) = Stream::open(&next) {
            let mut p = player();
            if p.generation == generation {
              p.next = Some((next, stream));
            }
          }
        });
      }
    }
    Some(p.volume() as f32)
  })
}

pub fn control(command: &str, rewind: bool) {
  if let Err(e) = player().command(if rewind { "rewind" } else { command }) {
    eprintln!("Music control: {e}");
  }
}

pub fn seek(seconds: f64) -> bool {
  player().seek(seconds);
  true
}

pub fn shutdown() {
  let mut p = player();
  p.generation += 1;
  p.save();
}

pub(super) fn start(songs: Vec<Song>, index: usize, position: f64, shuffled: bool) {
  player().start(songs, index, position, shuffled);
}

pub fn play_result(song: Song) -> Result<()> {
  start(vec![song], 0, 0., false);
  Ok(())
}

pub fn move_queue(expected: &[String], from: usize, to: usize) -> Result<()> {
  let mut p = player();
  let s = &mut p.session;
  if from >= expected.len() || to >= expected.len() || s.songs.iter().map(|s| &s.id).ne(expected) {
    return Err("The playback queue changed".into());
  }
  let song = s.songs.remove(from);
  s.songs.insert(to, song);
  if s.index == from {
    s.index = to;
  } else if from < s.index && to >= s.index {
    s.index -= 1;
  } else if from > s.index && to <= s.index {
    s.index += 1;
  }
  p.queue();
  p.publish();
  p.save();
  Ok(())
}

pub(super) fn sync(expected: &[String], songs: Vec<Song>) -> Result<()> {
  let mut p = player();
  if p.track.queue.as_slice() != expected {
    return Err("The playback queue changed".into());
  }
  let mut catalog: HashMap<_, _> = songs.into_iter().map(|s| (s.id.clone(), s)).collect();
  let before = expected[..p.session.index]
    .iter()
    .filter(|id| catalog.contains_key(*id))
    .count();
  let removed = !catalog.contains_key(&p.track.id);
  let mut order: Vec<_> = expected
    .iter()
    .filter_map(|id| catalog.remove(id))
    .collect();
  let mut added: Vec<_> = catalog.keys().cloned().collect();
  shuffle(&mut added)?;
  order.extend(added.iter().filter_map(|id| catalog.remove(id)));
  if before == order.len() {
    p.session.index = 0;
    if p.session.repeat == 0 {
      p.track.playing = false;
    }
  } else {
    p.session.index = before;
  }
  p.session.songs = order;
  p.queue();
  if removed {
    p.restart(0.);
  } else {
    p.publish();
    p.save();
  }
  Ok(())
}

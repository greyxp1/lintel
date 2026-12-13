mod login;
mod lyrics;
mod mpris;
mod player;
mod stream;
mod youtube;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Instant;

use image::{ImageReader, Limits};
use serde::{Deserialize, Serialize};

pub use lyrics::lyrics;
pub use mpris::{notify, player_cli, register, watch_player, window_call};
pub use player::{
  Snapshot, WindowCommand, control, move_queue, play_result, seek, shutdown, subscribe_tracks,
};
pub use youtube::{add_song, cli, logout, playlists, search, sign_in};
pub use youtube::{catalog, signed_in};

use crate::Result as MediaResult;
use crate::state;

#[derive(Default, Clone, PartialEq)]
pub struct Track {
  pub id: String,
  pub queue: Arc<Vec<String>>,
  pub queue_songs: Arc<Vec<QueueSong>>,
  pub queue_index: usize,
  pub position: f64,
  pub duration: f64,
  pub progressing_since: Option<Instant>,
  pub title: String,
  pub artist: String,
  pub art: String,
  pub playing: bool,
  pub at_end: bool,
  pub player_pid: u32,
}

impl Track {
  pub fn has_track(&self) -> bool {
    !self.id.is_empty()
  }

  pub fn has_lyric_metadata(&self) -> bool {
    !self.title.is_empty() && !self.artist.is_empty() && self.duration > 0.0
  }

  pub fn elapsed(&self) -> f64 {
    let delta = self
      .progressing_since
      .map_or(0.0, |since| since.elapsed().as_secs_f64());
    if self.duration > 0.0 {
      (self.position + delta).clamp(0.0, self.duration)
    } else {
      (self.position + delta).max(0.0)
    }
  }
}

#[derive(Clone, PartialEq)]
pub struct QueueSong {
  pub title: String,
  pub artist: String,
  pub seconds: i32,
  pub art: String,
}

#[derive(Clone)]
pub struct Bookmark {
  pub id: String,
  pub order: Arc<Vec<String>>,
  pub position: f64,
}

#[derive(Clone)]
pub struct Art {
  pub data: Vec<u8>,
  pub width: i32,
  pub height: i32,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct Song {
  #[serde(rename = "ID", alias = "id")]
  pub id: String,
  #[serde(alias = "title")]
  pub title: String,
  #[serde(alias = "artist")]
  pub artist: String,
  #[serde(alias = "art")]
  pub art: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  set_video_id: Option<String>,
  #[serde(alias = "album", skip_serializing_if = "String::is_empty")]
  album: String,
  #[serde(rename = "AlbumID", skip_serializing_if = "String::is_empty")]
  album_id: String,
  #[serde(alias = "seconds")]
  pub seconds: i32,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Playlist {
  #[serde(rename = "ID")]
  pub id: String,
  pub name: String,
  pub art: String,
  pub partial: bool,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub songs: Vec<String>,
}

pub fn save_playlist(playlist: Option<&Playlist>) {
  if let Err(error) = state::write("playlist.json", &playlist) {
    eprintln!("Save music playlist: {error}");
  }
}

pub fn restore_playlist(queue: &[String], current: &str) -> Option<Playlist> {
  if let Some(playlist) = state::load::<Option<Playlist>>("playlist.json") {
    let playlist = playlist?;
    let songs: HashSet<_> = playlist.songs.iter().map(String::as_str).collect();
    return (!playlist.id.is_empty()
      && songs.contains(current)
      && queue.iter().all(|id| songs.contains(id.as_str())))
    .then_some(playlist);
  }

  // Older Lintel builds saved the playlist catalog but didn't record the selection.
  let ids: HashSet<_> = queue.iter().map(String::as_str).collect();
  let mut matched = None;
  let cache = gio::glib::user_cache_dir().join("lintel/playlists");
  for entry in fs::read_dir(cache).ok()?.flatten() {
    let Some(PlaylistReply {
      mut playlist,
      songs,
    }) = state::read(entry.path())
    else {
      continue;
    };
    if playlist.id.is_empty()
      || songs
        .iter()
        .map(|song| song.id.as_str())
        .collect::<HashSet<_>>()
        != ids
    {
      continue;
    }
    if matched.is_some() {
      return None;
    }
    playlist.songs = songs.into_iter().map(|song| song.id).collect();
    matched = Some(playlist);
  }
  matched
}

impl Playlist {
  pub fn pin(value: &str) -> MediaResult<Self> {
    let (name, id) = value.split_once('=').ok_or("expected playlist NAME=ID")?;
    let name = name.trim();
    let id = id.trim();
    if name.is_empty()
      || id.is_empty()
      || id.len() > 128
      || !id
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
      return Err("expected a playlist name and a YouTube Music playlist ID".into());
    }
    Ok(Self {
      name: name.to_owned(),
      id: id.to_owned(),
      ..Self::default()
    })
  }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "PascalCase")]
struct PlaylistReply {
  playlist: Playlist,
  songs: Vec<Song>,
}

impl PlaylistReply {
  fn into_playlist(mut self) -> (Playlist, Vec<Song>) {
    self.playlist.songs = self.songs.iter().map(|song| song.id.clone()).collect();
    (self.playlist, self.songs)
  }
}

pub enum Library {
  Connected(Vec<Playlist>),
  Disconnected,
  Expired,
}

pub fn cached_library() -> Option<Vec<Playlist>> {
  if !youtube::signed_in() {
    return None;
  }
  state::read(youtube::cache("library.json"))
}

pub struct PreparedPlaylist {
  playlist: Playlist,
  songs: Vec<Song>,
  index: usize,
  position: f64,
}

impl PreparedPlaylist {
  pub fn first_song(&self) -> Option<(&Song, f64)> {
    self.songs.get(self.index).map(|song| (song, self.position))
  }

  pub fn play(self) -> MediaResult<Playlist> {
    player::start(self.songs, self.index, self.position, true);
    Ok(self.playlist)
  }
}

fn shuffle<T>(ids: &mut [T]) -> MediaResult<()> {
  for i in (1..ids.len()).rev() {
    ids.swap(
      i,
      gio::glib::random_int_range(0, i32::try_from(i + 1)?) as usize,
    );
  }
  Ok(())
}

pub fn prepare_playlist(
  playlist: Playlist,
  bookmark: Option<Bookmark>,
) -> MediaResult<PreparedPlaylist> {
  let (playlist, songs) =
    youtube::playlist(&playlist.id, true, bookmark.is_none())?.into_playlist();
  let mut ids = playlist.songs.clone();
  if ids.is_empty() {
    return Err("This playlist has no playable tracks".into());
  }
  let mut position = 0.0;
  let start = if let Some(bookmark) = &bookmark {
    let mut remaining: HashSet<_> = ids.iter().collect();
    let mut restored: Vec<_> = bookmark
      .order
      .iter()
      .filter(|id| remaining.remove(id))
      .cloned()
      .collect();
    let exact = restored.iter().position(|id| *id == bookmark.id);
    let index = exact.or_else(|| {
      let previous = bookmark.order.iter().position(|id| *id == bookmark.id)?;
      bookmark
        .order
        .iter()
        .skip(previous + 1)
        .find_map(|next| restored.iter().position(|id| id == next))
    });
    if let Some(index) = index {
      if exact.is_some() {
        position = bookmark.position;
      }
      let mut added: Vec<_> = ids
        .iter()
        .filter(|id| remaining.remove(id))
        .cloned()
        .collect();
      shuffle(&mut added)?;
      restored.extend(added);
      ids = restored;
      index
    } else {
      shuffle(&mut ids)?;
      0
    }
  } else {
    shuffle(&mut ids)?;
    0
  };
  let mut catalog: HashMap<_, _> = songs.into_iter().map(|s| (s.id.clone(), s)).collect();
  let songs = ids.iter().filter_map(|id| catalog.remove(id)).collect();
  Ok(PreparedPlaylist {
    playlist,
    songs,
    index: start,
    position,
  })
}

pub fn refresh_playlist(previous: Playlist, queue: Arc<Vec<String>>) -> MediaResult<Playlist> {
  let (playlist, songs) = youtube::playlist(&previous.id, false, false)?.into_playlist();
  sync_playlist_queue(&previous, &playlist, &queue, songs)?;
  Ok(playlist)
}

fn sync_playlist_queue(
  previous: &Playlist,
  playlist: &Playlist,
  queue: &[String],
  songs: Vec<Song>,
) -> MediaResult<()> {
  let old_ids: HashSet<_> = previous.songs.iter().collect();
  let new_ids: HashSet<_> = playlist.songs.iter().collect();
  // Adapt the playing queue only if it still represents this playlist.
  if old_ids == new_ids
    || old_ids.len() != queue.len()
    || !queue.iter().all(|id| old_ids.contains(id))
  {
    return Ok(());
  }
  player::sync(queue, songs)
}

pub fn remove_song(
  previous: Playlist,
  queue: Arc<Vec<String>>,
  song: &str,
) -> MediaResult<Playlist> {
  let (playlist, songs) = youtube::remove(&previous.id, song)?.into_playlist();
  // The remote edit has already succeeded even if the local queue changed.
  if let Err(error) = sync_playlist_queue(&previous, &playlist, &queue, songs) {
    eprintln!("Playlist queue: {error}");
  }
  Ok(playlist)
}

#[derive(Default, Deserialize, Serialize)]
pub struct Lyrics {
  #[serde(default)]
  source: String,
  #[serde(default)]
  pub instrumental: bool,
  pub lines: Vec<LyricLine>,
}

#[derive(Deserialize, Serialize)]
pub struct LyricLine {
  pub text: String,
  pub start: Option<f64>,
  pub end: Option<f64>,
  #[serde(default)]
  pub words: Vec<LyricWord>,
}

#[derive(Deserialize, Serialize)]
pub struct LyricWord {
  pub start: f64,
  #[serde(default)]
  pub end: Option<f64>,
  pub end_byte: u32,
}

pub fn artwork_accent(art: &Art) -> Option<u32> {
  let mut sums = [0_u64; 3];
  let mut weight_sum = 0_u64;
  for &[blue, green, red, alpha] in art.data.as_chunks::<4>().0.iter().step_by(11) {
    let peak = red.max(green).max(blue);
    let chroma = peak - red.min(green).min(blue);
    if alpha < 220 || chroma < 24 || peak < 64 {
      continue;
    }
    let weight = u64::from(chroma).pow(2);
    for (sum, channel) in sums.iter_mut().zip([red, green, blue]) {
      *sum += u64::from(channel) * weight;
    }
    weight_sum += weight;
  }
  if weight_sum == 0 {
    return None;
  }
  let channels = sums.map(|sum| sum / weight_sum);
  let peak = channels[0].max(channels[1]).max(channels[2]);
  Some(channels.into_iter().fold(0_u32, |rgb, channel| {
    (rgb << 8) | (144 + channel * 101 / peak) as u32
  }))
}

pub fn artwork(url: &str, size: u32) -> Option<Art> {
  let mut url = url.to_owned();
  let host = url.strip_prefix("https://")?.split('/').next()?;
  if matches!(
    host,
    "lh3.googleusercontent.com" | "yt3.googleusercontent.com"
  ) {
    if let Some(suffix) = url.rfind('=') {
      url.truncate(suffix);
    }
    url.push_str(&format!("=w{size}-h{size}-rj"));
  }
  let response = crate::process::download(&url, "2097152", &[])
    .ok()
    .filter(|response| response.status.success())?;
  decode_art(response.stdout, size)
}

pub fn decode_art(bytes: Vec<u8>, size: u32) -> Option<Art> {
  let mut reader = ImageReader::new(Cursor::new(bytes))
    .with_guessed_format()
    .ok()?;
  let mut limits = Limits::default();
  limits.max_image_width = Some(2048);
  limits.max_image_height = Some(2048);
  limits.max_alloc = Some(20 << 20);
  reader.limits(limits);
  Some(thumbnail_art(reader.decode().ok()?, size, size))
}

pub fn thumbnail_art(image: image::DynamicImage, width: u32, height: u32) -> Art {
  let pixels = image.thumbnail(width, height).into_rgba8();
  let (width, height) = (pixels.width() as i32, pixels.height() as i32);
  let mut data = pixels.into_raw();
  for px in data.as_chunks_mut::<4>().0 {
    let alpha = u16::from(px[3]);
    px.swap(0, 2);
    for channel in &mut px[..3] {
      *channel = (u16::from(*channel) * alpha / 255) as u8;
    }
  }
  Art {
    data,
    width,
    height,
  }
}

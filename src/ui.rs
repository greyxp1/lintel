mod catalog;
use crate::media::Playback;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cairo::{Context, Format, ImageSurface, Operator};
use gio::glib::DateTime;
use pango::Alignment::{Center, Left, Right};
use pango::Weight::{Bold, Medium, Normal, Semibold};
use pango::{Alignment, EllipsizeMode, FontDescription, SCALE, Weight};

use crate::audio::{AudioHelper, Device, MusicChannel, Stream, StreamId, Volume};
use crate::media::{Art, Bookmark, LyricLine, Lyrics, Playlist, QueueSong, Song, Track};
use crate::recording::State as Recording;
use crate::scroll::{Delta, Scroll};

pub(crate) const TEXT: u32 = 0xcdd6f4;
pub(crate) const DIM: u32 = 0xa6adc8;
pub(crate) const ACCENT: u32 = 0xcba6f7;
pub(crate) const ERROR: u32 = 0xf38ba8;

const HEADER_WIDTH: i32 = 408;
pub const WIDTH: i32 = 784;
pub const HEADER_X: i32 = (WIDTH - HEADER_WIDTH) / 2;
const MUSIC_PANEL_X: i32 = 18;
const MUSIC_PANEL_WIDTH: i32 = WIDTH - 2 * MUSIC_PANEL_X;
const MUSIC_LEFT: i32 = MUSIC_PANEL_X + 18;
pub const HEIGHT: i32 = 40;
pub const WING: i32 = 18;
pub const HISTORY_X: i32 = HEADER_X + WING + 8;
pub const UTILITY_WIDTH: i32 = 40;
pub const TRAY_X: i32 = HISTORY_X + UTILITY_WIDTH;
pub const MUSIC_X: i32 = WIDTH - HEADER_X - WING - UTILITY_WIDTH - 8;
pub const AUDIO_X: i32 = MUSIC_X - UTILITY_WIDTH;
const CLOCK_WIDTH: i32 = 96;
const CLOCK_X: i32 = (WIDTH - CLOCK_WIDTH) / 2;
/// The recording indicator fills the gap between the tray button and the clock.
const RECORDING_X: i32 = TRAY_X + UTILITY_WIDTH;
const BUTTON_WIDTH: i32 = 48;
const PLAYER_X: i32 = MUSIC_PANEL_X + 438;
const PLAYER_WIDTH: i32 = MUSIC_PANEL_WIDTH - 438;
const TRANSPORT_X: i32 = PLAYER_X + (PLAYER_WIDTH - 3 * BUTTON_WIDTH) / 2;
const SEEK_Y: i32 = 360;
const TRANSPORT_Y: i32 = 385;
const STATUS_Y: i32 = PANEL_Y + 320;
const REPEAT_X: i32 = TRANSPORT_X + 3 * BUTTON_WIDTH + 4;
const TAB_Y: i32 = PANEL_Y + 17;
const TAB_START: i32 = MUSIC_LEFT - 4;
const TAB_WIDTH: i32 = 28;
const MUSIC_TAB_WIDTH: i32 = 84;
const MUSIC_TAB_HEIGHT: i32 = 32;
/// Song recognition sits at the end of the search field.
const IDENTIFY_X: i32 = PLAYER_X - 38;
const SAVE_WIDTH: i32 = 55;
const SAVE_X: i32 = PLAYER_X - SAVE_WIDTH - 12;
const LIST_Y: i32 = PANEL_Y + 60;
const MUSIC_BOTTOM: i32 = TRANSPORT_END + 24;
const TAB_END: i32 = MUSIC_BOTTOM - 3;
const SEARCH_END: i32 = TAB_END - 38;
const COVER_Y: i32 = PANEL_Y + 18;
const PLAYER_TITLE_Y: i32 = COVER_Y + COVER + 13;
const PLAYER_ARTIST_Y: i32 = PLAYER_TITLE_Y + 25;
const LYRICS_SHIFT: i32 = 98;
const LYRICS_LEFT: i32 = MUSIC_LEFT + 12;
const LYRICS_WIDTH: i32 = WIDTH - 2 * LYRICS_LEFT;
const FOLLOW_WIDTH: i32 = 76;
const FOLLOW_X: i32 = WIDTH - MUSIC_LEFT - FOLLOW_WIDTH;
const LYRICS_TOP: i32 = TAB_Y + MUSIC_TAB_HEIGHT + 4;
const LYRICS_BOTTOM: i32 = 473;
const LYRICS_FOOTER_Y: i32 = 480;
const INSTRUMENTAL_BREAK: f64 = 5.0;
const LRC_LINE_DURATION: f64 = 4.0;
const LYRICS_BREAK_HEIGHT: i32 = 54;
const RESULTS_Y: i32 = LIST_Y + 41;
/// Music lists share one row pitch, and each row's highlight insets its cover evenly.
const LIST_ROW: i32 = 52;
const ROW_INSET: i32 = 4;
const ROW_COVER: i32 = LIST_ROW - 4 - 2 * ROW_INSET;
const ROW_TEXT_X: i32 = MUSIC_LEFT + ROW_COVER + 10;
/// The top of a row's title when it has a detail line below, or when it stands alone.
const ROW_TITLE_Y: i32 = 7;
const ROW_DETAIL_Y: i32 = 26;
const ROW_SINGLE_Y: i32 = 15;
/// How far music lists fade into their edges, which is also the scroll that fully brings in a fade.
const MUSIC_FADE: f64 = 16.0;
const TRANSPORT_END: i32 = PANEL_Y + TRANSPORT_Y + 30;
pub const CORNER_SIZE: i32 = 20;
pub const PANEL_WIDTH: i32 = HEADER_WIDTH - 2 * WING;
const PANEL_X: i32 = (WIDTH - PANEL_WIDTH) / 2;
const PANEL_Y: i32 = HEIGHT;
const COVER: i32 = 238;

const ROW_HEIGHT: i32 = 40;
const VISIBLE_ROWS: usize = 6;
const TRAY_TOP: i32 = PANEL_Y + 34;
/// How far a wheel notch or arrow key scrolls lyrics, about one line.
const LYRICS_STEP: f64 = 60.0;
pub const POPUP_WIDTH: i32 = 340;
pub const POPUP_HEIGHT: i32 = 136;
const POPUP_GAP: i32 = 8;
const POPUP_LIMIT: usize = 3;
pub const POPUP_RADIUS: f64 = 14.0;
pub const REVEAL_HEIGHT: i32 = 2;
pub const SHADOW_DEPTH: i32 = 8;
const SIGN_IN_X: i32 = PANEL_X + 16;
const SIGN_IN_Y: i32 = PANEL_Y + 12;
const SIGN_IN_WIDTH: i32 = PANEL_WIDTH - 32;
const SIGN_IN_BUTTON_HEIGHT: i32 = 38;
const PLAYER_SIGN_OUT_X: i32 = PLAYER_X + 13;
const PLAYER_REMOVE_X: i32 = PLAYER_X + PLAYER_WIDTH - TAB_WIDTH - 15;
const SIGN_OUT_WIDTH: i32 = 38;
const RECONNECT_WIDTH: i32 = SIGN_IN_WIDTH - SIGN_OUT_WIDTH - 8;
const VOLUME_FEEDBACK_HEIGHT: i32 = 32;
const POPUP_CLOSE_X: i32 = POPUP_WIDTH - 32;
const POPUP_CLOSE_Y: i32 = 12;
const POPUP_CLOSE_SIZE: i32 = 24;
/// The sound tab fills the music list's column.
const AUDIO_BUTTON_X: i32 = MUSIC_LEFT - 2;
const AUDIO_BUTTON_SIZE: i32 = 28;
const AUDIO_NAME_X: i32 = AUDIO_BUTTON_X + 33;
const AUDIO_RIGHT: i32 = PLAYER_X - 8;
const SLIDER_X: i32 = MUSIC_LEFT + 123;
const SLIDER_END: i32 = AUDIO_RIGHT - 36;
/// Section headings are this tall, and the devices and music sections start at these heights.
const SOUND_HEADING: i32 = 22;
const SOUND_DEVICES_Y: i32 = LIST_Y;
const SOUND_MUSIC_Y: i32 = LIST_Y + 100;
const SOUND_ROW: i32 = 35;
/// A heading's labeled switch, which the whole label toggles.
const SOUND_TOGGLE_X: i32 = AUDIO_RIGHT - 150;

#[derive(Clone, Default)]
pub struct Notice {
  pub id: u32,
  pub summary: String,
  pub body: String,
  pub source: Option<String>,
  pub actions: Vec<(String, String)>,
  pub live: bool,
  pub popup: bool,
  pub seen: bool,
  pub image: Option<ImageSurface>,
  pub transient: bool,
  pub resident: bool,
  /// Mirrors an upstream inbox item, which only leaves Lintel once it leaves the inbox.
  pub mirrored: bool,
  pub countdown: Option<Countdown>,
  pub section: NoticeSection,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum NoticeSection {
  Github,
  Email,
  #[default]
  Other,
}

const NOTICE_SECTIONS: [(NoticeSection, &str); 3] = [
  (NoticeSection::Github, "GitHub"),
  (NoticeSection::Email, "Email"),
  (NoticeSection::Other, "Other"),
];
const HISTORY_TAB_X: i32 = PANEL_X + 12;
const HISTORY_TAB_Y: i32 = PANEL_Y + 6;
const HISTORY_TAB_HEIGHT: i32 = 30;
const HISTORY_TOP: i32 = PANEL_Y + 42;
const HISTORY_TRACK_WIDTH: i32 = PANEL_WIDTH - 24;
const CLEAR_GAP: i32 = 8;
const CLEAR_HEIGHT: i32 = 28;
const CLEAR_PADDING: i32 = 10;

#[derive(Clone)]
pub struct Countdown {
  duration: Duration,
  remaining: Duration,
  started: Option<Instant>,
}

impl Countdown {
  pub fn new(duration: Duration) -> Self {
    Self {
      duration,
      remaining: duration,
      started: Some(Instant::now()),
    }
  }

  fn remaining(&self) -> Duration {
    self
      .remaining
      .saturating_sub(self.started.map_or(Duration::ZERO, |start| start.elapsed()))
  }

  pub fn pause(&mut self) {
    self.remaining = self.remaining();
    self.started = None;
  }

  pub fn resume(&mut self) {
    if self.started.is_none() {
      self.started = Some(Instant::now());
    }
  }

  pub fn expiry_delay(&self) -> Option<Duration> {
    self.started.map(|_| self.remaining())
  }
}

impl Notice {
  pub fn new(summary: &str, body: impl Into<String>) -> Self {
    Self {
      summary: summary.into(),
      body: body.into(),
      ..Self::default()
    }
  }

  fn activate(&self) -> Option<Action> {
    (self.live && self.actions.iter().any(|(key, _)| key == "default"))
      .then(|| Action::Invoke(self.id, "default".into()))
  }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Address {
  pub name: String,
  pub path: String,
}

pub struct TrayItem {
  pub address: Address,
  pub title: String,
  pub image: Option<ImageSurface>,
  pub menu_only: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Panel {
  #[default]
  None,
  Music,
  History,
  Tray,
  Time,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum CalendarView {
  #[default]
  Month,
  Week,
}

const CALENDAR_VIEWS: [(CalendarView, &str, i32); 2] = [
  (CalendarView::Month, "Month", 56),
  (CalendarView::Week, "Week", 49),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Layer {
  Bar,
  Popup,
  Picker,
  Corner(u32, u8),
  Backdrop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MusicTab {
  #[default]
  Playlists,
  Queue,
  Lyrics,
  Search,
  Sound,
}

const MUSIC_TABS: [(MusicTab, &str); 5] = [
  (MusicTab::Playlists, "Library"),
  (MusicTab::Queue, "Queue"),
  (MusicTab::Lyrics, "Lyrics"),
  (MusicTab::Search, "Search"),
  (MusicTab::Sound, "Sound"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct LyricMarker {
  row: usize,
  word_end: u32,
  word_progress: u8,
  break_progress: u8,
  scroll_progress: u16,
  singing: bool,
}

impl LyricMarker {
  /// The lyrics region showing the change from `previous`, which only the current row shows
  /// until the lyrics move.
  pub fn region(current: Option<Self>, previous: Option<Self>) -> BarRegion {
    match (current, previous) {
      (Some(current), Some(previous))
        if current.row == previous.row && current.scroll_progress == previous.scroll_progress =>
      {
        BarRegion::LyricRow(current.row)
      }
      _ => BarRegion::Lyrics,
    }
  }
}

#[derive(Clone, Copy)]
enum LyricRow {
  Break { start: f64, end: f64 },
  Line(usize),
}

impl LyricRow {
  fn start(self, lines: &[LyricLine]) -> Option<f64> {
    match self {
      Self::Break { start, .. } => Some(start),
      Self::Line(index) => lines.get(index).and_then(|line| line.start),
    }
  }
}

fn lyric_sung_end(line: &LyricLine) -> Option<f64> {
  line
    .end
    .or_else(|| line.words.last().map(|word| word.end.unwrap_or(word.start)))
}

fn instrumental_break_before(lines: &[LyricLine], index: usize) -> Option<(f64, f64)> {
  let start = lines.get(index)?.start?;
  if index == 0 {
    return (start >= INSTRUMENTAL_BREAK).then_some((0.0, start));
  }
  if lines[index - 1].text.trim().is_empty() {
    let mut first_blank = index - 1;
    while first_blank > 0 && lines[first_blank - 1].text.trim().is_empty() {
      first_blank -= 1;
    }
    let break_start = if first_blank == 0 {
      0.0
    } else {
      lines[first_blank].start?
    };
    return (start - break_start >= INSTRUMENTAL_BREAK).then_some((break_start, start));
  }
  let previous = &lines[index - 1];
  if let Some(end) = lyric_sung_end(previous) {
    return (start - end >= INSTRUMENTAL_BREAK).then_some((end, start));
  }
  let previous_start = previous.start?;
  let break_start = previous_start + LRC_LINE_DURATION;
  (start - break_start >= INSTRUMENTAL_BREAK).then_some((break_start, start))
}

fn lyric_rows(lines: &[LyricLine]) -> Vec<LyricRow> {
  let synced = lines.first().and_then(|line| line.start).is_some();
  let mut rows = Vec::with_capacity(lines.len());
  for (index, line) in lines.iter().enumerate() {
    if line.text.trim().is_empty() {
      continue;
    }
    if synced && let Some((start, end)) = instrumental_break_before(lines, index) {
      rows.push(LyricRow::Break { start, end });
    }
    rows.push(LyricRow::Line(index));
  }
  rows
}

struct PlaylistTarget {
  tab: MusicTab,
  song: Song,
  results_scroll: Scroll,
  search_row: Option<usize>,
}

pub struct Removal {
  pub playlist: String,
  pub song: String,
  title: String,
}

pub enum SignInStage {
  Browser,
  Library,
}

enum MusicConfirmation {
  Remove(Removal),
  RemoveTrack(Removal),
  SignOut,
}

struct QueueDrag {
  expected: Arc<Vec<String>>,
  playing: usize,
  from: usize,
  to: usize,
  submitted: bool,
}

impl QueueDrag {
  fn source_index(&self, row: usize) -> usize {
    if row == self.to {
      self.from
    } else if (self.from..self.to).contains(&row) {
      row + 1
    } else if (self.to + 1..=self.from).contains(&row) {
      row - 1
    } else {
      row
    }
  }
}

pub enum Action {
  Media {
    command: &'static str,
    rewind: bool,
  },
  OpenMusic,
  Catalog,
  CopySong(String),
  RemoveTrack(String, String),
  SmallCovers,
  Seek(f64),
  Play(Playlist),
  RemoveSong(Removal),
  Reorder {
    expected: Arc<Vec<String>>,
    from: usize,
    to: usize,
  },
  MusicTab(MusicTab),
  Search(String),
  PasteSearch,
  Playback(Playback),
  AddSong(Playlist, Song),
  DismissBar,
  BarFocusLost,
  SignIn,
  SignOut,
  HideBar(u64),
  Volume(Slider, Option<u8>),
  ToggleMic,
  ToggleMonitor,
  ToggleDoNotDisturb,
  ClearNotifications(NoticeSection),
  Close(u32),
  PopupHover,
  Invoke(u32, String),
  Tray(Address, &'static str),
  Picker(crate::picker::Command),
  /// Fetches the calendar grid starting at this day number.
  Calendar(i32),
  StopRecording,
  Identify,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Slider {
  Device(Device),
  Stream(StreamId),
  Music(StreamId),
  MusicLevel(MusicChannel, u64),
}

impl Slider {
  fn start(self) -> i32 {
    match self {
      Self::Device(_) | Self::Music(_) | Self::MusicLevel(..) => AUDIO_NAME_X,
      Self::Stream(_) => SLIDER_X,
    }
  }

  pub fn position(self, x: i32) -> u8 {
    ((x - self.start()) * 100 / (SLIDER_END - self.start())).clamp(0, 100) as u8
  }

  fn pick(self, x: i32, mute: bool) -> Option<Action> {
    if mute {
      Some(Action::Volume(self, None))
    } else {
      (x >= self.start()).then(|| Action::Volume(self, Some(self.position(x))))
    }
  }
}

#[derive(Clone, Copy)]
pub enum AudioChange {
  Slider(Slider, Option<u8>),
  OutputStep(i32),
  UnmuteSend(u64),
}

impl AudioChange {
  pub fn target(self) -> Slider {
    match self {
      Self::Slider(target, _) => target,
      Self::UnmuteSend(node) => Slider::MusicLevel(MusicChannel::Send, node),
      Self::OutputStep(_) => Slider::Device(Device::Output),
    }
  }
}

#[derive(Default)]
struct Hover {
  from: f64,
  active: bool,
  started: Option<Instant>,
}

const HOVER_DURATION: Duration = Duration::from_millis(100);
const BUTTONS: [(Panel, i32, i32); 5] = [
  (Panel::History, HISTORY_X, UTILITY_WIDTH),
  (Panel::Tray, TRAY_X, UTILITY_WIDTH),
  (Panel::Time, CLOCK_X, CLOCK_WIDTH),
  (Panel::Music, AUDIO_X, UTILITY_WIDTH),
  (Panel::Music, MUSIC_X, UTILITY_WIDTH),
];

impl Hover {
  fn update(&mut self, active: bool) -> bool {
    if active == self.active {
      return false;
    }
    self.from = self.opacity();
    self.active = active;
    self.started = Some(Instant::now());
    true
  }

  fn animating(&self) -> bool {
    self
      .started
      .is_some_and(|start| start.elapsed() < HOVER_DURATION)
  }

  fn opacity(&self) -> f64 {
    let target = f64::from(u8::from(self.active));
    let progress = self.started.map_or(1.0, |started| {
      (started.elapsed().as_secs_f64() / HOVER_DURATION.as_secs_f64()).min(1.0)
    });
    self.from + (target - self.from) * progress
  }
}

#[derive(Default)]
pub struct Model {
  pub track: Track,
  pub notices: VecDeque<Notice>,
  pub do_not_disturb: bool,
  pub trays: Vec<TrayItem>,
  pub panel: Panel,
  pub playlists: Vec<Playlist>,
  pub playlist_busy: bool,
  pub library_refreshing: bool,
  pub library_revision: u64,
  pub library_loaded: Option<Instant>,
  pub small_covers: HashMap<String, Option<ImageSurface>>,
  pub selected_playlist: Option<Playlist>,
  pub loading_playlist: Option<String>,
  pub starting_song: Option<(Song, f64)>,
  pub playlist_bookmarks: HashMap<String, Bookmark>,
  pub music_clock: bool,
  pub music_tab: MusicTab,
  pub search_query: String,
  pub search_cursor: usize,
  pub search_cursor_visible: bool,
  pub browser: catalog::Browser,
  catalog_scroll: Scroll,
  pub list_started: Option<Instant>,
  pub search_status: Option<String>,
  pub search_pending: Option<Instant>,
  pub search_revision: u64,
  search_row: Option<usize>,
  playlist_target: Option<PlaylistTarget>,
  pub adding_song: bool,
  pub add_feedback: Option<String>,
  pub lyrics_id: String,
  pub lyrics_metadata: bool,
  lyrics: Lyrics,
  lyrics_scrolled: bool,
  /// Each painted lyric row's visible top and bottom, start time and row index.
  lyric_hits: RefCell<Vec<(i32, i32, f64, usize)>>,
  pub lyrics_status: Option<String>,
  seek_preview: Option<(String, f64)>,
  pub pending_seek: Option<(String, f64)>,
  queue_drag: Option<QueueDrag>,
  confirmation: Option<MusicConfirmation>,
  pub signed_in: bool,
  pub library_checked: bool,
  pub reconnect: bool,
  pub signing_in: Option<SignInStage>,
  pub(crate) bar_visible: bool,
  /// Keeps the bar open without hover until it is dismissed.
  pub(crate) bar_grabbed: bool,
  pub(crate) pointer_generation: u64,
  pub opacity: f64,
  hover: [Hover; 5],
  sign_in_hover: Hover,
  audio_hover: [Hover; 4],
  pub playlist_epoch: u64,
  pub playlist_syncing: bool,
  pub playlist_error: Option<String>,
  pub output: Option<Volume>,
  pub input: Option<Volume>,
  pub streams: Vec<Stream>,
  icons: HashMap<String, Option<ImageSurface>>,
  pub slider_preview: Option<(Slider, u8)>,
  /// The mixer event subscriber, kept while the sound tab is open.
  pub audio_events: Option<AudioHelper>,
  pub music_mix: bool,
  pub music_levels: [Option<(u64, Volume)>; 2],
  pub audio_requests: VecDeque<AudioChange>,
  pub volume_feedback: Option<(Instant, Volume)>,
  popup_pointer: Option<(f64, f64)>,
  popup_close_hover: Option<u32>,
  bar_pointer: Option<(f64, f64)>,
  pub(crate) bar_scale: Cell<i32>,
  title_scroll: Cell<Option<Instant>>,
  row_scroll: Cell<Option<(usize, Instant)>>,
  title_animating: Cell<bool>,
  row_animating: Cell<bool>,
  pub audio_setting: bool,
  pub audio_revision: u64,
  pub mic_route: bool,
  pub mic_pending: bool,
  pub monitoring: bool,
  pub mic_error: Option<String>,
  pub mic_revision: u64,
  pub audio_error: Option<String>,
  pub large_cover: Option<(String, Option<ImageSurface>)>,
  pub cover_accent: Option<u32>,
  pub picker: crate::picker::Picker,
  /// The open list's scroll position in pixels. While lyrics follow playback, it is instead the
  /// distance they still ease by toward the followed line.
  scroll: Scroll,
  /// The visible top and bottom and the scroll offset of the list being painted in scrolled
  /// coordinates, so hover follows the drawn rows and stays inside the list.
  list_hover: Cell<Option<(i32, i32, f64)>>,
  /// Row heights measured at the cached scale, invalidated when lyrics are replaced.
  lyric_heights: RefCell<(u64, Vec<i32>)>,
  history_tab: NoticeSection,
  calendar_view: CalendarView,
  /// The browsed month or week relative to the current one, so the panel follows date changes.
  calendar_offset: i32,
  /// The day shown in the agenda, or today when unset.
  selected_day: Option<i32>,
  /// The week timeline's scroll position in pixels.
  week_scroll: Scroll,
  pub(crate) calendar: crate::calendar::Update,
  pub recording: Recording,
  pub identifying: bool,
}

impl Model {
  pub fn set_lyrics(&mut self, lyrics: Lyrics) {
    self.lyrics = lyrics;
    *self.lyric_heights.get_mut() = Default::default();
    self.lyric_hits.get_mut().clear();
  }

  pub fn set_library(&mut self, pinned: &[Playlist], playlists: Vec<Playlist>) {
    self.signed_in = true;
    self.library_checked = true;
    self.reconnect = false;
    let visible = |list: &Playlist| list.id.trim_start_matches("VL") != "SE";
    self.playlists = pinned
      .iter()
      .filter(|list| visible(list))
      .cloned()
      .collect();
    for playlist in playlists.into_iter().filter(visible) {
      if let Some(pin) = self.playlists.iter_mut().find(|pin| pin.id == playlist.id) {
        pin.art = playlist.art;
      } else {
        self.playlists.push(playlist);
      }
    }
  }

  pub fn hover_bar(&mut self, pointer: Option<(f64, f64)>) -> bool {
    let mut changed = matches!(
      self.panel,
      Panel::Music | Panel::History | Panel::Tray | Panel::Time
    ) && self.bar_pointer != pointer;

    self.bar_pointer = pointer;
    if pointer.is_none() {
      self.row_scroll.set(None);
    }
    for ((_, left, width), hover) in BUTTONS.into_iter().zip(&mut self.hover) {
      let active = pointer.is_some_and(|(x, y)| {
        y >= 0.0 && y < f64::from(HEIGHT) && (f64::from(left)..f64::from(left + width)).contains(&x)
      });
      changed |= hover.update(active);
    }
    let sign_in = self.panel == Panel::Music
      && !self.signed_in
      && !self.library_refreshing
      && !self.playlist_busy
      && pointer.is_some_and(|(x, y)| self.sign_in_hit(x as i32, y as i32));
    changed |= self.sign_in_hover.update(sign_in);
    let audio_rows = if self.sound_open() {
      2 + self.music_audio_rows()
    } else {
      0
    };
    for (index, hover) in self.audio_hover.iter_mut().enumerate() {
      changed |= hover.update(index < audio_rows && audio_button_hit(pointer, index));
    }
    changed
  }

  pub fn header_hover_animating(&self) -> bool {
    self.hover.iter().any(Hover::animating)
  }

  pub fn panel_hover_animating(&self) -> bool {
    self.sign_in_hover.animating() || self.audio_hover.iter().any(Hover::animating)
  }

  pub fn timeline_animating(&self) -> bool {
    self.signed_in && self.confirmation.is_none() && self.track.progressing_since.is_some()
  }

  pub fn set_streams(&mut self, streams: Vec<Stream>) -> bool {
    if self.streams == streams {
      return false;
    }
    self.icons.retain(|name, _| {
      streams
        .iter()
        .any(|stream| !stream.music && stream.icon == *name)
    });
    for stream in streams.iter().filter(|stream| !stream.music) {
      self
        .icons
        .entry(stream.icon.clone())
        .or_insert_with(|| app_icon(&stream.icon));
    }
    self.streams = streams;
    true
  }

  fn playback_position(&self) -> f64 {
    self
      .seek_preview
      .as_ref()
      .or(self.pending_seek.as_ref())
      .filter(|(id, _)| *id == self.track.id)
      .map_or_else(|| self.track.elapsed(), |(_, pos)| *pos)
  }

  pub fn lyrics_view(&self) -> bool {
    self.wide_music() && self.music_tab == MusicTab::Lyrics
  }

  pub fn list_progress(&self) -> f64 {
    self
      .list_started
      .map_or(1., |start| (start.elapsed().as_secs_f64() / 0.14).min(1.))
  }

  pub fn music_marquee(&self, region: BarRegion) -> bool {
    self.wide_music()
      && match region {
        BarRegion::MusicTitle => self.title_animating.get(),
        BarRegion::MusicRow => !self.lyrics_view() && self.row_animating.get(),
        _ => false,
      }
  }

  fn player_shift(&self) -> i32 {
    if self.lyrics_view() { LYRICS_SHIFT } else { 0 }
  }

  pub fn lyric_marker(&self) -> Option<LyricMarker> {
    if !self.lyrics_view()
      || self.lyrics_id != self.track.id
      || self.lyrics.lines.first()?.start.is_none()
    {
      return None;
    }
    let elapsed = self.playback_position();
    let lines = &self.lyrics.lines;
    let rows = lyric_rows(lines);
    let scroll_for = |start: Option<f64>| {
      if !self.lyrics_scrolled && self.track.progressing_since.is_some() {
        start.map_or(1024, |start| {
          (((elapsed - start) / 0.28) * 1024.0).clamp(0.0, 1024.0) as u16
        })
      } else {
        1024
      }
    };
    if let Some((row, start, end)) = rows.iter().enumerate().find_map(|(row, item)| match *item {
      LyricRow::Break { start, end } if elapsed >= start && elapsed < end => {
        Some((row, start, end))
      }
      _ => None,
    }) {
      let span = (end - start).max(f64::EPSILON);
      let break_progress = (((elapsed - start) / span).clamp(0.0, 1.0) * 48.0).round() as u8;
      return Some(LyricMarker {
        row,
        word_end: 0,
        word_progress: 0,
        break_progress,
        scroll_progress: scroll_for(Some(start)),
        singing: true,
      });
    }
    let started = lines.partition_point(|line| line.start.is_some_and(|start| start <= elapsed));
    let raw_index = started.saturating_sub(1);
    let index = (0..=raw_index)
      .rev()
      .find(|&i| !lines[i].text.trim().is_empty())
      .or_else(|| lines.iter().position(|line| !line.text.trim().is_empty()))?;
    let line = &lines[index];
    let row = rows
      .iter()
      .position(|item| matches!(*item, LyricRow::Line(line_index) if line_index == index))?;
    let word = line
      .words
      .iter()
      .take_while(|word| word.start <= elapsed)
      .last();
    let progress = word.map_or(0, |word| {
      let span = word.end.unwrap_or(word.start) - word.start;
      if span <= 0.0 {
        16
      } else {
        ((elapsed - word.start) / span * 16.0).clamp(0.0, 16.0) as u8
      }
    });
    Some(LyricMarker {
      row,
      word_end: word.map_or(0, |word| word.end_byte),
      word_progress: progress,
      break_progress: 0,
      scroll_progress: scroll_for(line.start),
      singing: started > 0 && line.end.is_none_or(|end| elapsed <= end),
    })
  }

  pub fn animated_lyric_marker(&self) -> Option<LyricMarker> {
    let marker = self.lyric_marker()?;
    let rows = lyric_rows(&self.lyrics.lines);
    let start = rows.get(marker.row)?.start(&self.lyrics.lines)?;
    (!self.lyrics_scrolled
      || self
        .lyric_hits
        .borrow()
        .iter()
        .any(|&(_, _, time, _)| time == start))
    .then_some(marker)
  }

  pub fn lyric_scroll_animating(&self) -> bool {
    self.lyric_marker().is_some_and(|marker| {
      marker.row > 0 && marker.scroll_progress < 1024 && !self.lyrics_scrolled
    })
  }

  fn music_stream(&self) -> Option<&Stream> {
    self.streams.iter().find(|stream| stream.music)
  }

  fn music_audio_rows(&self) -> usize {
    if self.music_mix {
      2
    } else {
      usize::from(self.music_stream().is_some())
    }
  }

  /// The applications heading, which follows the music section when there is one.
  fn apps_heading_y(&self) -> i32 {
    match self.music_audio_rows() as i32 {
      0 => SOUND_MUSIC_Y,
      rows => SOUND_MUSIC_Y + SOUND_HEADING + rows * SOUND_ROW + 8,
    }
  }

  pub fn sound_open(&self) -> bool {
    self.panel == Panel::Music && self.music_tab == MusicTab::Sound
  }

  fn music_slider(&self, channel: MusicChannel) -> Option<(Slider, Volume)> {
    if self.music_mix {
      let (id, volume) = self.music_levels[channel as usize]?;
      Some((Slider::MusicLevel(channel, id), volume))
    } else if channel == MusicChannel::Listen {
      let stream = self.music_stream()?;
      Some((Slider::Music(stream.id), stream.volume))
    } else {
      None
    }
  }

  fn app_streams(&self) -> impl Iterator<Item = &Stream> {
    self.streams.iter().filter(|stream| !stream.music)
  }

  fn volume(&self, target: Slider, volume: Option<Volume>) -> Option<Volume> {
    if let Some((slider, percent)) = self.slider_preview
      && slider == target
    {
      return Some(Volume {
        percent,
        muted: volume.is_some_and(|volume| volume.muted),
      });
    }
    volume
  }

  pub fn select(&mut self, panel: Panel) {
    if self.panel == Panel::History && panel != Panel::History {
      self.mark_visible_notices_seen();
    }
    if self.panel != Panel::History
      && panel == Panel::History
      && !self.has_unseen(self.history_tab)
      && let Some((section, _)) = NOTICE_SECTIONS
        .into_iter()
        .find(|&(section, _)| self.has_unseen(section))
        .or_else(|| {
          NOTICE_SECTIONS
            .into_iter()
            .find(|&(section, _)| self.section_notices(section).next().is_some())
        })
    {
      self.history_tab = section;
    }
    if panel != Panel::Music {
      self.audio_events = None;
    }
    self.close_options();
    self.close_playlist_picker();
    self.panel = panel;
    self.title_scroll.set(None);
    self.row_scroll.set(None);
    self.search_row = None;
    self.lyrics_scrolled = false;
    self.audio_hover = Default::default();
    self.scroll = Scroll::default();
    self.calendar_offset = 0;
    self.selected_day = None;
    self.week_scroll = Scroll::at(default_week_scroll());
    self.confirmation = None;
    self.cancel_pointer_drag();
  }

  pub fn dismiss_bar(&mut self) {
    self.select(Panel::None);
    self.bar_visible = false;
    self.bar_grabbed = false;
  }

  pub fn dismiss_confirmation(&mut self) -> bool {
    if self.confirmation.take().is_some() {
      return true;
    }
    self.close_playlist_picker().is_some() || self.close_options()
  }

  fn close_playlist_picker(&mut self) -> Option<Song> {
    let target = self.playlist_target.take()?;
    self.music_tab = target.tab;
    self.scroll = target.results_scroll;
    self.search_row = target.search_row;
    Some(target.song)
  }

  fn hovering(&self, (x, y, w, h): (i32, i32, i32, i32)) -> bool {
    let pointer = match self.list_hover.get() {
      Some((top, bottom, offset)) => self.bar_pointer.and_then(|(px, py)| {
        (f64::from(top)..f64::from(bottom))
          .contains(&py)
          .then_some((px, py + offset))
      }),
      None => self.bar_pointer,
    };
    inside(pointer, x, y, w, h)
  }

  pub fn bar_hovered(&self) -> bool {
    self.bar_pointer.is_some()
  }

  fn count(&self) -> usize {
    match self.panel {
      Panel::History => self.history_rows().count(),
      Panel::Tray => self.trays.len(),
      Panel::Music => match self.music_tab {
        MusicTab::Playlists => self.playlists.len(),
        MusicTab::Queue => self.track.queue.len(),
        MusicTab::Lyrics => lyric_rows(&self.lyrics.lines).len(),
        MusicTab::Search if self.options_open() => 0,
        MusicTab::Search if self.playlist_target.is_some() => self.playlist_targets().count(),
        MusicTab::Search => self.browser.rows.len(),
        MusicTab::Sound => self.app_streams().count(),
      },
      Panel::Time => self.day_events(self.calendar_day()).count(),
      Panel::None => 0,
    }
  }

  fn calendar_day(&self) -> i32 {
    self.selected_day.unwrap_or_else(crate::calendar::today)
  }

  fn day_events(&self, day: i32) -> impl Iterator<Item = &crate::calendar::Entry> {
    self
      .calendar
      .entries
      .iter()
      .filter(move |entry| entry.covers(day))
  }

  /// Returns today, the first of the browsed month and the first day of its six-week grid.
  fn calendar_month(&self) -> Option<(i32, DateTime, i32)> {
    let now = DateTime::now_local().ok()?;
    let month = now.year() * 12 + now.month() - 1 + self.calendar_offset;
    let (year, month) = (month.div_euclid(12), month.rem_euclid(12) + 1);
    let first = DateTime::from_local(year, month, 1, 12, 0, 0.0).ok()?;
    // Weeks start on Sunday, while glib numbers Monday through Sunday from 1.
    let start = crate::calendar::local_day(&first)? - first.day_of_week() % 7;
    Some((crate::calendar::local_day(&now)?, first, start))
  }

  /// Returns the first day of the browsed week.
  fn calendar_week(&self) -> i32 {
    crate::calendar::week_start(crate::calendar::today()) + 7 * self.calendar_offset
  }

  fn week_view(&self) -> bool {
    self.panel == Panel::Time && self.calendar_view == CalendarView::Week
  }

  fn calendar_title(&self) -> Option<String> {
    let format = |date: &DateTime, format: &str| date.format(format).ok().map(String::from);
    if self.calendar_view == CalendarView::Month {
      return format(&self.calendar_month()?.1, "%B %Y");
    }
    let start = self.calendar_week();
    let (first, last) = (
      crate::calendar::date(start)?,
      crate::calendar::date(start + 6)?,
    );
    Some(if first.month() == last.month() {
      format(&first, "%B %Y")?
    } else if first.year() == last.year() {
      format!("{} - {}", format(&first, "%b")?, format(&last, "%b %Y")?)
    } else {
      format!("{} - {}", format(&first, "%b %Y")?, format(&last, "%b %Y")?)
    })
  }

  fn calendar_header(&self) -> CalendarHeader {
    let (left, right) = if self.week_view() {
      (WEEK_LEFT, WIDTH - WEEK_LEFT)
    } else {
      (PANEL_X + 12, PANEL_X + PANEL_WIDTH - 12)
    };
    let next = right - CALENDAR_NAV_SIZE;
    let previous = next - CALENDAR_NAV_SIZE;
    let tabs = previous - 6 - CALENDAR_VIEWS.iter().map(|view| view.2).sum::<i32>();
    CalendarHeader {
      left,
      today: tabs - 6 - TODAY_WIDTH,
      tabs,
      previous,
      next,
    }
  }

  /// Yields each view tab's view, name, x and width.
  fn calendar_tabs(&self) -> impl Iterator<Item = (CalendarView, &'static str, i32, i32)> + use<> {
    let mut x = self.calendar_header().tabs;
    CALENDAR_VIEWS.into_iter().map(move |(view, name, width)| {
      x += width;
      (view, name, x - width, width)
    })
  }

  /// Switches views while keeping the browsed or selected day in sight.
  fn show_calendar_view(&mut self, view: CalendarView) -> Option<Action> {
    if view == self.calendar_view {
      return None;
    }
    let today = crate::calendar::today();
    let day = if view == CalendarView::Week {
      let (_, first, _) = self.calendar_month()?;
      let in_month = |day: &i32| {
        crate::calendar::date(*day)
          .is_some_and(|date| (date.year(), date.month()) == (first.year(), first.month()))
      };
      match self.selected_day.filter(in_month) {
        Some(day) => day,
        None if self.calendar_offset == 0 => today,
        None => crate::calendar::local_day(&first)?,
      }
    } else {
      let start = self.calendar_week();
      let week = start..start + 7;
      // The middle day's month holds most of the week.
      [Some(today), self.selected_day]
        .into_iter()
        .flatten()
        .find(|day| week.contains(day))
        .unwrap_or(start + 3)
    };
    self.calendar_offset = if view == CalendarView::Week {
      (crate::calendar::week_start(day) - crate::calendar::week_start(today)) / 7
    } else {
      let (date, now) = (crate::calendar::date(day)?, DateTime::now_local().ok()?);
      date.year() * 12 + date.month() - now.year() * 12 - now.month()
    };
    self.calendar_view = view;
    self.scroll = Scroll::default();
    self.week_scroll = Scroll::at(default_week_scroll());
    self.sync_calendar(false)
  }

  /// Lays out the browsed week's all-day chips and returns them with the band's row count.
  fn week_chips(&self) -> (Vec<WeekItem>, i32) {
    let start = self.calendar_week();
    let mut lanes: Vec<i32> = Vec::new();
    let mut placed = Vec::new();
    for (index, entry) in self.calendar.entries.iter().enumerate() {
      if !entry.all_day() || entry.last < start || entry.first >= start + 7 {
        continue;
      }
      let (from, to) = (
        entry.first.max(start) - start,
        entry.last.min(start + 6) - start,
      );
      let lane = lanes.iter().position(|&end| end < from).unwrap_or_else(|| {
        lanes.push(0);
        lanes.len() - 1
      });
      lanes[lane] = to;
      placed.push((index, from, to, lane));
    }
    let overflow = lanes.len() > ALL_DAY_ROWS;
    let visible = if overflow {
      ALL_DAY_ROWS - 1
    } else {
      lanes.len()
    };
    let mut hidden = [0; 7];
    let mut items = Vec::new();
    for (index, from, to, lane) in placed {
      if lane >= visible {
        for count in &mut hidden[from as usize..=to as usize] {
          *count += 1;
        }
        continue;
      }
      items.push(WeekItem {
        x: WEEK_COLUMNS_X + from * WEEK_COLUMN + 1,
        y: ALL_DAY_Y + lane as i32 * ALL_DAY_ROW,
        width: (to - from + 1) * WEEK_COLUMN - 2,
        height: ALL_DAY_ROW - 3,
        entry: Some(index),
        day: start + from,
        hidden: 0,
      });
    }
    for (column, count) in (0..).zip(hidden) {
      if count > 0 {
        items.push(WeekItem {
          x: WEEK_COLUMNS_X + column * WEEK_COLUMN + 1,
          y: ALL_DAY_Y + visible as i32 * ALL_DAY_ROW,
          width: WEEK_COLUMN - 2,
          height: ALL_DAY_ROW - 3,
          entry: None,
          day: start + column,
          hidden: count,
        });
      }
    }
    (items, lanes.len().min(ALL_DAY_ROWS) as i32)
  }

  fn week_grid_top(&self) -> i32 {
    let rows = self.week_chips().1;
    ALL_DAY_Y + if rows > 0 { rows * ALL_DAY_ROW } else { 0 }
  }

  /// Lays out the browsed week's timed events, with `y` measured from midnight.
  fn week_blocks(&self) -> Vec<WeekItem> {
    let start = self.calendar_week();
    let mut items = Vec::new();
    for column in 0..7 {
      let day = start + column;
      let mut events: Vec<_> = (self.calendar.entries.iter().enumerate())
        .filter(|(_, entry)| !entry.all_day() && entry.covers(day))
        .map(|(index, entry)| {
          let (from, to) = entry.minutes(day);
          (from, to.max(from + MIN_EVENT_MINUTES), index)
        })
        .collect();
      events.sort_by_key(|&(from, to, index)| (from, -to, index));
      let mut cluster = Vec::new();
      let mut lanes: Vec<i32> = Vec::new();
      for (from, to, index) in events {
        if lanes.iter().all(|&end| end <= from) {
          place_week_cluster(&mut items, &mut cluster, lanes.len(), column, day);
          lanes.clear();
        }
        let lane = lanes
          .iter()
          .position(|&end| end <= from)
          .unwrap_or_else(|| {
            lanes.push(0);
            lanes.len() - 1
          });
        lanes[lane] = to;
        cluster.push((from, to, index, lane));
      }
      place_week_cluster(&mut items, &mut cluster, lanes.len(), column, day);
    }
    items
  }

  /// Returns the hovered week event and the day it is shown on.
  fn week_hover(&self) -> Option<(&crate::calendar::Entry, i32)> {
    let (x, y) = self.bar_pointer?;
    let hit = |item: &WeekItem, top: f64| {
      item
        .entry
        .filter(|_| inside(Some((x, y - top)), item.x, item.y, item.width, item.height))
    };
    let top = self.week_grid_top();
    let found = if (top..top + WEEK_VIEW_HEIGHT).contains(&(y as i32)) {
      let top = f64::from(top) - self.week_offset();
      self
        .week_blocks()
        .into_iter()
        .find_map(|item| Some((hit(&item, top)?, item.day)))
    } else {
      (self.week_chips().0.into_iter()).find_map(|item| Some((hit(&item, 0.0)?, item.day)))
    };
    found.map(|(index, day)| (&self.calendar.entries[index], day))
  }

  /// Requests the browsed grid's events when `always` is set or they were not fetched yet.
  fn sync_calendar(&self, always: bool) -> Option<Action> {
    let start = if self.calendar_view == CalendarView::Week {
      // Fetch the same window as a month grid, centered on the week.
      self.calendar_week() - (crate::calendar::GRID_DAYS - 7) / 2
    } else {
      self.calendar_month()?.2
    };
    let (from, to) = self.calendar.range;
    (always || start < from || start + crate::calendar::GRID_DAYS > to)
      .then_some(Action::Calendar(start))
  }

  /// Scrolls the list under the pointer, returning whether it moved.
  pub fn scroll(&mut self, delta: Delta, x: i32, y: i32) -> bool {
    if self.week_view() {
      return self
        .week_scroll
        .scroll(delta, WEEK_WHEEL, f64::from(WEEK_MAX_SCROLL));
    }
    if self.lyrics_view() && !(LYRICS_TOP..LYRICS_BOTTOM).contains(&y) {
      return false;
    }
    if self.panel == Panel::Music
      && !(MUSIC_LEFT - 6..if self.lyrics_view() {
        WIDTH - MUSIC_LEFT
      } else {
        PLAYER_X
      })
        .contains(&x)
    {
      return false;
    }
    if !matches!(
      self.panel,
      Panel::History | Panel::Tray | Panel::Music | Panel::Time
    ) {
      return false;
    }
    if self.lyrics_view() {
      let max = self.lyrics_max();
      if !self.lyrics_scrolled && self.lyric_marker().is_some() {
        // Manual scrolling starts from where the followed lyrics are shown, past either end too.
        let shown = self.lyrics_offset();
        if (delta.amount() < 0.0 && shown <= 0.0) || (delta.amount() > 0.0 && shown >= max) {
          return false;
        }
        self.scroll = Scroll::easing(shown, shown.clamp(0.0, max));
        self.lyrics_scrolled = true;
      }
      return self.scroll.scroll(delta, LYRICS_STEP, max);
    }
    let (row, ..) = self.list_frame();
    if !self.scroll.scroll(delta, f64::from(row), self.list_max()) {
      return false;
    }
    if self.panel == Panel::History {
      self.mark_visible_notices_seen();
    }
    let full = self.full_rows();
    self.search_row = self.search_row.filter(|row| full.contains(row));
    true
  }

  /// The open list's row pitch, the top of its first row and its visible height.
  fn list_frame(&self) -> (i32, i32, i32) {
    let rows = VISIBLE_ROWS as i32 * ROW_HEIGHT;
    match self.panel {
      Panel::Time => (AGENDA_ROW, AGENDA_Y, AGENDA_ROWS as i32 * AGENDA_ROW),
      Panel::Music => match self.music_tab {
        MusicTab::Playlists | MusicTab::Queue => (LIST_ROW, LIST_Y, TAB_END - LIST_Y),
        MusicTab::Search | MusicTab::Lyrics => (LIST_ROW, RESULTS_Y, SEARCH_END - RESULTS_Y),
        MusicTab::Sound => {
          let top = self.apps_heading_y() + SOUND_HEADING;
          (ROW_HEIGHT, top, TAB_END - top)
        }
      },
      Panel::Tray => (ROW_HEIGHT, TRAY_TOP, rows),
      Panel::History | Panel::None => (ROW_HEIGHT, HISTORY_TOP, rows),
    }
  }

  /// The largest list offset, which shows the last row at the bottom of the list.
  fn list_max(&self) -> f64 {
    let (row, _, height) = self.list_frame();
    (self.count() as f64 * f64::from(row) - f64::from(height)).max(0.0)
  }

  /// The list's shown offset in pixels.
  fn list_offset(&self) -> f64 {
    crate::scroll::snap(
      self.scroll.offset(self.list_max()),
      f64::from(self.bar_scale.get()),
    )
  }

  /// The rows that overlap the list scrolled to `offset`.
  fn list_rows(&self, offset: f64) -> std::ops::Range<usize> {
    let (row, _, height) = self.list_frame();
    let row = f64::from(row);
    let first = ((offset / row).floor().max(0.0) as usize).min(self.count());
    let end = (((offset + f64::from(height)) / row).ceil().max(0.0) as usize).min(self.count());
    first..end.max(first)
  }

  /// The rows shown now and while scrolling to the target, which load their covers ahead.
  fn passing_rows(&self) -> std::ops::Range<usize> {
    let max = self.list_max();
    let (shown, target) = (self.scroll.offset(max), self.scroll.target(max));
    self.list_rows(shown.min(target)).start..self.list_rows(shown.max(target)).end
  }

  /// The rows wholly inside the list once it reaches its target.
  fn full_rows(&self) -> std::ops::Range<usize> {
    let (row, _, height) = self.list_frame();
    let row = f64::from(row);
    let target = self.scroll.target(self.list_max());
    let first = (target / row).ceil() as usize;
    let end = (((target + f64::from(height)) / row).floor() as usize).min(self.count());
    first..end.max(first)
  }

  /// The row of the list at bar height `y`, as shown.
  fn list_row_at(&self, y: i32) -> Option<usize> {
    let (row, top, height) = self.list_frame();
    if !(top..top + height).contains(&y) {
      return None;
    }
    let index = ((f64::from(y - top) + self.list_offset()) / f64::from(row)).floor() as usize;
    (index < self.count()).then_some(index)
  }

  /// Eases the list as little as possible to show `row` whole.
  fn reveal_row(&mut self, row: usize) -> bool {
    let (pitch, _, height) = self.list_frame();
    let max = self.list_max();
    let top = row as f64 * f64::from(pitch);
    let target = self
      .scroll
      .target(max)
      .min(top)
      .max(top + f64::from(pitch - height));
    self.scroll.ease_to(target, max)
  }

  /// The week timeline's shown offset in pixels.
  fn week_offset(&self) -> f64 {
    crate::scroll::snap(
      self.week_scroll.offset(f64::from(WEEK_MAX_SCROLL)),
      f64::from(self.bar_scale.get()),
    )
  }

  /// Lyric row heights from the last paint, or none after lyrics are replaced.
  fn lyric_heights(&self) -> Vec<i32> {
    self.lyric_heights.borrow().1.clone()
  }

  /// The largest manual lyrics offset, which leaves the last row at the top.
  fn lyrics_max(&self) -> f64 {
    let heights = self.lyric_heights();
    let total: i32 = heights.iter().sum();
    f64::from(total - heights.last().copied().unwrap_or(0))
  }

  /// The offset that follows playback, before easing toward it.
  fn follow_offset(&self) -> Option<f64> {
    let marker = self.lyric_marker()?;
    Some(follow_offset(
      &self.lyric_heights(),
      marker.row,
      f64::from(marker.scroll_progress) / 1024.0,
    ))
  }

  /// Where the lyrics are shown, in pixels from their first row's top to the top of the view.
  fn lyrics_offset(&self) -> f64 {
    match self.follow_offset().filter(|_| !self.lyrics_scrolled) {
      Some(follow) => follow + self.scroll.offset(0.0),
      None => self.scroll.offset(self.lyrics_max()),
    }
  }

  /// Follows playback again from the shown lyrics, easing toward `follow` instead of jumping.
  fn follow_lyrics_from(&mut self, follow: Option<f64>) {
    let shown = self.lyrics_offset();
    self.lyrics_scrolled = false;
    // Lyrics without timing have nothing to follow, so they return to the top.
    self.scroll = Scroll::easing(shown - follow.unwrap_or(0.0), 0.0);
  }

  /// Advances list scrolling to `now`, returning whether it moved.
  pub fn step_scroll(&mut self, now: Instant) -> bool {
    let max = if !self.lyrics_view() {
      self.list_max()
    } else if self.lyrics_scrolled || self.lyric_marker().is_none() {
      self.lyrics_max()
    } else {
      0.0
    };
    let list = self.scroll.step(now, max);
    self.week_scroll.step(now, f64::from(WEEK_MAX_SCROLL)) || list
  }

  /// The bar region scrolling repaints, or `None` for the whole bar.
  pub fn scroll_region(&self) -> Option<BarRegion> {
    if self.week_view() {
      Some(BarRegion::Week)
    } else if self.panel != Panel::Music {
      None
    } else if self.lyrics_view() {
      Some(BarRegion::Lyrics)
    } else {
      Some(BarRegion::MusicList)
    }
  }

  fn popups(&self) -> impl Iterator<Item = &Notice> {
    self
      .notices
      .iter()
      .filter(|notice| notice.popup)
      .take(POPUP_LIMIT)
  }

  fn history(&self) -> impl Iterator<Item = &Notice> {
    self.notices.iter().filter(|notice| !notice.transient)
  }

  fn section_notices(&self, section: NoticeSection) -> impl Iterator<Item = &Notice> {
    self
      .history()
      .filter(move |notice| notice.section == section)
  }

  fn has_unseen(&self, section: NoticeSection) -> bool {
    self.section_notices(section).any(|notice| !notice.seen)
  }

  /// Returns indices of the active tab's notices, newest first.
  fn history_rows(&self) -> impl Iterator<Item = usize> {
    self
      .notices
      .iter()
      .enumerate()
      .filter(|(_, notice)| !notice.transient && notice.section == self.history_tab)
      .map(|(index, _)| index)
  }

  /// The active tab's notices overlapping the list.
  fn visible_history(&self) -> impl Iterator<Item = usize> {
    let rows = self.list_rows(self.list_offset());
    self.history_rows().skip(rows.start).take(rows.len())
  }

  /// Whether the active tab has notices that `Clear` can remove.
  fn clearable(&self) -> bool {
    self
      .history_rows()
      .any(|index| !self.notices[index].mirrored)
  }

  /// Top of the `Clear` footer below the visible notice rows.
  fn clear_y(&self) -> i32 {
    HISTORY_TOP + self.count().min(VISIBLE_ROWS) as i32 * ROW_HEIGHT + CLEAR_GAP
  }

  /// Yields each history tab's section, name, x and width.
  fn history_tabs(&self) -> impl Iterator<Item = (NoticeSection, &'static str, i32, i32)> {
    let count = NOTICE_SECTIONS.len() as i32;
    NOTICE_SECTIONS
      .into_iter()
      .zip(0..)
      .map(move |((section, name), index)| {
        let start = index * HISTORY_TRACK_WIDTH / count;
        let end = (index + 1) * HISTORY_TRACK_WIDTH / count;
        (section, name, HISTORY_TAB_X + start, end - start)
      })
  }

  fn mark_visible_notices_seen(&mut self) {
    for index in self.visible_history().collect::<Vec<_>>() {
      self.notices[index].seen = true;
    }
  }

  fn show_history_tab(&mut self, section: NoticeSection) {
    if section != self.history_tab {
      self.mark_visible_notices_seen();
      self.history_tab = section;
      self.scroll = Scroll::default();
    }
  }

  pub fn cycle_history_tab(&mut self, forward: bool) -> bool {
    if self.panel != Panel::History {
      return false;
    }
    let count = NOTICE_SECTIONS.len();
    let index = NOTICE_SECTIONS
      .iter()
      .position(|&(section, _)| section == self.history_tab)
      .unwrap_or_default();
    let next = (index + if forward { 1 } else { count - 1 }) % count;
    self.show_history_tab(NOTICE_SECTIONS[next].0);
    true
  }

  pub fn hover_popup(&mut self, pointer: Option<(f64, f64)>) -> bool {
    let before = self.popup_at_pointer();
    self.popup_pointer = pointer;
    let after = self.popup_at_pointer();
    let close = after
      .filter(|(_, target)| *target == PopupTarget::Close)
      .and_then(|(row, _)| self.popups().nth(row))
      .map(|notice| notice.id);
    let changed = close != self.popup_close_hover;
    self.popup_close_hover = close;
    changed || after != before
  }

  fn popup_at_pointer(&self) -> Option<(usize, PopupTarget)> {
    let (x, y) = self.popup_pointer?;
    self.popup_target(x.floor() as i32, y.floor() as i32)
  }

  fn popup_target(&self, x: i32, y: i32) -> Option<(usize, PopupTarget)> {
    let stride = POPUP_HEIGHT + POPUP_GAP;
    let row = usize::try_from(y.div_euclid(stride)).ok()?;
    let y = y.rem_euclid(stride);
    if row >= POPUP_LIMIT || y >= POPUP_HEIGHT {
      return None;
    }
    let notice = self.popups().nth(row)?;
    let target = if popup_close_hit(x, y) {
      PopupTarget::Close
    } else if let Some(index) = notice.popup_actions().enumerate().find_map(|(index, _)| {
      let (left, top, width, height) = popup_action_rect(index);
      inside(Some((x.into(), y.into())), left, top, width, height).then_some(index)
    }) {
      PopupTarget::Action(index)
    } else {
      PopupTarget::Card
    };
    Some((row, target))
  }

  pub fn hovered_notice(&self) -> Option<u32> {
    let (row, _) = self.popup_at_pointer()?;
    Some(self.popups().nth(row)?.id)
  }

  pub fn timed_popups(&self) -> bool {
    self.popups().any(|notice| {
      notice
        .countdown
        .as_ref()
        .is_some_and(|countdown| countdown.started.is_some())
    })
  }

  pub fn popup_height(&self) -> Option<i32> {
    self.popup_rows().last().map(|y| y + POPUP_HEIGHT)
  }

  pub fn popup_rows(&self) -> impl Iterator<Item = i32> {
    self
      .popups()
      .enumerate()
      .map(|(row, _)| row as i32 * (POPUP_HEIGHT + POPUP_GAP))
  }

  pub fn apply_volume(&mut self, target: Slider, percent: Option<u8>, confirmed: Option<Volume>) {
    let volume = match target {
      Slider::Device(Device::Output) => self.output.as_mut(),
      Slider::Device(Device::Input) => self.input.as_mut(),
      Slider::MusicLevel(channel, id) => self.music_levels[channel as usize]
        .as_mut()
        .filter(|(node, _)| *node == id)
        .map(|(_, volume)| volume),
      Slider::Stream(id) | Slider::Music(id) => self
        .streams
        .iter_mut()
        .find(|stream| stream.id == id)
        .map(|stream| &mut stream.volume),
    };
    if let Some(volume) = volume {
      if let Some(confirmed) = confirmed {
        *volume = confirmed;
      } else if let Some(percent) = percent {
        volume.percent = percent;
      } else {
        volume.muted = !volume.muted;
      }
    }
  }

  /// Whether the music panel shows its tabs and player rather than signing in, which the sound
  /// tab always does.
  pub fn wide_music(&self) -> bool {
    self.panel == Panel::Music
      && (self.music_tab == MusicTab::Sound
        || self.signed_in
        || (self.library_checked && !self.reconnect && self.signing_in.is_none()))
  }

  /// Whether the panel spans the music panel's width instead of the header's.
  pub fn wide_panel(&self) -> bool {
    self.wide_music() || self.week_view()
  }

  pub fn bar_height(&self) -> i32 {
    if !self.bar_visible && self.volume_feedback.is_none() {
      return REVEAL_HEIGHT;
    }
    self.panel_bottom()
      + if self.volume_feedback.is_some() {
        VOLUME_FEEDBACK_HEIGHT
      } else {
        0
      }
  }

  fn panel_bottom(&self) -> i32 {
    match self.panel {
      Panel::None => HEIGHT,
      Panel::Music if !self.wide_music() => {
        SIGN_IN_Y
          + SIGN_IN_BUTTON_HEIGHT
          + 12
          + if self.playlist_error.is_some()
            && self.signing_in.is_none()
            && self.confirmation.is_none()
          {
            22
          } else {
            0
          }
      }
      Panel::Music if self.lyrics_view() => TRANSPORT_END + 16 + self.player_shift(),
      Panel::Music => MUSIC_BOTTOM,
      Panel::History if self.clearable() => self.clear_y() + CLEAR_HEIGHT + CLEAR_PADDING,
      Panel::History => HISTORY_TOP + 7 + self.count().clamp(1, VISIBLE_ROWS) as i32 * ROW_HEIGHT,
      Panel::Tray => PANEL_Y + 42 + self.count().clamp(1, VISIBLE_ROWS) as i32 * ROW_HEIGHT,
      Panel::Time if self.week_view() => self.week_grid_top() + WEEK_VIEW_HEIGHT + WEEK_FOOTER,
      Panel::Time => AGENDA_Y + self.count().clamp(1, AGENDA_ROWS) as i32 * AGENDA_ROW + 6,
    }
  }

  fn music_status(&self) -> Option<&str> {
    self
      .playlist_error
      .as_deref()
      .or(self.playlist_busy.then_some("Loading…"))
  }

  fn confirmation_geometry(&self) -> (i32, i32, i32) {
    if self.signed_in {
      (
        PLAYER_X + 6,
        PANEL_Y + SEEK_Y - 2 + self.player_shift(),
        PLAYER_WIDTH - 16,
      )
    } else {
      (SIGN_IN_X, SIGN_IN_Y - 1, SIGN_IN_WIDTH)
    }
  }

  fn queue_songs(&self) -> impl Iterator<Item = (usize, &QueueSong)> {
    (0..self.track.queue_songs.len()).map(|row| {
      let index = self
        .queue_drag
        .as_ref()
        .map_or(row, |drag| drag.source_index(row));
      (index, &self.track.queue_songs[index])
    })
  }

  fn playlist_targets(&self) -> impl Iterator<Item = &Playlist> {
    self
      .playlists
      .iter()
      .filter(|playlist| playlist.id.trim_start_matches("VL").starts_with("PL"))
  }

  pub fn visible_cover_urls(&self) -> Vec<&str> {
    let urls: Box<dyn Iterator<Item = &str>> = match self.music_tab {
      MusicTab::Playlists => Box::new(self.playlists.iter().map(|list| list.art.as_str())),
      MusicTab::Queue => Box::new(self.queue_songs().map(|(_, song)| song.art.as_str())),
      MusicTab::Search if self.playlist_target.is_some() => {
        Box::new(self.playlist_targets().map(|list| list.art.as_str()))
      }
      MusicTab::Search => Box::new(self.browser.rows.iter().map(catalog::Row::art)),
      MusicTab::Lyrics | MusicTab::Sound => return Vec::new(),
    };
    let rows = self.passing_rows();
    urls.skip(rows.start).take(rows.len()).collect()
  }

  fn cover_color(&self) -> Option<u32> {
    self
      .large_cover
      .as_ref()
      .filter(|(url, _)| url == self.cover_url())
      .and(self.cover_accent)
  }

  fn music_accent(&self) -> u32 {
    self.cover_color().unwrap_or(ACCENT)
  }

  fn bar_background(&self) -> u32 {
    let base = 0x1e1e2e;
    self.cover_color().map_or(base, |accent| {
      [16, 8, 0].into_iter().fold(0, |rgb, shift| {
        let dark = (base >> shift) & 255;
        let light = (accent >> shift) & 255;
        (rgb << 8) | ((dark * 11 + light) / 12)
      })
    })
  }

  pub fn cover_url(&self) -> &str {
    self
      .starting_song
      .as_ref()
      .map_or(&self.track.art, |(song, _)| &song.art)
  }

  pub fn update_track(&mut self, track: Track) {
    if self.track.id != track.id {
      self.title_scroll.set(None);
      self.pending_seek = None;
    }
    if self.track.player_pid != track.player_pid {
      self.streams.retain(|stream| !stream.music);
    }
    if self
      .queue_drag
      .as_ref()
      .is_some_and(|drag| drag.expected != track.queue || drag.playing != track.queue_index)
    {
      self.queue_drag = None;
    }
    if self
      .starting_song
      .as_ref()
      .is_some_and(|(song, _)| song.id == track.id)
    {
      self.starting_song = None;
    }
    self.track = track;
  }

  pub fn cancel_queue_drag(&mut self) {
    self.queue_drag = None;
  }

  pub fn cancel_pointer_drag(&mut self) {
    self.seek_preview = None;
    self.queue_drag = None;
    self.slider_preview = None;
  }

  /// Forget pointer state tied to a bar surface the compositor closed and cancel its hide timers.
  pub fn bar_closed(&mut self) {
    self.hover_bar(None);
    self.cancel_pointer_drag();
    self.pointer_generation = self.pointer_generation.wrapping_add(1);
    self.bar_visible = self.panel != Panel::None || self.bar_grabbed;
  }

  pub fn can_remove_song(&self) -> bool {
    self.signed_in
      && !self.playlist_busy
      && self
        .selected_playlist
        .as_ref()
        .is_some_and(|list| list.songs.contains(&self.track.id))
  }

  fn sign_in_width(&self) -> i32 {
    if self.reconnect {
      RECONNECT_WIDTH
    } else {
      SIGN_IN_WIDTH
    }
  }

  fn sign_in_hit(&self, x: i32, y: i32) -> bool {
    (SIGN_IN_X..SIGN_IN_X + self.sign_in_width()).contains(&x)
      && (SIGN_IN_Y..SIGN_IN_Y + SIGN_IN_BUTTON_HEIGHT).contains(&y)
  }

  pub fn set_playlist(&mut self, playlist: Option<Playlist>) {
    crate::media::save_playlist(playlist.as_ref());
    self.selected_playlist = playlist;
  }

  pub fn invalidate_playlist_sync(&mut self) -> u64 {
    self.playlist_syncing = false;
    self.playlist_epoch = self.playlist_epoch.wrapping_add(1);
    self.playlist_epoch
  }

  pub fn remember_playlist(&mut self) {
    if let Some(active) = &self.selected_playlist
      && active.songs.contains(&self.track.id)
    {
      self.playlist_bookmarks.insert(
        active.id.clone(),
        Bookmark {
          id: self.track.id.clone(),
          order: self.track.queue.clone(),
          position: self.track.elapsed(),
        },
      );
    }
  }

  pub fn reset_music_scroll(&mut self) {
    self.lyrics_scrolled = false;
    self.scroll = Scroll::default();
  }

  pub fn clear_search_focus(&mut self) {
    self.search_row = None;
  }

  pub fn search_has_focus_row(&self) -> bool {
    self.music_tab == MusicTab::Search && self.search_row.is_some()
  }

  pub fn search_keyboard(&self) -> bool {
    self.panel == Panel::Music
      && self.wide_music()
      && self.music_tab == MusicTab::Search
      && !self.options_open()
      && !self.browsing()
      && self.playlist_target.is_none()
      && self.confirmation.is_none()
  }

  pub fn search_edited(&mut self) {
    let query = self.search_query.trim();
    if !query.is_empty() && self.browser.search_query() == Some(query) {
      return;
    }
    self.search_row = None;
    self.search_revision = self.search_revision.wrapping_add(1);
    let keep = !query.is_empty();
    self.browser.clear_search(self.scroll, keep);
    self.search_status = None;
    self.add_feedback = None;
    self.scroll = Scroll::default();
    self.search_pending = keep.then(|| Instant::now() + Duration::from_millis(140));
  }

  pub fn music_tab_shortcut(&mut self, index: usize) -> Option<Action> {
    if !self.wide_music() || self.confirmation.is_some() {
      return None;
    }
    Some(self.show_music_tab(MUSIC_TABS.get(index)?.0))
  }

  /// Opens the music panel, on the sound tab for the audio button, and returns the action that
  /// loads what it shows.
  pub fn open_music_panel(&mut self, sound: bool) -> Action {
    let tab = if sound {
      MusicTab::Sound
    } else if self.music_tab == MusicTab::Sound {
      MusicTab::Playlists
    } else {
      self.music_tab
    };
    if self.panel == Panel::Music {
      self.confirmation = None;
      return self.show_music_tab(tab);
    }
    self.select(Panel::Music);
    self.music_tab = tab;
    Action::OpenMusic
  }

  pub fn show_music_tab(&mut self, tab: MusicTab) -> Action {
    if tab != MusicTab::Sound {
      self.audio_events = None;
    }
    self.close_options();
    if self.music_tab == MusicTab::Search && self.playlist_target.is_none() {
      self.catalog_scroll = self.scroll;
    }
    self.list_started = Some(Instant::now());
    if tab == MusicTab::Search && self.browsing() {
      self.search_query.clear();
      self.search_cursor = 0;
      self.search_edited();
    }
    self.music_tab = tab;
    self.row_scroll.set(None);
    self.playlist_target = None;
    self.search_row = None;
    self.reset_music_scroll();
    if tab == MusicTab::Search && !self.browser.rows.is_empty() {
      self.scroll = self.catalog_scroll;
    }
    if tab != MusicTab::Search {
      self.search_pending = None;
    }
    if tab == MusicTab::Queue {
      self.reveal_row(self.track.queue_index);
    }
    self.cancel_queue_drag();
    Action::MusicTab(tab)
  }

  pub fn scroll_focused_panel(&mut self, down: bool) -> bool {
    if self.panel == Panel::None || self.confirmation.is_some() || self.options_open() {
      return false;
    }
    let steps = Delta::Steps(if down { 1.0 } else { -1.0 });
    if self.week_view() {
      return self
        .week_scroll
        .scroll(steps, f64::from(WEEK_HOUR), f64::from(WEEK_MAX_SCROLL));
    }
    if self.wide_music() && self.music_tab == MusicTab::Search {
      return self.move_search_focus(down);
    }
    self.scroll(steps, MUSIC_LEFT, LYRICS_TOP)
  }

  pub fn follow_lyrics(&mut self) -> bool {
    if !self.lyrics_view() {
      return false;
    }
    self.follow_lyrics_from(self.follow_offset());
    true
  }

  pub fn toggle_from_lyrics(&self) -> Option<Action> {
    (self.lyrics_view() && self.track.has_track() && self.confirmation.is_none()).then_some(
      Action::Media {
        command: "toggle",
        rewind: self.track.at_end,
      },
    )
  }

  /// Moves the search focus a row and eases it into view, returning whether either changed.
  fn move_search_focus(&mut self, down: bool) -> bool {
    let count = self.count();
    let previous = self.search_row;
    self.search_row = (count > 0).then(|| {
      self.search_row.map_or(self.full_rows().start, |row| {
        if down {
          (row + 1).min(count - 1)
        } else {
          row.saturating_sub(1)
        }
      })
    });
    if self.playlist_target.is_none() {
      while let Some(i) = self.search_row
        && matches!(self.browser.rows.get(i), Some(catalog::Row::Heading(_)))
      {
        if (down || previous.is_none()) && i + 1 < count {
          self.search_row = Some(i + 1);
        } else if !down && previous.is_some() && i > 0 {
          self.search_row = Some(i - 1);
        } else {
          self.search_row = previous;
          break;
        }
      }
    }
    let revealed = self.search_row.is_some_and(|row| self.reveal_row(row));
    revealed || previous != self.search_row
  }

  pub fn activate_search_focus(&mut self, add: bool) -> Option<Action> {
    let row = self.search_row?;
    if self.music_tab != MusicTab::Search || !self.wide_music() || self.confirmation.is_some() {
      return None;
    }
    // The click lands on the row where the scroll is heading.
    let target = self.scroll.target(self.list_max());
    self.scroll = Scroll::at(target);
    let y = RESULTS_Y + (row as f64 * f64::from(LIST_ROW) - target).round() as i32 + 12;
    let x = if add && self.playlist_target.is_none() {
      SAVE_X + 4
    } else {
      MUSIC_LEFT + 8
    };
    self.hit(Layer::Bar, x, y, false)
  }

  pub fn drag_music(&mut self, x: i32, y: i32) -> bool {
    let duration = self.track.duration;
    if let Some((_, position)) = &mut self.seek_preview {
      let next = seek_position(x, duration);
      return std::mem::replace(position, next) != next;
    }
    let offset = self.list_offset();
    if let Some(drag) = &mut self.queue_drag
      && !drag.submitted
    {
      let start = self.track.queue_index + 1;
      let end = self.track.queue.len().saturating_sub(1);
      if start <= end {
        let y = f64::from(y.clamp(LIST_Y, TAB_END - 1) - LIST_Y) + offset;
        let next = ((y / f64::from(LIST_ROW)) as usize).clamp(start, end);
        return std::mem::replace(&mut drag.to, next) != next;
      }
    }
    false
  }

  pub fn finish_music_drag(&mut self) -> Option<Action> {
    if let Some((track, seconds)) = self.seek_preview.take() {
      return (track == self.track.id).then_some(Action::Seek(seconds));
    }
    let drag = self.queue_drag.as_mut()?;
    if drag.submitted {
      return None;
    }
    if drag.from == drag.to && drag.expected == self.track.queue {
      let cmd = Playback::Jump(drag.from, drag.expected[drag.from].clone());
      self.queue_drag = None;
      return Some(Action::Playback(cmd));
    }
    if drag.expected != self.track.queue {
      self.queue_drag = None;
      return None;
    }
    let moved = drag.from.min(drag.to)..=drag.from.max(drag.to);
    if drag.expected[moved]
      .iter()
      .all(|id| id == &drag.expected[drag.from])
    {
      self.queue_drag = None;
      return None;
    }
    drag.submitted = true;
    Some(Action::Reorder {
      expected: drag.expected.clone(),
      from: drag.from,
      to: drag.to,
    })
  }

  fn sound_hit(&self, x: i32, y: i32, right: bool) -> Option<Action> {
    let pointer = Some((f64::from(x), f64::from(y)));
    if !right && sound_toggle_hit(pointer, SOUND_DEVICES_Y) {
      return Some(Action::ToggleMonitor);
    }
    if !right && self.music_mix && sound_toggle_hit(pointer, SOUND_MUSIC_Y) {
      return Some(Action::ToggleMic);
    }
    let row = (0..2 + self.music_audio_rows()).find(|&index| {
      let top = audio_slider_y(index) - 13;
      (top..top + SOUND_ROW).contains(&y)
    });
    if let Some(index) = row {
      let slider = match index {
        0 => Slider::Device(Device::Output),
        1 => Slider::Device(Device::Input),
        _ => self.music_slider(MusicChannel::ALL[index - 2])?.0,
      };
      return slider.pick(x, right || audio_button_hit(pointer, index));
    }
    if !right && x < SLIDER_X {
      return None;
    }
    let stream = self.app_streams().nth(self.list_row_at(y)?)?;
    Slider::Stream(stream.id).pick(x, right)
  }

  pub fn hit(&mut self, layer: Layer, x: i32, y: i32, right: bool) -> Option<Action> {
    if layer == Layer::Popup {
      let (row, target) = self.popup_target(x, y)?;
      let notice = self.popups().nth(row)?;
      return match target {
        _ if right => Some(Action::Close(notice.id)),
        PopupTarget::Close => Some(Action::Close(notice.id)),
        PopupTarget::Action(index) => {
          let (key, _) = notice.popup_actions().nth(index)?;
          Some(Action::Invoke(notice.id, key.clone()))
        }
        PopupTarget::Card => notice.activate().or(Some(Action::Close(notice.id))),
      };
    }
    if y >= self.panel_bottom() {
      return None;
    }
    let pointer = Some((f64::from(x), f64::from(y)));
    let at = |left, top, width, height| inside(pointer, left, top, width, height);
    if y < HEIGHT {
      if self.recording != Recording::Idle && (RECORDING_X..CLOCK_X).contains(&x) {
        let recording = matches!(self.recording, Recording::Recording { .. });
        return (recording && !right).then_some(Action::StopRecording);
      }
      let (panel, left, _) = BUTTONS
        .into_iter()
        .find(|&(_, left, width)| (left..left + width).contains(&x))?;
      if right && panel == Panel::History {
        return Some(Action::ToggleDoNotDisturb);
      }
      if panel == Panel::Music {
        // Both the audio and the music buttons open the music panel, the first on its sound tab.
        let sound = left == AUDIO_X;
        if self.panel == Panel::Music && self.sound_open() == sound {
          self.select(Panel::None);
          return None;
        }
        return Some(self.open_music_panel(sound));
      }
      if self.panel == panel {
        self.select(Panel::None);
        return None;
      }
      self.select(panel);
      return match panel {
        Panel::Time => self.sync_calendar(true),
        _ => None,
      };
    }
    if self.panel == Panel::Music {
      if self.confirmation.is_some() {
        let (left, top, width) = self.confirmation_geometry();
        if !right && (top + 21..top + 45).contains(&y) && (left..left + width).contains(&x) {
          let pending = self.confirmation.take();
          if x >= left + width / 2 + 3 {
            return pending.map(|pending| match pending {
              MusicConfirmation::Remove(removal) => Action::RemoveSong(removal),
              MusicConfirmation::RemoveTrack(r) => Action::RemoveTrack(r.playlist, r.song),
              MusicConfirmation::SignOut => Action::SignOut,
            });
          }
        }
        return None;
      }
      if self.sound_open()
        && (MUSIC_LEFT - 4..PLAYER_X).contains(&x)
        && (LIST_Y..TAB_END).contains(&y)
      {
        return self.sound_hit(x, y, right);
      }
      let panel = if self.wide_music() {
        MUSIC_PANEL_X..MUSIC_PANEL_X + MUSIC_PANEL_WIDTH
      } else {
        PANEL_X..PANEL_X + PANEL_WIDTH
      };
      if right
        && self.wide_music()
        && (MUSIC_LEFT - 4..PLAYER_X).contains(&x)
        && (LIST_Y..TAB_END).contains(&y)
      {
        if self.music_tab == MusicTab::Search
          && self.playlist_target.is_none()
          && !self.options_open()
          && (RESULTS_Y..SEARCH_END).contains(&y)
        {
          return self.catalog_hit(x, y, true);
        }
        if self.music_tab == MusicTab::Queue {
          return self.queue_options(self.list_row_at(y)?);
        }
      }
      if right || !panel.contains(&x) {
        return None;
      }
      if !self.wide_music() {
        if !self.library_checked {
          return (!self.library_refreshing
            && self.playlist_error.is_some()
            && self.sign_in_hit(x, y))
          .then_some(Action::OpenMusic);
        }
        if self.reconnect
          && !self.library_refreshing
          && !self.playlist_busy
          && (SIGN_IN_X + RECONNECT_WIDTH + 8..SIGN_IN_X + SIGN_IN_WIDTH).contains(&x)
          && (SIGN_IN_Y..SIGN_IN_Y + SIGN_IN_BUTTON_HEIGHT).contains(&y)
        {
          self.confirmation = Some(MusicConfirmation::SignOut);
          return None;
        }
        return (!self.library_refreshing && !self.playlist_busy && self.sign_in_hit(x, y))
          .then_some(Action::SignIn);
      }
      let buttons = PANEL_Y + TRANSPORT_Y + self.player_shift() + 1;
      if at(REPEAT_X, buttons, TAB_WIDTH, 28) {
        return Some(Action::Playback(Playback::Repeat));
      }
      if !self.playlist_busy
        && at(
          PLAYER_SIGN_OUT_X,
          buttons,
          if self.signed_in { TAB_WIDTH } else { 54 },
          28,
        )
      {
        if !self.signed_in {
          return Some(Action::SignIn);
        }
        self.confirmation = Some(MusicConfirmation::SignOut);
        return None;
      }
      if self.can_remove_song() && at(PLAYER_REMOVE_X, buttons, TAB_WIDTH, 28) {
        self.confirmation = self.selected_playlist.as_ref().map(|playlist| {
          MusicConfirmation::Remove(Removal {
            playlist: playlist.id.clone(),
            song: self.track.id.clone(),
            title: self.track.title.clone(),
          })
        });
        return None;
      }
      let relative_y = y - PANEL_Y - self.player_shift();
      let controls = x - TRANSPORT_X;
      if (TRANSPORT_Y - 6..TRANSPORT_Y + 36).contains(&relative_y)
        && (0..3 * BUTTON_WIDTH).contains(&controls)
        && self.track.has_track()
      {
        let index = (controls / BUTTON_WIDTH) as usize;
        return Some(Action::Media {
          command: ["prev", "toggle", "next"][index],
          rewind: index == 1 && self.track.at_end,
        });
      }
      if (SEEK_Y - 7..SEEK_Y + 11).contains(&relative_y)
        && self.track.duration > 0.0
        && (PLAYER_X + 8..PLAYER_X + PLAYER_WIDTH - 10).contains(&x)
      {
        self.seek_preview = Some((self.track.id.clone(), seek_position(x, self.track.duration)));
        return None;
      }
      if (TAB_Y..TAB_Y + MUSIC_TAB_HEIGHT).contains(&y)
        && (TAB_START..TAB_START + MUSIC_TABS.len() as i32 * MUSIC_TAB_WIDTH).contains(&x)
      {
        return self.music_tab_shortcut(((x - TAB_START) / MUSIC_TAB_WIDTH) as usize);
      }
      if self.lyrics_view() {
        let line = self
          .lyric_hits
          .borrow()
          .iter()
          .copied()
          .find(|(top, bottom, ..)| (*top..*bottom).contains(&y));
        if self.lyrics_scrolled
          && self.lyric_marker().is_some()
          && at(FOLLOW_X, TAB_Y, FOLLOW_WIDTH, MUSIC_TAB_HEIGHT)
        {
          self.follow_lyrics_from(self.follow_offset());
        } else if self.track.duration > 0.0
          && (LYRICS_LEFT..LYRICS_LEFT + LYRICS_WIDTH).contains(&x)
          && let Some((_, _, start, row)) = line
        {
          // The seek starts the line's arrival at the anchor while playing.
          let arrival = if self.track.progressing_since.is_some() {
            0.0
          } else {
            1.0
          };
          self.follow_lyrics_from(Some(follow_offset(&self.lyric_heights(), row, arrival)));
          return Some(Action::Seek(start.clamp(0.0, self.track.duration)));
        }
        return None;
      }
      if (MUSIC_LEFT - 4..PLAYER_X).contains(&x) && (LIST_Y..TAB_END).contains(&y) {
        match self.music_tab {
          MusicTab::Playlists if !self.playlist_busy => return self.library_hit(x, y),
          MusicTab::Queue => {
            let index = self.list_row_at(y)?;
            if x >= PLAYER_X - 42 {
              return self.queue_options(index);
            }
            if index <= self.track.queue_index {
              return Some(Action::Playback(Playback::Jump(
                index,
                self.track.queue.get(index)?.clone(),
              )));
            }
            if index < self.track.queue.len()
              && !self.queue_drag.as_ref().is_some_and(|drag| drag.submitted)
            {
              self.queue_drag = Some(QueueDrag {
                expected: self.track.queue.clone(),
                playing: self.track.queue_index,
                from: index,
                to: index,
                submitted: false,
              });
            }
          }
          MusicTab::Search if self.playlist_target.is_some() => {
            if y < LIST_Y + 32 {
              self.dismiss_confirmation();
              return Some(Action::SmallCovers);
            }
            if !self.adding_song {
              let playlist = self.playlist_targets().nth(self.list_row_at(y)?)?.clone();
              let song = self.close_playlist_picker()?;
              return Some(Action::AddSong(playlist, song));
            }
          }
          MusicTab::Search => return self.catalog_hit(x, y, right),
          _ => {}
        }
      }
      return None;
    }
    match self.panel {
      Panel::History => {
        if (HISTORY_TAB_Y..HISTORY_TAB_Y + HISTORY_TAB_HEIGHT).contains(&y) {
          if right {
            return None;
          }
          let tab = self
            .history_tabs()
            .find(|&(_, _, tab_x, width)| (tab_x..tab_x + width).contains(&x));
          if let Some((section, ..)) = tab {
            self.show_history_tab(section);
          }
          return None;
        }
        let clear_y = self.clear_y();
        if self.clearable() && y >= clear_y {
          let clear = (HISTORY_TAB_X..HISTORY_TAB_X + HISTORY_TRACK_WIDTH).contains(&x)
            && y < clear_y + CLEAR_HEIGHT
            && !right;
          return clear.then_some(Action::ClearNotifications(self.history_tab));
        }
        let index = self.history_rows().nth(self.list_row_at(y)?)?;
        let notice = &mut self.notices[index];
        let end = PANEL_X + PANEL_WIDTH - 36 + POPUP_CLOSE_SIZE;
        let close = right || (end - POPUP_CLOSE_SIZE..end).contains(&x);
        if close && !notice.mirrored {
          Some(Action::Close(notice.id))
        } else if right {
          None
        } else {
          notice.seen = true;
          notice.activate()
        }
      }
      Panel::Time => {
        if right {
          return None;
        }
        let shift = if (CALENDAR_NAV_Y..CALENDAR_NAV_Y + CALENDAR_NAV_SIZE).contains(&y) {
          let header = self.calendar_header();
          if let Some((view, ..)) = self
            .calendar_tabs()
            .find(|&(_, _, tab_x, width)| (tab_x..tab_x + width).contains(&x))
          {
            return self.show_calendar_view(view);
          } else if (header.previous..header.previous + CALENDAR_NAV_SIZE).contains(&x) {
            -1
          } else if (header.next..header.next + CALENDAR_NAV_SIZE).contains(&x) {
            1
          } else if self.calendar_offset != 0
            && (header.today..header.today + TODAY_WIDTH).contains(&x)
          {
            self.selected_day = None;
            -self.calendar_offset
          } else {
            return None;
          }
        } else if self.calendar_view == CalendarView::Week {
          return None;
        } else if let Some((_, first, start)) = self.calendar_month()
          && (CALENDAR_X..CALENDAR_X + 7 * CALENDAR_CELL).contains(&x)
          && (CALENDAR_Y..CALENDAR_Y + 6 * CALENDAR_ROW).contains(&y)
        {
          let day = start + (y - CALENDAR_Y) / CALENDAR_ROW * 7 + (x - CALENDAR_X) / CALENDAR_CELL;
          self.selected_day = Some(day);
          self.scroll = Scroll::default();
          // Days from the adjacent months also browse to their month.
          if day < crate::calendar::local_day(&first)? {
            -1
          } else if crate::calendar::date(day)?.month() != first.month() {
            1
          } else {
            return None;
          }
        } else {
          return None;
        };
        self.calendar_offset += shift;
        self.sync_calendar(false)
      }
      Panel::Tray => {
        let item = self.trays.get(self.list_row_at(y)?)?;
        Some(Action::Tray(
          item.address.clone(),
          if right || item.menu_only {
            "ContextMenu"
          } else {
            "Activate"
          },
        ))
      }
      _ => None,
    }
  }
}

const CALENDAR_NAV_Y: i32 = PANEL_Y + 10;
const CALENDAR_NAV_SIZE: i32 = 28;
const TODAY_WIDTH: i32 = 46;
const CALENDAR_CELL: i32 = 48;
const CALENDAR_X: i32 = PANEL_X + (PANEL_WIDTH - 7 * CALENDAR_CELL) / 2;
const CALENDAR_WEEKDAYS_Y: i32 = PANEL_Y + 48;
const CALENDAR_Y: i32 = PANEL_Y + 66;
const CALENDAR_ROW: i32 = 34;
const CALENDAR_DAY: i32 = 26;
const CALENDAR_DIVIDER_Y: i32 = CALENDAR_Y + 6 * CALENDAR_ROW + 6;
const AGENDA_Y: i32 = CALENDAR_DIVIDER_Y + 9;
const AGENDA_ROW: i32 = 38;
const AGENDA_ROWS: usize = 4;
const WEEKDAYS: [&str; 7] = ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"];
/// The week view widens to the music panel's edges.
const WEEK_LEFT: i32 = MUSIC_PANEL_X + 12;
const WEEK_GUTTER: i32 = 44;
const WEEK_COLUMNS_X: i32 = WEEK_LEFT + WEEK_GUTTER;
const WEEK_COLUMN: i32 = (WIDTH - WEEK_LEFT - WEEK_COLUMNS_X) / 7;
const WEEK_WEEKDAYS_Y: i32 = PANEL_Y + 46;
const WEEK_DATE_Y: i32 = PANEL_Y + 62;
const WEEK_DATE: i32 = 24;
const ALL_DAY_Y: i32 = PANEL_Y + 90;
/// All-day chips are 3px apart.
const ALL_DAY_ROW: i32 = 23;
const ALL_DAY_ROWS: usize = 3;
const WEEK_HOUR: i32 = 46;
/// The timeline shows whole hours, so it opens and ends on an hour line.
const WEEK_VIEW_HEIGHT: i32 = 7 * WEEK_HOUR;
const WEEK_MAX_SCROLL: i32 = 24 * WEEK_HOUR - WEEK_VIEW_HEIGHT;
/// How far a wheel notch scrolls the week timeline.
const WEEK_WHEEL: f64 = 30.0;
const WEEK_FOOTER: i32 = 10;
/// Hour labels sit centered on their line and fade over this distance at the timeline's edges.
const WEEK_LABEL_FADE: i32 = 7;
const WEEK_SEAM: f64 = 14.0;
const WEEK_RADIUS: f64 = 8.0;
const WEEK_INK: u32 = 0x121212;
const WEEK_TEXT_FADE: f64 = 18.0;
/// Short events stretch to this length so their titles stay readable.
const MIN_EVENT_MINUTES: i32 = 24;
/// Overlapping events split a day into at most this many lanes before collapsing into `+N`.
const WEEK_LANES: usize = 3;

struct CalendarHeader {
  left: i32,
  today: i32,
  tabs: i32,
  previous: i32,
  next: i32,
}

/// A week event chip, or a `+N` badge for hidden events when `entry` is unset.
struct WeekItem {
  x: i32,
  y: i32,
  width: i32,
  height: i32,
  entry: Option<usize>,
  day: i32,
  hidden: usize,
}

/// Opens the week timeline at 07:00, or at the current hour when that is later.
fn default_week_scroll() -> f64 {
  let hour = DateTime::now_local().map_or(0, |now| now.hour());
  f64::from((hour.max(7) * WEEK_HOUR).min(WEEK_MAX_SCROLL))
}

/// The lyrics offset that brings `row` to the follow anchor, `arrival` of the way through easing
/// in from the row above.
fn follow_offset(heights: &[i32], row: usize, arrival: f64) -> f64 {
  let above: i32 = heights.iter().take(row).sum();
  let anchor = f64::from((LYRICS_BOTTOM - LYRICS_TOP) * 35 / 100);
  let remaining = match row.checked_sub(1).and_then(|row| heights.get(row)) {
    Some(&height) => (1.0 - arrival * arrival * (3.0 - 2.0 * arrival)) * f64::from(height),
    None => 0.0,
  };
  f64::from(above) - anchor - remaining
}

/// Paints the shown rows of the open list's `items` inside `clip` with each row's index and top,
/// in list coordinates scrolled by its offset so rows sit at their unscrolled positions and hover
/// follows them.
fn paint_scrolled<T>(
  cr: &Context,
  model: &Model,
  (x, y, width, height): (i32, i32, i32, i32),
  items: impl Iterator<Item = T>,
  mut paint: impl FnMut(usize, i32, T) -> cairo::Result<()>,
) -> cairo::Result<()> {
  let offset = model.list_offset();
  let (pitch, top, _) = model.list_frame();
  let rows = model.list_rows(offset);
  cr.save()?;
  clip(cr, (x, y, width, height));
  cr.translate(0.0, -offset);
  model.list_hover.set(Some((y, y + height, offset)));
  let result = (items.enumerate().skip(rows.start).take(rows.len()))
    .try_for_each(|(row, item)| paint(row, top + row as i32 * pitch, item));
  model.list_hover.set(None);
  cr.restore()?;
  result
}

/// Places one cluster of overlapping events side by side in their day's column.
fn place_week_cluster(
  items: &mut Vec<WeekItem>,
  cluster: &mut Vec<(i32, i32, usize, usize)>,
  lanes: usize,
  column: i32,
  day: i32,
) {
  let shown = if lanes > WEEK_LANES {
    WEEK_LANES - 1
  } else {
    lanes
  };
  // Cards are inset 1px within their lane, leaving 2px gaps that line up with the hour tiles.
  let lanes = lanes.clamp(1, WEEK_LANES) as i32;
  let edge =
    |lane: usize| WEEK_COLUMNS_X + column * WEEK_COLUMN + lane as i32 * WEEK_COLUMN / lanes;
  let y = |minute: i32| minute * WEEK_HOUR / 60;
  let mut hidden = 0;
  let mut hidden_from = i32::MAX;
  for (from, to, index, lane) in cluster.drain(..) {
    if lane >= shown {
      hidden += 1;
      hidden_from = hidden_from.min(from);
      continue;
    }
    items.push(WeekItem {
      x: edge(lane) + 1,
      y: y(from) + 1,
      width: edge(lane + 1) - edge(lane) - 2,
      height: y(to) - y(from) - 2,
      entry: Some(index),
      day,
      hidden: 0,
    });
  }
  if hidden > 0 {
    items.push(WeekItem {
      x: edge(shown) + 1,
      y: y(hidden_from) + 1,
      width: edge(shown + 1) - edge(shown) - 2,
      height: 20,
      entry: None,
      day,
      hidden,
    });
  }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PopupTarget {
  Card,
  Close,
  Action(usize),
}

const POPUP_ACTION_Y: i32 = 98;
const POPUP_ACTION_WIDTH: i32 = 104;
const POPUP_ACTION_HEIGHT: i32 = 24;
const POPUP_PADDING: i32 = 14;

fn popup_action_rect(index: usize) -> (i32, i32, i32, i32) {
  (
    POPUP_PADDING + index as i32 * (POPUP_ACTION_WIDTH + 8),
    POPUP_ACTION_Y,
    POPUP_ACTION_WIDTH,
    POPUP_ACTION_HEIGHT,
  )
}

impl Notice {
  fn popup_text_x(&self) -> i32 {
    if self.image.is_some() {
      62
    } else {
      POPUP_PADDING
    }
  }

  fn popup_actions(&self) -> impl Iterator<Item = &(String, String)> {
    self
      .actions
      .iter()
      .filter(|(key, _)| key != "default")
      .take(2)
  }
}

fn sound_toggle_hit(pointer: Option<(f64, f64)>, heading: i32) -> bool {
  inside(
    pointer,
    SOUND_TOGGLE_X,
    heading,
    AUDIO_RIGHT - SOUND_TOGGLE_X,
    SOUND_HEADING,
  )
}

/// The top of a sound row's slider, counting the output, input, listen and send rows.
fn audio_slider_y(index: usize) -> i32 {
  let (heading, row) = if index < 2 {
    (SOUND_DEVICES_Y, index)
  } else {
    (SOUND_MUSIC_Y, index - 2)
  };
  heading + SOUND_HEADING + row as i32 * SOUND_ROW + 13
}

fn audio_button_hit(pointer: Option<(f64, f64)>, index: usize) -> bool {
  inside(
    pointer,
    AUDIO_BUTTON_X,
    audio_slider_y(index) + 3 - AUDIO_BUTTON_SIZE / 2,
    AUDIO_BUTTON_SIZE,
    AUDIO_BUTTON_SIZE,
  )
}

fn popup_close_hit(x: i32, y: i32) -> bool {
  (POPUP_CLOSE_X..POPUP_CLOSE_X + POPUP_CLOSE_SIZE).contains(&x)
    && (POPUP_CLOSE_Y..POPUP_CLOSE_Y + POPUP_CLOSE_SIZE).contains(&y)
}

fn seek_position(x: i32, duration: f64) -> f64 {
  let width = PLAYER_WIDTH - 18;
  duration * f64::from((x - PLAYER_X - 8).clamp(0, width)) / f64::from(width)
}

fn sign_out_button(cr: &Context, x: i32, y: i32, height: i32) -> cairo::Result<()> {
  fill_round(cr, (x, y, SIGN_OUT_WIDTH, height), 7.0, TEXT, 0.09)?;
  let x = f64::from(x) + f64::from(SIGN_OUT_WIDTH) / 2.0;
  let y = f64::from(y) + f64::from(height) / 2.0;
  color(cr, TEXT, 1.0);
  sign_out_symbol(cr, x, y)
}

/// Loops arrows around the center, marking repeat-one with a 1 badge on the corner.
fn repeat_symbol(cr: &Context, x: f64, y: f64, one: bool) -> cairo::Result<()> {
  cr.set_line_width(1.5);
  cr.move_to(x - 7.0, y + 1.0);
  cr.arc(x - 4.0, y - 1.0, 3.0, PI, 1.5 * PI);
  cr.line_to(x + 5.0, y - 4.0);
  cr.move_to(x + 2.5, y - 6.5);
  cr.line_to(x + 5.0, y - 4.0);
  cr.line_to(x + 2.5, y - 1.5);
  cr.move_to(x + 7.0, y - 1.0);
  cr.arc(x + 4.0, y + 1.0, 3.0, 0.0, 0.5 * PI);
  cr.line_to(x - 5.0, y + 4.0);
  cr.move_to(x - 2.5, y + 1.5);
  cr.line_to(x - 5.0, y + 4.0);
  cr.line_to(x - 2.5, y + 6.5);
  cr.stroke()?;
  if one {
    cr.arc(x + 7.0, y - 6.0, 4.5, 0.0, TAU);
    cr.fill()?;
    color(cr, 0x181825, 1.0);
    label_middle(
      cr,
      "1",
      (x as i32 + 3, y as i32 - 10, 8, 8),
      7,
      Bold,
      Center,
    );
  }
  Ok(())
}

fn sign_out_symbol(cr: &Context, x: f64, y: f64) -> cairo::Result<()> {
  cr.set_line_width(1.45);
  cr.move_to(x - 1.0, y - 6.0);
  cr.line_to(x - 6.0, y - 6.0);
  cr.line_to(x - 6.0, y + 6.0);
  cr.line_to(x - 1.0, y + 6.0);
  cr.move_to(x - 2.0, y);
  cr.line_to(x + 6.0, y);
  cr.move_to(x + 2.5, y - 3.5);
  cr.line_to(x + 6.0, y);
  cr.line_to(x + 2.5, y + 3.5);
  cr.stroke()
}

pub fn app_icon(name: &str) -> Option<ImageSurface> {
  if name.is_empty() || name.contains('/') || name == "." || name == ".." {
    return None;
  }
  let filename = format!("{name}.png");
  for root in gio::glib::system_data_dirs() {
    for size in [48, 32, 64, 128, 256, 24, 16, 512] {
      let path = root
        .join(format!("icons/hicolor/{size}x{size}/apps"))
        .join(&filename);
      if let Ok(bytes) = std::fs::read(path) {
        return crate::media::decode_art(bytes, 24).and_then(image);
      }
    }
    if let Ok(bytes) = std::fs::read(root.join("pixmaps").join(&filename)) {
      return crate::media::decode_art(bytes, 24).and_then(image);
    }
  }
  None
}

fn draw_volume(cr: &Context, y: i32, slider: Slider, volume: Option<&Volume>) -> cairo::Result<()> {
  let x = slider.start();
  let width = SLIDER_END - x;
  fill_round(cr, (x, y, width, 8), 4.0, 0x45475a, 1.0)?;
  if let Some(volume) = volume {
    let length = width * i32::from(volume.percent.min(100)) / 100;
    color(cr, if volume.muted { 0x6c7086 } else { ACCENT }, 1.0);
    cr.rectangle(f64::from(x), f64::from(y + 2), f64::from(length), 4.0);
    cr.fill()?;
    color(cr, TEXT, 1.0);
    let value = if volume.muted {
      "Muted".into()
    } else {
      format!("{}%", volume.percent)
    };
    label(cr, &value, (SLIDER_END + 3, y - 3, 37), 11, Normal, Right);
  }
  Ok(())
}

pub fn image(art: Art) -> Option<ImageSurface> {
  ImageSurface::create_for_data(
    art.data,
    Format::ARgb32,
    art.width,
    art.height,
    art.width * 4,
  )
  .ok()
}

pub(crate) fn color(cr: &Context, rgb: u32, alpha: f64) {
  cr.set_source_rgba(
    f64::from(rgb >> 16 & 255) / 255.0,
    f64::from(rgb >> 8 & 255) / 255.0,
    f64::from(rgb & 255) / 255.0,
    alpha,
  );
}

pub(crate) fn round(cr: &Context, x: i32, y: i32, w: i32, h: i32, radius: f64) {
  let (x, y, w, h) = (f64::from(x), f64::from(y), f64::from(w), f64::from(h));
  let half_pi = FRAC_PI_2;
  cr.new_sub_path();
  cr.arc(x + w - radius, y + radius, radius, -half_pi, 0.0);
  cr.arc(x + w - radius, y + h - radius, radius, 0.0, half_pi);
  cr.arc(x + radius, y + h - radius, radius, half_pi, 2.0 * half_pi);
  cr.arc(x + radius, y + radius, radius, 2.0 * half_pi, 3.0 * half_pi);
  cr.close_path();
}

/// Clips to the rectangle at `x`, `y` sized `w` by `h`.
fn clip(cr: &Context, (x, y, w, h): (i32, i32, i32, i32)) {
  cr.rectangle(f64::from(x), f64::from(y), f64::from(w), f64::from(h));
  cr.clip();
}

pub(crate) fn fill_round(
  cr: &Context,
  (x, y, w, h): (i32, i32, i32, i32),
  radius: f64,
  rgb: u32,
  alpha: f64,
) -> cairo::Result<()> {
  round(cr, x, y, w, h, radius);
  color(cr, rgb, alpha);
  cr.fill()
}

pub(crate) fn text_layout(cr: &Context, text: &str, size: i32, weight: Weight) -> pango::Layout {
  let layout = pangocairo::functions::create_layout(cr);
  let mut font = FontDescription::new();
  font.set_family("sans-serif");
  font.set_absolute_size(f64::from(size * SCALE));
  font.set_weight(weight);
  layout.set_font_description(Some(&font));
  layout.set_text(text);
  layout.set_single_paragraph_mode(true);
  layout
}

#[derive(Eq, Hash, PartialEq)]
struct LabelKey {
  text: String,
  size: i32,
  weight: Weight,
  width: i32,
  align: Alignment,
  scale: u64,
  lines: i32,
}

thread_local! {
  static LABEL_LAYOUTS: RefCell<HashMap<LabelKey, pango::Layout>> = RefCell::default();
}

pub(crate) fn label(
  cr: &Context,
  text: &str,
  rect: (i32, i32, i32),
  size: i32,
  weight: Weight,
  align: Alignment,
) {
  label_lines(cr, text, rect, size, weight, align, 1);
}

/// Paints a one-line label vertically centered in the `height` below `y`.
fn label_middle(
  cr: &Context,
  text: &str,
  (x, y, width, height): (i32, i32, i32, i32),
  size: i32,
  weight: Weight,
  align: Alignment,
) {
  let text_height = label_layout(cr, text, width, size, weight, align, 1)
    .pixel_size()
    .1;
  let y = y + (height - text_height) / 2;
  label(cr, text, (x, y, width), size, weight, align);
}

pub(crate) fn label_lines(
  cr: &Context,
  text: &str,
  (x, y, width): (i32, i32, i32),
  size: i32,
  weight: Weight,
  align: Alignment,
  lines: i32,
) {
  let layout = label_layout(cr, text, width, size, weight, align, lines);
  let mut x = f64::from(x);
  if width == 0 {
    x -= f64::from(layout.pixel_size().0) / 2.0;
  }
  cr.move_to(x, f64::from(y));
  pangocairo::functions::show_layout(cr, &layout);
}

/// A label's layout, ellipsized to `width` unless it is zero, and cached unless its text is long.
fn label_layout(
  cr: &Context,
  text: &str,
  width: i32,
  size: i32,
  weight: Weight,
  align: Alignment,
  lines: i32,
) -> pango::Layout {
  let create = || {
    let layout = text_layout(cr, text, size, weight);
    if width != 0 {
      layout.set_width(width * SCALE);
      layout.set_ellipsize(EllipsizeMode::End);
      layout.set_alignment(align);
      if lines > 1 {
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_height(-lines);
      }
    }
    layout
  };
  if text.len() > 1024 {
    return create();
  }
  // Lintel paints with a uniform output scale and optional translation.
  let key = LabelKey {
    text: text.into(),
    size,
    weight,
    width,
    align,
    scale: cr.matrix().xx().to_bits(),
    lines,
  };
  LABEL_LAYOUTS.with_borrow_mut(|layouts| {
    if layouts.len() == 256 && !layouts.contains_key(&key) {
      layouts.clear();
    }
    layouts.entry(key).or_insert_with(create).clone()
  })
}

pub(crate) fn picture(
  cr: &Context,
  picture: Option<&ImageSurface>,
  x: i32,
  y: i32,
  size: i32,
  symbol: &str,
) -> cairo::Result<()> {
  round(cr, x, y, size, size, 6.0);
  cr.save()?;
  cr.clip();
  if let Some(img) = picture {
    let scale = f64::from(size) / f64::from(img.width().min(img.height()));
    cr.translate(
      f64::from(x) + (f64::from(size) - f64::from(img.width()) * scale) / 2.0,
      f64::from(y) + (f64::from(size) - f64::from(img.height()) * scale) / 2.0,
    );
    cr.scale(scale, scale);
    cr.set_source_surface(img, 0.0, 0.0)?;
    cr.paint()?;
  } else {
    color(cr, 0x313244, 1.0);
    cr.paint()?;
    color(cr, DIM, 1.0);
    let layout = label_layout(cr, symbol, 0, 15, Normal, Left, 1);
    let (ink, _) = layout.pixel_extents();
    cr.move_to(
      f64::from(x - ink.x()) + f64::from(size - ink.width()) / 2.0,
      f64::from(y - ink.y()) + f64::from(size - ink.height()) / 2.0,
    );
    pangocairo::functions::show_layout(cr, &layout);
  }
  cr.restore()
}

fn inside(pointer: Option<(f64, f64)>, x: i32, y: i32, w: i32, h: i32) -> bool {
  pointer.is_some_and(|(px, py)| {
    (f64::from(x)..f64::from(x + w)).contains(&px) && (f64::from(y)..f64::from(y + h)).contains(&py)
  })
}

fn dismissal(cr: &Context, x: i32, y: i32, hovered: bool) -> cairo::Result<()> {
  if hovered {
    fill_round(
      cr,
      (x, y, POPUP_CLOSE_SIZE, POPUP_CLOSE_SIZE),
      6.0,
      ERROR,
      0.20,
    )?;
    color(cr, ERROR, 1.0);
  } else {
    color(cr, DIM, 0.75);
  }
  let x = f64::from(x + POPUP_CLOSE_SIZE / 2);
  let y = f64::from(y + POPUP_CLOSE_SIZE / 2);
  cr.save()?;
  cr.set_line_width(1.5);
  cr.set_line_cap(cairo::LineCap::Round);
  cr.move_to(x - 4.0, y - 4.0);
  cr.line_to(x + 4.0, y + 4.0);
  cr.move_to(x - 4.0, y + 4.0);
  cr.line_to(x + 4.0, y - 4.0);
  cr.stroke()?;
  cr.restore()
}

fn clock_text(seconds: f64) -> String {
  let seconds = seconds as u64;
  if seconds >= 3600 {
    format!(
      "{}:{:02}:{:02}",
      seconds / 3600,
      seconds / 60 % 60,
      seconds % 60
    )
  } else {
    format!("{}:{:02}", seconds / 60, seconds % 60)
  }
}

fn paint_timeline(cr: &Context, model: &Model) -> cairo::Result<()> {
  let x = PLAYER_X + 8;
  let width = PLAYER_WIDTH - 18;
  let y = PANEL_Y + SEEK_Y + model.player_shift();
  let (position, duration) = if let Some((song, seconds)) = &model.starting_song {
    (*seconds, f64::from(song.seconds))
  } else {
    (model.playback_position(), model.track.duration)
  };
  color(cr, DIM, 1.0);
  label(
    cr,
    &clock_text(position),
    (x, y - 18, width),
    11,
    Normal,
    Left,
  );
  label(
    cr,
    &clock_text(duration),
    (x, y - 18, width),
    11,
    Normal,
    Right,
  );
  fill_round(cr, (x, y, width, 4), 2.0, 0x45475a, 1.0)?;
  if duration > 0.0 {
    let filled = (f64::from(width) * (position / duration).clamp(0.0, 1.0)).round() as i32;
    if filled > 0 {
      let hovered = model.hovering((x, y - 7, width, 18));
      let radius = 2.0_f64.min(f64::from(filled) / 2.0);
      let alpha = if hovered { 1.0 } else { 0.85 };
      fill_round(cr, (x, y, filled, 4), radius, model.music_accent(), alpha)?;
      if hovered || model.seek_preview.is_some() {
        color(cr, model.music_accent(), 1.);
        cr.arc(f64::from(x + filled), f64::from(y + 2), 5., 0., TAU);
        cr.fill()?;
      }
    }
  }
  Ok(())
}

fn transport(cr: &Context, model: &Model) -> cairo::Result<()> {
  let track = &model.track;
  let top = PANEL_Y + TRANSPORT_Y + model.player_shift();
  for index in 0..3 {
    let x = TRANSPORT_X + index * BUTTON_WIDTH;
    let hover = model.hovering((x, top - 6, BUTTON_WIDTH, 42));
    if index == 1 {
      let radius = if hover { 21. } else { 19. };
      color(
        cr,
        model.music_accent(),
        if track.has_track() { 1. } else { 0.26 },
      );
      cr.arc(f64::from(x + BUTTON_WIDTH / 2), 20., radius, 0., TAU);
      cr.fill()?;
    } else if track.has_track() && hover {
      fill_round(
        cr,
        (x + 2, 6, BUTTON_WIDTH - 4, 28),
        6.0,
        model.music_accent(),
        0.20,
      )?;
    }
  }
  for index in 0..3 {
    color(
      cr,
      if index == 1 { 0x181825 } else { TEXT },
      if track.has_track() { 1.0 } else { 0.4 },
    );
    let x = f64::from(TRANSPORT_X + BUTTON_WIDTH / 2 + index * BUTTON_WIDTH);
    cr.save()?;
    cr.translate(x, 20.);
    let scale = if index == 1 { 1.45 } else { 1.2 };
    cr.scale(scale, scale);
    cr.translate(-x, -20.);
    if index == 1 && track.playing {
      cr.rectangle(x - 4.0, 15.0, 3.0, 10.0);
      cr.rectangle(x + 1.0, 15.0, 3.0, 10.0);
    } else {
      let direction = if index == 0 { -1.0 } else { 1.0 };
      cr.move_to(x - direction * 4.0, 15.0);
      cr.line_to(x + direction * 4.0, 20.0);
      cr.line_to(x - direction * 4.0, 25.0);
      cr.close_path();
      if index != 1 {
        cr.rectangle(x + direction * 5.0 - 0.75, 15.0, 1.5, 10.0);
      }
    }
    cr.fill()?;
    cr.restore()?;
  }
  // The small buttons share the transport icons' center line.
  let small = |x| (x, top + 1, TAB_WIDTH, 28);
  if model.can_remove_song() && model.hovering(small(PLAYER_REMOVE_X)) {
    fill_round(cr, (PLAYER_REMOVE_X, 6, TAB_WIDTH, 28), 6.0, ERROR, 0.20)?;
  }
  if model.hovering(small(REPEAT_X)) {
    fill_round(
      cr,
      (REPEAT_X, 6, TAB_WIDTH, 28),
      6.0,
      model.music_accent(),
      0.16,
    )?;
  }
  color(
    cr,
    if track.repeat == 0 {
      DIM
    } else {
      model.music_accent()
    },
    1.0,
  );
  repeat_symbol(
    cr,
    f64::from(REPEAT_X + TAB_WIDTH / 2),
    20.0,
    track.repeat == 2,
  )?;
  if model.can_remove_song() {
    let trash = f64::from(PLAYER_REMOVE_X + TAB_WIDTH / 2);
    color(cr, ERROR, 1.);
    cr.set_line_width(1.5);
    cr.move_to(trash - 6.0, 16.0);
    cr.line_to(trash + 6.0, 16.0);
    cr.move_to(trash - 2.0, 14.0);
    cr.line_to(trash + 2.0, 14.0);
    cr.move_to(trash - 4.5, 18.0);
    cr.line_to(trash - 3.5, 25.0);
    cr.line_to(trash + 3.5, 25.0);
    cr.line_to(trash + 4.5, 18.0);
    cr.stroke()?;
  }
  if !model.playlist_busy && model.hovering(small(PLAYER_SIGN_OUT_X)) {
    fill_round(
      cr,
      (PLAYER_SIGN_OUT_X, 6, TAB_WIDTH, 28),
      6.0,
      model.music_accent(),
      0.16,
    )?;
  }
  color(cr, DIM, if model.playlist_busy { 0.5 } else { 1.0 });
  if model.signed_in {
    sign_out_symbol(cr, f64::from(PLAYER_SIGN_OUT_X + TAB_WIDTH / 2), 20.0)?;
  } else {
    label(
      cr,
      "Sign in",
      (PLAYER_SIGN_OUT_X, 10, 54),
      12,
      Semibold,
      Left,
    );
  }

  Ok(())
}

/// Fades content into both ends of `first..last` over `size` pixels. Each end strengthens as up to
/// `size` pixels of content hide past it, so fades ease in with scrolling instead of popping on.
pub(crate) fn edge_mask(
  first: f64,
  last: f64,
  leading: f64,
  trailing: f64,
  size: f64,
  horizontal: bool,
) -> cairo::LinearGradient {
  let mask = if horizontal {
    cairo::LinearGradient::new(first, 0.0, last, 0.0)
  } else {
    cairo::LinearGradient::new(0.0, first, 0.0, last)
  };
  let length = last - first;
  if !length.is_finite() || length <= 0.0 || !size.is_finite() || size <= 0.0 {
    mask.add_color_stop_rgba(0.0, 0.0, 0.0, 0.0, 1.0);
    return mask;
  }
  let span = (size / length).min(0.5);
  for (hidden, edge, inward) in [(leading, 0.0, span), (trailing, 1.0, -span)] {
    let strength = if hidden.is_nan() {
      0.0
    } else {
      (hidden / size).clamp(0.0, 1.0)
    };
    // A quadratic ease meets the content flat, leaving no visible band where the fade ends.
    for step in 0..=4 {
      let t = f64::from(step) / 4.0;
      let alpha = 1.0 - strength * (1.0 - t) * (1.0 - t);
      mask.add_color_stop_rgba(edge + inward * t, 0.0, 0.0, 0.0, alpha);
    }
  }
  mask
}

fn marquee(
  cr: &Context,
  text: &str,
  rect: (i32, i32, i32),
  size: i32,
  weight: Weight,
  centered: bool,
  started: Option<Instant>,
) -> cairo::Result<bool> {
  let (x, y, width) = rect;
  let layout = label_layout(cr, text, 0, size, weight, Left, 1);
  let (measured, height) = layout.pixel_size();
  if measured <= width {
    let x = if centered {
      x + (width - measured) / 2
    } else {
      x
    };
    cr.move_to(f64::from(x), f64::from(y));
    pangocairo::functions::show_layout(cr, &layout);
    return Ok(false);
  }
  if started.is_none() {
    label(
      cr,
      text,
      rect,
      size,
      weight,
      if centered { Center } else { Left },
    );
    return Ok(false);
  }
  let period = f64::from(measured + 36);
  let offset = started.map_or(0.0, |time| {
    let phase = time.elapsed().as_secs_f64() % (1.0 + period / 42.0);
    ((phase - 1.0) * 42.0).max(0.0)
  });
  cr.save()?;
  clip(cr, (x, y, width, height + 2));
  cr.push_group();
  cr.move_to(f64::from(x) - offset, f64::from(y));
  pangocairo::functions::show_layout(cr, &layout);
  if offset + f64::from(width) > period {
    cr.move_to(f64::from(x) + period - offset, f64::from(y));
    pangocairo::functions::show_layout(cr, &layout);
  }
  cr.pop_group_to_source()?;
  cr.mask(edge_mask(
    f64::from(x),
    f64::from(x + width),
    offset,
    f64::INFINITY,
    16.0,
    true,
  ))?;
  cr.restore()?;
  Ok(started.is_some())
}

/// A music list row's highlight.
fn row_rect(y: i32) -> (i32, i32, i32, i32) {
  (
    MUSIC_LEFT - ROW_INSET,
    y,
    PLAYER_X - 8 - MUSIC_LEFT + ROW_INSET,
    LIST_ROW - 4,
  )
}

const ROW_RADIUS: f64 = 6.0 + ROW_INSET as f64;

fn row_cover(cr: &Context, model: &Model, art: &str, y: i32) -> cairo::Result<()> {
  let cover = model.small_covers.get(art).and_then(Option::as_ref);
  picture(cr, cover, MUSIC_LEFT, y + ROW_INSET, ROW_COVER, "♪")
}

fn row_title(
  cr: &Context,
  model: &Model,
  title: &str,
  rect: (i32, i32, i32),
  row_top: i32,
  weight: Weight,
) -> cairo::Result<()> {
  let hovered = model.hovering((MUSIC_LEFT - 4, row_top, PLAYER_X - MUSIC_LEFT, LIST_ROW));
  let started = hovered.then(|| {
    let key = (row_top - LIST_Y).max(0) as usize;
    let start = model
      .row_scroll
      .get()
      .filter(|(row, _)| *row == key)
      .map_or_else(Instant::now, |(_, start)| start);
    model.row_scroll.set(Some((key, start)));
    start
  });
  if marquee(cr, title, rect, 14, weight, false, started)? {
    model.row_animating.set(true);
  }
  Ok(())
}

fn player_title_bounds(model: &Model) -> (i32, i32, i32, i32) {
  if model.lyrics_view() {
    (
      MUSIC_LEFT + 72,
      LYRICS_FOOTER_Y + 17,
      PLAYER_X - MUSIC_LEFT - 86,
      23,
    )
  } else {
    (
      PLAYER_X + 12,
      PLAYER_TITLE_Y,
      PLAYER_WIDTH - 24,
      PLAYER_ARTIST_Y - PLAYER_TITLE_Y,
    )
  }
}

fn player_title(cr: &Context, model: &Model) -> cairo::Result<()> {
  let title = model
    .starting_song
    .as_ref()
    .map_or(model.track.title.as_str(), |(song, _)| song.title.as_str());
  let (x, y, width, height) = player_title_bounds(model);
  cr.save()?;
  clip(cr, (x, y, width, height));
  let start = model
    .hovering((x, y, width, height))
    .then(|| model.title_scroll.get().unwrap_or_else(Instant::now));
  model.title_scroll.set(start);
  color(cr, TEXT, 1.0);
  model.title_animating.set(marquee(
    cr,
    if title.is_empty() {
      "Nothing playing"
    } else {
      title
    },
    (x, y, width),
    if model.lyrics_view() { 15 } else { 17 },
    Bold,
    !model.lyrics_view(),
    start,
  )?);
  cr.restore()
}

pub(crate) fn search_symbol(cr: &Context, x: i32, y: i32) -> cairo::Result<()> {
  let (x, y) = (f64::from(x), f64::from(y));
  cr.set_line_width(1.45);
  cr.new_sub_path();
  cr.arc(x - 1.5, y - 1.5, 4.4, 0.0, TAU);
  cr.move_to(x + 2.0, y + 2.0);
  cr.line_to(x + 6.5, y + 6.5);
  cr.stroke()
}

fn identify_symbol(cr: &Context, x: i32, y: i32) -> cairo::Result<()> {
  let (x, y) = (f64::from(x), f64::from(y));
  cr.set_line_width(1.6);
  for (offset, height) in [(-6.0, 2.0), (-2.0, 6.5), (2.0, 4.0), (6.0, 1.5)] {
    cr.move_to(x + offset, y - height);
    cr.line_to(x + offset, y + height);
  }
  cr.stroke()
}

fn paint_search_field(cr: &Context, model: &Model) -> cairo::Result<()> {
  let left = MUSIC_LEFT;
  let width = PLAYER_X - left - 8;
  fill_round(cr, (left - 3, LIST_Y, width + 3, 30), 6.0, 0x313244, 1.0)?;
  color(cr, DIM, 1.0);
  search_symbol(cr, left + 7, LIST_Y + 15)?;
  let button = (IDENTIFY_X + 3, LIST_Y + 3, 24, 24);
  if model.identifying || model.hovering(button) {
    let alpha = if model.identifying { 0.26 } else { 0.16 };
    fill_round(cr, button, 5.0, model.music_accent(), alpha)?;
  }
  color(
    cr,
    if model.identifying {
      model.music_accent()
    } else {
      TEXT
    },
    1.0,
  );
  identify_symbol(cr, IDENTIFY_X + 15, LIST_Y + 15)?;
  let query = if !model.search_query.is_empty() {
    &model.search_query
  } else if model.identifying {
    "Listening…"
  } else {
    "Search songs, artists, albums and playlists"
  };
  let layout = text_layout(cr, query, 12, Normal);
  let x = f64::from(left + 22);
  let y = f64::from(LIST_Y + 6);
  let field_width = f64::from(IDENTIFY_X - 6) - x;
  let (caret, _) = layout.cursor_pos(model.search_cursor as i32);
  let caret_x = f64::from(caret.x()) / f64::from(SCALE);
  let scroll = (caret_x - field_width + 2.0).max(0.0);
  cr.save()?;
  cr.rectangle(x, y, field_width, 20.0);
  cr.clip();
  color(
    cr,
    if model.search_query.is_empty() {
      DIM
    } else {
      TEXT
    },
    1.0,
  );
  cr.move_to(x - scroll, y);
  pangocairo::functions::show_layout(cr, &layout);
  if model.search_cursor_visible {
    color(cr, ACCENT, 1.0);
    cr.rectangle(x + caret_x - scroll, y + 1.0, 1.0, 15.0);
    cr.fill()?;
  }
  cr.restore()
}

fn paint_music_library(cr: &Context, model: &Model) -> cairo::Result<()> {
  let left = MUSIC_LEFT;
  let width = PLAYER_X - left - 8;
  let tab = |x: i32, width: i32, active: bool| {
    let hovered = model.hovering((x, TAB_Y, width, MUSIC_TAB_HEIGHT));
    if hovered {
      fill_round(
        cr,
        (x + 2, TAB_Y, width - 4, MUSIC_TAB_HEIGHT),
        9.,
        model.music_accent(),
        0.09,
      )?;
    }
    if active {
      fill_round(
        cr,
        (x + width / 4, TAB_Y + MUSIC_TAB_HEIGHT - 1, width / 2, 3),
        1.5,
        model.music_accent(),
        1.,
      )?;
    }
    color(
      cr,
      if active {
        model.music_accent()
      } else if hovered {
        TEXT
      } else {
        DIM
      },
      1.0,
    );
    Ok::<_, cairo::Error>(())
  };
  for (index, (music_tab, name)) in MUSIC_TABS.into_iter().enumerate() {
    let x = TAB_START + index as i32 * MUSIC_TAB_WIDTH;
    tab(x, MUSIC_TAB_WIDTH, model.active_music_tab() == music_tab)?;
    label(
      cr,
      name,
      (x + 4, TAB_Y + 5, MUSIC_TAB_WIDTH - 8),
      14,
      Semibold,
      Center,
    );
  }
  if model.lyrics_view() {
    if model.lyrics_scrolled && model.lyric_marker().is_some() {
      let rect = (FOLLOW_X, TAB_Y, FOLLOW_WIDTH, MUSIC_TAB_HEIGHT);
      let hovered = model.hovering(rect);
      fill_round(
        cr,
        rect,
        7.0,
        model.music_accent(),
        if hovered { 0.24 } else { 0.13 },
      )?;
      color(cr, model.music_accent(), 1.0);
      label(
        cr,
        "Follow",
        (FOLLOW_X, TAB_Y + 7, FOLLOW_WIDTH),
        13,
        Semibold,
        Center,
      );
    }
    return paint_lyrics(cr, model);
  }
  let progress = model.list_progress();
  if progress < 1. {
    cr.save()?;
    clip(
      cr,
      (left - 4, LIST_Y, PLAYER_X - left + 4, TAB_END - LIST_Y),
    );
    cr.push_group();
    cr.translate(0., (8. * (1. - progress).powi(3)).round());
  }
  let bottom = if model.music_tab == MusicTab::Search {
    SEARCH_END
  } else {
    TAB_END
  };
  let max = model.list_max();
  let offset = model.list_offset();
  let fade = max > 0.0;
  let (_, top, _) = model.list_frame();
  let rows_clip = (left - 4, top, PLAYER_X - left + 4, bottom - top);
  model.row_animating.set(false);
  cr.save()?;
  clip(cr, (left - 4, LIST_Y, PLAYER_X - left + 4, bottom - LIST_Y));
  if fade {
    cr.push_group();
  }
  let empty = |text, y, size| {
    color(cr, DIM, 1.0);
    label(cr, text, (left, y + 7, width), size, Normal, Left);
  };
  let search_highlight = |row, y| -> cairo::Result<()> {
    if model.search_row == Some(row) || model.hovering(row_rect(y)) {
      fill_round(cr, row_rect(y), ROW_RADIUS, model.music_accent(), 0.17)?;
    }
    Ok(())
  };
  match model.music_tab {
    MusicTab::Playlists => {
      if model.playlists.is_empty() && !model.playlist_busy {
        empty(
          if model.signed_in {
            "No saved playlists"
          } else {
            "Sign in to see your library"
          },
          LIST_Y,
          12,
        );
      }
      paint_scrolled(
        cr,
        model,
        rows_clip,
        model.playlists.iter(),
        |_, y, list| {
          let selected = model.loading_playlist.as_ref().map_or_else(
            || {
              model
                .selected_playlist
                .as_ref()
                .is_some_and(|active| active.id == list.id)
            },
            |loading| loading == &list.id,
          );
          let hovered = model.hovering(row_rect(y));
          if selected || hovered {
            fill_round(
              cr,
              row_rect(y),
              ROW_RADIUS,
              model.music_accent(),
              if hovered { 0.23 } else { 0.16 },
            )?;
          }
          row_cover(cr, model, &list.art, y)?;
          color(cr, model.music_accent(), 1.);
          if hovered || selected {
            label_middle(
              cr,
              "▶",
              (PLAYER_X - 46, y, 36, LIST_ROW - 4),
              14,
              Semibold,
              Center,
            );
          } else {
            label_middle(
              cr,
              "›",
              (PLAYER_X - 46, y, 36, LIST_ROW - 4),
              19,
              Normal,
              Center,
            );
          }
          color(cr, if selected { model.music_accent() } else { TEXT }, 1.0);
          row_title(
            cr,
            model,
            &list.name,
            (ROW_TEXT_X, y + ROW_SINGLE_Y, PLAYER_X - ROW_TEXT_X - 52),
            y,
            Medium,
          )
        },
      )?;
    }
    MusicTab::Queue => {
      if model.count() == 0 {
        empty("Queue empty", LIST_Y, 12);
      }
      paint_scrolled(
        cr,
        model,
        rows_clip,
        model.queue_songs(),
        |_, y, (index, song)| {
          let dragged = model
            .queue_drag
            .as_ref()
            .is_some_and(|drag| drag.from == index);
          if dragged || index == model.track.queue_index || model.hovering(row_rect(y)) {
            fill_round(
              cr,
              row_rect(y),
              ROW_RADIUS,
              model.music_accent(),
              if dragged { 0.29 } else { 0.17 },
            )?;
          }
          color(cr, model.music_accent(), 1.);
          label_middle(
            cr,
            "…",
            (PLAYER_X - 40, y, 32, LIST_ROW - 4),
            15,
            Semibold,
            Center,
          );
          let text_width = PLAYER_X - ROW_TEXT_X - 104;
          color(cr, DIM, 1.);
          label(
            cr,
            &song.artist,
            (ROW_TEXT_X, y + ROW_DETAIL_Y, text_width),
            12,
            Normal,
            Left,
          );
          if song.seconds > 0 {
            label_middle(
              cr,
              &clock_text(f64::from(song.seconds)),
              (PLAYER_X - 98, y, 53, LIST_ROW - 4),
              12,
              Normal,
              Right,
            );
          }
          row_cover(cr, model, &song.art, y)?;
          color(cr, TEXT, 1.0);
          row_title(
            cr,
            model,
            &song.title,
            (ROW_TEXT_X, y + ROW_TITLE_Y, text_width),
            y,
            Semibold,
          )
        },
      )?;
    }
    MusicTab::Lyrics => unreachable!(),
    MusicTab::Search if let Some(target) = &model.playlist_target => {
      let rect = (left - 4, LIST_Y, width + 4, 32);
      let hovered = model.hovering(rect);
      fill_round(
        cr,
        rect,
        7.0,
        model.music_accent(),
        if hovered { 0.23 } else { 0.14 },
      )?;
      color(cr, TEXT, 1.0);
      label(
        cr,
        "‹   Add to playlist",
        (left + 4, LIST_Y + 1, width - 12),
        13,
        Semibold,
        Left,
      );
      color(cr, DIM, 1.0);
      label(
        cr,
        &target.song.title,
        (left + 20, LIST_Y + 17, width - 27),
        11,
        Normal,
        Left,
      );
      paint_scrolled(
        cr,
        model,
        rows_clip,
        model.playlist_targets(),
        |row, y, list| {
          search_highlight(row, y)?;
          row_cover(cr, model, &list.art, y)?;
          color(cr, TEXT, 1.0);
          label(
            cr,
            &list.name,
            (ROW_TEXT_X, y + ROW_SINGLE_Y, PLAYER_X - ROW_TEXT_X - 8),
            14,
            Normal,
            Left,
          );
          Ok(())
        },
      )?;
      if model.count() == 0 {
        empty("No saved playlists to add to", RESULTS_Y, 14);
      }
    }
    MusicTab::Search => catalog::paint(cr, model, rows_clip)?,
    MusicTab::Sound => paint_sound(cr, model, rows_clip)?,
  }
  if fade {
    cr.pop_group_to_source()?;
    if top != LIST_Y {
      cr.save()?;
      clip(cr, (left - 4, LIST_Y, PLAYER_X - left + 4, top - LIST_Y));
      cr.paint()?;
      cr.restore()?;
    }
    clip(cr, rows_clip);
    cr.mask(edge_mask(
      f64::from(top),
      f64::from(bottom),
      offset,
      max - offset,
      MUSIC_FADE,
      false,
    ))?;
  }
  cr.restore()?;
  if !model.row_animating.get() {
    model.row_scroll.set(None);
  }
  if model.music_tab == MusicTab::Search
    && model.browsing()
    && !model.options_open()
    && model.playlist_target.is_none()
    && model
      .browser
      .rows
      .iter()
      .any(|r| matches!(r, catalog::Row::Song(_)))
  {
    for (x, w) in [(left, 94), (left + 100, 90)] {
      fill_round(
        cr,
        (x, SEARCH_END + 4, w, 30),
        15.,
        model.music_accent(),
        if model.hovering((x, SEARCH_END + 4, w, 30)) {
          0.25
        } else {
          0.12
        },
      )?;
    }
    color(cr, model.music_accent(), 1.);
    label(
      cr,
      "▶  Play all",
      (left, SEARCH_END + 10, 94),
      13,
      Semibold,
      Center,
    );
    label(
      cr,
      "Shuffle",
      (left + 100, SEARCH_END + 10, 90),
      13,
      Semibold,
      Center,
    );
  } else if model.music_tab == MusicTab::Search
    && model.playlist_target.is_none()
    && let Some(feedback) = model.add_feedback.as_deref().or_else(|| {
      model
        .search_row
        .map(|_| "↑↓ Select   Enter Play   Ctrl+Enter Add")
    })
  {
    color(cr, model.music_accent(), 1.0);
    label(
      cr,
      feedback,
      (left, SEARCH_END + 4, width),
      12,
      Semibold,
      Left,
    );
  }
  if progress < 1. {
    cr.pop_group_to_source()?;
    cr.paint_with_alpha(1. - 0.55 * (1. - progress).powi(2))?;
    cr.restore()?;
  }
  Ok(())
}

thread_local! {
  static LYRIC_LAYOUTS: RefCell<HashMap<(String, u64), pango::Layout>> = RefCell::default();
}

fn lyric_layout(cr: &Context, text: &str) -> pango::Layout {
  LYRIC_LAYOUTS.with_borrow_mut(|cache| {
    let key = (text.to_owned(), cr.matrix().xx().to_bits());
    if let Some(layout) = cache.get(&key) {
      return layout.clone();
    }
    if cache.len() >= 24 {
      cache.clear();
    }
    let layout = new_lyric_layout(cr, text);
    cache.insert(key, layout.clone());
    layout
  })
}

/// A lyric line layout outside the cache, for measuring every line without evicting shown ones.
fn new_lyric_layout(cr: &Context, text: &str) -> pango::Layout {
  let layout = text_layout(cr, text, 29, Semibold);
  layout.set_width(LYRICS_WIDTH * SCALE);
  layout.set_alignment(Center);
  layout.set_wrap(pango::WrapMode::WordChar);
  layout
}

fn paint_music_note(cr: &Context, x: f64, y: f64, size: f64) -> cairo::Result<()> {
  cr.save()?;
  cr.translate(x, y);
  cr.scale(size / 24.0, size / 24.0);
  cr.translate(-12.0, -12.0);
  cr.set_line_width(1.5);
  cr.set_line_cap(cairo::LineCap::Round);
  cr.set_line_join(cairo::LineJoin::Round);
  // Sonora's Iconoir music-2.svg:
  // M12 16v3a2 2 0 0 1-2 2H9a2 2 0 0 1-2-2v-1a2 2 0 0 1 2-2zm0 0V8m0 0V4l5-1v4z
  cr.move_to(12.0, 16.0);
  cr.line_to(12.0, 19.0);
  cr.arc(10.0, 19.0, 2.0, 0.0, FRAC_PI_2);
  cr.line_to(9.0, 21.0);
  cr.arc(9.0, 19.0, 2.0, FRAC_PI_2, PI);
  cr.line_to(7.0, 18.0);
  cr.arc(9.0, 18.0, 2.0, PI, 1.5 * PI);
  cr.close_path();
  cr.move_to(12.0, 16.0);
  cr.line_to(12.0, 8.0);
  cr.move_to(12.0, 8.0);
  cr.line_to(12.0, 4.0);
  cr.line_to(17.0, 3.0);
  cr.line_to(17.0, 7.0);
  cr.close_path();
  cr.stroke()?;
  cr.restore()
}

fn blend_color(from: u32, to: u32, t: f64) -> (f64, f64, f64) {
  let mix = |shift: u32| {
    let a = f64::from((from >> shift) & 0xff) / 255.0;
    let b = f64::from((to >> shift) & 0xff) / 255.0;
    a + (b - a) * t
  };
  (mix(16), mix(8), mix(0))
}

fn paint_lyrics(cr: &Context, model: &Model) -> cairo::Result<()> {
  let mut hits = model.lyric_hits.borrow_mut();
  hits.clear();
  if let Some(status) = &model.lyrics_status {
    let center_y = LYRICS_TOP + (LYRICS_BOTTOM - LYRICS_TOP) / 2;
    let y = if model.lyrics.instrumental {
      color(cr, model.music_accent(), 0.85);
      let x = f64::from(LYRICS_LEFT + LYRICS_WIDTH / 2);
      paint_music_note(cr, x, f64::from(center_y - 26), 44.0)?;
      center_y + 8
    } else {
      center_y - 14
    };
    color(cr, DIM, 1.0);
    label(
      cr,
      status,
      (LYRICS_LEFT, y, LYRICS_WIDTH),
      19,
      Normal,
      Center,
    );
    return Ok(());
  }
  let rows = lyric_rows(&model.lyrics.lines);
  let marker = model.lyric_marker();
  let current = marker.map(|marker| marker.row);
  let follow = current.is_some() && !model.lyrics_scrolled;
  let heights = {
    let scale = cr.matrix().xx().to_bits();
    let mut cache = model.lyric_heights.borrow_mut();
    if cache.0 != scale || cache.1.len() != rows.len() {
      let heights = rows
        .iter()
        .map(|row| match *row {
          LyricRow::Break { .. } => LYRICS_BREAK_HEIGHT,
          LyricRow::Line(index) => {
            new_lyric_layout(cr, &model.lyrics.lines[index].text)
              .pixel_size()
              .1
              + 20
          }
        })
        .collect();
      *cache = (scale, heights);
    }
    cache.1.clone()
  };
  let offset = crate::scroll::snap(model.lyrics_offset(), cr.matrix().yy());
  let mut y = f64::from(LYRICS_TOP) - offset;
  let elapsed = model.playback_position();
  cr.save()?;
  clip(
    cr,
    (
      LYRICS_LEFT,
      LYRICS_TOP,
      LYRICS_WIDTH,
      LYRICS_BOTTOM - LYRICS_TOP,
    ),
  );
  cr.push_group();
  let below = f64::from(heights.iter().sum::<i32>() - (LYRICS_BOTTOM - LYRICS_TOP)) - offset;
  for ((row_index, row), height) in rows.iter().copied().enumerate().zip(heights) {
    if y >= f64::from(LYRICS_BOTTOM) {
      break;
    }
    if y + f64::from(height) <= f64::from(LYRICS_TOP) {
      y += f64::from(height);
      continue;
    }
    let active = marker.filter(|marker| marker.row == row_index);
    // The row's visible top and bottom.
    let top = (y.floor() as i32).max(LYRICS_TOP);
    let bottom = ((y + f64::from(height)).ceil() as i32).min(LYRICS_BOTTOM);
    let hovered =
      current.is_some() && model.hovering((LYRICS_LEFT, top, LYRICS_WIDTH, bottom - top));
    match row {
      LyricRow::Break { end, .. } => {
        let center_x = f64::from(LYRICS_LEFT + LYRICS_WIDTH / 2);
        let center_y = y + 17.0;
        let past = elapsed >= end;
        let progress = active
          .map(|marker| f64::from(marker.break_progress) / 48.0)
          .unwrap_or(0.0);
        let accent = model.music_accent();
        for note in 0..3 {
          let note_x = center_x + f64::from(note - 1) * 28.0;
          if active.is_some() {
            let note_progress = (progress * 3.0 - f64::from(note)).clamp(0.0, 1.0);
            let (r, g, b) = blend_color(TEXT, accent, note_progress);
            let alpha = 0.45 + 0.55 * note_progress;
            cr.set_source_rgba(r, g, b, alpha);
            paint_music_note(cr, note_x, center_y, 30.0 + 2.5 * note_progress)?;
          } else {
            let alpha = if hovered || !follow {
              0.9
            } else if past {
              0.32
            } else {
              0.48
            };
            color(cr, TEXT, alpha);
            paint_music_note(cr, note_x, center_y, 30.0)?;
          }
        }
      }
      LyricRow::Line(index) => {
        let line = &model.lyrics.lines[index];
        let layout = lyric_layout(cr, &line.text);
        let attrs = active
          .filter(|marker| marker.singing && marker.word_end > 0)
          .map(|marker| {
            let end = marker.word_end;
            let progress = marker.word_progress;
            let attrs = pango::AttrList::new();
            let previous = line
              .words
              .iter()
              .take_while(|word| word.end_byte < end)
              .last()
              .map_or(0, |word| word.end_byte);
            let mut sung = pango::AttrColor::new_foreground(0xffff, 0xf9f9, 0xf8f8);
            sung.set_end_index(previous);
            attrs.insert(sung);
            let tint = |from: u16, to: u16| {
              from + ((u32::from(to - from) * u32::from(progress)) / 16) as u16
            };
            let mut word = pango::AttrColor::new_foreground(
              tint(0xacac, 0xffff),
              tint(0xaaaa, 0xf9f9),
              tint(0xc0c0, 0xf8f8),
            );
            word.set_start_index(previous);
            word.set_end_index(end);
            attrs.insert(word);
            attrs
          });
        layout.set_attributes(attrs.as_ref());
        let (ink, alpha) = if active.is_some() {
          (
            if line.words.is_empty() || active.is_some_and(|marker| !marker.singing) {
              0xfff9f8
            } else {
              0xacaac0
            },
            1.0,
          )
        } else if hovered || !follow {
          (TEXT, 1.0)
        } else if current.is_some_and(|current| row_index < current) {
          (TEXT, 0.40)
        } else {
          let distance = current.unwrap_or(row_index).abs_diff(row_index).min(5) as f64;
          (TEXT, (0.62 - distance * 0.04).max(0.38))
        };
        color(cr, ink, alpha);
        cr.move_to(f64::from(LYRICS_LEFT), y);
        pangocairo::functions::show_layout(cr, &layout);
      }
    }
    if let Some(start) = row.start(&model.lyrics.lines)
      && bottom > LYRICS_TOP
    {
      hits.push((top, bottom, start, row_index));
    }
    y += f64::from(height);
  }
  cr.pop_group_to_source()?;
  cr.mask(edge_mask(
    f64::from(LYRICS_TOP),
    f64::from(LYRICS_BOTTOM),
    offset,
    below,
    MUSIC_FADE,
    false,
  ))?;
  cr.restore()?;
  Ok(())
}

fn paint_speaker(cr: &Context, x: f64, y: f64) -> cairo::Result<()> {
  cr.set_line_width(1.4);
  cr.move_to(x - 7.0, y - 3.0);
  cr.line_to(x - 3.0, y - 3.0);
  cr.line_to(x + 1.0, y - 7.0);
  cr.line_to(x + 1.0, y + 7.0);
  cr.line_to(x - 3.0, y + 3.0);
  cr.line_to(x - 7.0, y + 3.0);
  cr.close_path();
  cr.fill()?;
  cr.arc(x + 1.0, y, 6.0, -0.7, 0.7);
  cr.stroke()
}

fn paint_audio_device(cr: &Context, x: f64, y: f64, device: Device) -> cairo::Result<()> {
  cr.set_line_width(1.4);
  if device == Device::Input {
    round(cr, x as i32 - 3, y as i32 - 7, 6, 10, 3.0);
    cr.stroke()?;
    cr.arc(x, y + 1.0, 5.0, 0.0, PI);
    cr.move_to(x, y + 6.0);
    cr.rel_line_to(0.0, 3.0);
    cr.stroke()
  } else {
    cr.new_sub_path();
    cr.arc(x, y, 6.0, PI, TAU);
    cr.stroke()?;
    round(cr, x as i32 - 7, y as i32 - 1, 4, 7, 1.5);
    round(cr, x as i32 + 3, y as i32 - 1, 4, 7, 1.5);
    cr.fill()
  }
}

fn paint_audio_button(
  cr: &Context,
  model: &Model,
  index: usize,
  device: Device,
  ink: u32,
  slash: Option<f64>,
) -> cairo::Result<()> {
  let center = audio_slider_y(index) + 3;
  let hovered = model.audio_hover[index].opacity();
  fill_round(
    cr,
    (
      AUDIO_BUTTON_X,
      center - AUDIO_BUTTON_SIZE / 2,
      AUDIO_BUTTON_SIZE,
      AUDIO_BUTTON_SIZE,
    ),
    6.0,
    ink,
    0.16 * hovered,
  )?;
  color(cr, ink, 0.82 + 0.18 * hovered);
  let (x, center) = (
    f64::from(AUDIO_BUTTON_X + AUDIO_BUTTON_SIZE / 2),
    f64::from(center),
  );
  paint_audio_device(cr, x, center, device)?;
  if let Some(radius) = slash {
    cr.set_line_width(1.5);
    cr.move_to(x - radius, center + radius);
    cr.line_to(x + radius, center - radius);
    cr.stroke()?;
  }
  Ok(())
}

fn paint_music_gain(cr: &Context, model: &Model, channel: MusicChannel) -> cairo::Result<()> {
  let index = channel as usize + 2;
  let level = model.music_slider(channel);
  let send = channel == MusicChannel::Send;
  let muted = level.is_some_and(|(_, volume)| volume.muted);
  // The send only reaches the mic while it is switched on.
  let off = send && !model.mic_route;
  if off {
    cr.push_group();
  }
  let device = if send { Device::Input } else { Device::Output };
  let ink = if muted { ERROR } else { TEXT };
  paint_audio_button(cr, model, index, device, ink, muted.then_some(8.0))?;
  if let Some((slider, volume)) = level {
    let volume = model.volume(slider, Some(volume));
    draw_volume(cr, audio_slider_y(index), slider, volume.as_ref())?;
  }
  if off {
    cr.pop_group_to_source()?;
    cr.paint_with_alpha(0.45)?;
  }
  Ok(())
}

/// Paints a sound section heading with an optional status and labeled switch.
fn paint_sound_heading(
  cr: &Context,
  model: &Model,
  y: i32,
  title: &str,
  status: Option<(&str, u32)>,
  toggle: Option<(&str, bool, u32)>,
) -> cairo::Result<()> {
  color(cr, DIM, 1.0);
  label_middle(
    cr,
    title,
    (MUSIC_LEFT, y, 100, SOUND_HEADING),
    12,
    Semibold,
    Left,
  );
  if let Some((status, ink)) = status {
    color(cr, ink, 1.0);
    label_middle(
      cr,
      status,
      (
        MUSIC_LEFT + 96,
        y,
        SOUND_TOGGLE_X - MUSIC_LEFT - 104,
        SOUND_HEADING,
      ),
      11,
      Normal,
      Right,
    );
  }
  let Some((name, on, ink)) = toggle else {
    return Ok(());
  };
  let hovered = sound_toggle_hit(model.bar_pointer, y);
  color(cr, if on || hovered { TEXT } else { DIM }, 1.0);
  label_middle(
    cr,
    name,
    (
      SOUND_TOGGLE_X,
      y,
      AUDIO_RIGHT - SOUND_TOGGLE_X - 38,
      SOUND_HEADING,
    ),
    12,
    Normal,
    Right,
  );
  let (x, top) = (AUDIO_RIGHT - 30, y + (SOUND_HEADING - 16) / 2);
  fill_round(
    cr,
    (x, top, 30, 16),
    8.0,
    if on { ink } else { 0x45475a },
    if hovered && !on { 0.75 } else { 1.0 },
  )?;
  color(cr, if on { 0x181825 } else { TEXT }, 1.0);
  cr.arc(
    f64::from(x + if on { 22 } else { 8 }),
    f64::from(top + 8),
    5.0,
    0.0,
    TAU,
  );
  cr.fill()
}

fn paint_sound(cr: &Context, model: &Model, clip: (i32, i32, i32, i32)) -> cairo::Result<()> {
  paint_sound_heading(
    cr,
    model,
    SOUND_DEVICES_Y,
    "Devices",
    model.audio_error.as_deref().map(|error| (error, ERROR)),
    Some(("Monitor mic", model.monitoring, 0xa6e3a1)),
  )?;
  for (index, (device, volume)) in [(Device::Output, model.output), (Device::Input, model.input)]
    .into_iter()
    .enumerate()
  {
    let muted = volume.is_some_and(|volume| volume.muted);
    let ink = if muted { ERROR } else { TEXT };
    paint_audio_button(cr, model, index, device, ink, muted.then_some(8.0))?;
    let slider = Slider::Device(device);
    let volume = model.volume(slider, volume);
    draw_volume(cr, audio_slider_y(index), slider, volume.as_ref())?;
  }
  let music_rows = model.music_audio_rows();
  if music_rows > 0 {
    let pending = 0xf9e2af;
    let status = model.mic_error.as_deref().map(|error| (error, ERROR)).or(
      model
        .mic_pending
        .then_some(("Connecting music to mic…", pending)),
    );
    let ink = if model.mic_pending { pending } else { 0xa6e3a1 };
    paint_sound_heading(
      cr,
      model,
      SOUND_MUSIC_Y,
      "Music",
      status,
      model
        .music_mix
        .then_some(("Send to mic", model.mic_route, ink)),
    )?;
    for channel in MusicChannel::ALL.into_iter().take(music_rows) {
      paint_music_gain(cr, model, channel)?;
    }
  }
  if model.count() == 0 {
    return Ok(());
  }
  let heading = model.apps_heading_y();
  paint_sound_heading(cr, model, heading, "Applications", None, None)?;
  paint_scrolled(cr, model, clip, model.app_streams(), |_, y, stream| {
    let icon = model.icons.get(&stream.icon).and_then(Option::as_ref);
    let initial = stream
      .name
      .chars()
      .next()
      .unwrap_or('?')
      .to_uppercase()
      .to_string();
    picture(cr, icon, MUSIC_LEFT, y + 8, 23, &initial)?;
    color(cr, TEXT, 1.0);
    label(
      cr,
      &stream.name,
      (AUDIO_NAME_X, y + 3, SLIDER_X - AUDIO_NAME_X - 8),
      13,
      Normal,
      Left,
    );
    color(cr, DIM, 1.0);
    label(
      cr,
      if stream.id.recording {
        "Microphone"
      } else {
        "Playback"
      },
      (AUDIO_NAME_X, y + 19, SLIDER_X - AUDIO_NAME_X - 8),
      10,
      Normal,
      Left,
    );
    let slider = Slider::Stream(stream.id);
    let volume = model.volume(slider, Some(stream.volume));
    draw_volume(cr, y + 15, slider, volume.as_ref())
  })
}

fn paint_music_confirmation(
  cr: &Context,
  model: &Model,
  pending: &MusicConfirmation,
) -> cairo::Result<()> {
  let (left, top, width) = model.confirmation_geometry();
  let (prompt, confirm) = match pending {
    MusicConfirmation::Remove(removal) | MusicConfirmation::RemoveTrack(removal) => {
      (format!("Remove {}?", removal.title), "Remove")
    }
    MusicConfirmation::SignOut => ("Sign out of YouTube Music?".into(), "Sign out"),
  };
  color(cr, TEXT, 1.0);
  label(cr, &prompt, (left, top, width), 12, Semibold, Center);
  let half = width / 2 - 3;
  let y = top + 21;
  for (text, x, accent) in [
    ("Cancel", left, 0x45475a),
    (confirm, left + width - half, ERROR),
  ] {
    let rect = (x, y, half, 24);
    let alpha = if model.hovering(rect) { 0.75 } else { 0.40 };
    fill_round(cr, rect, 6.0, accent, alpha)?;
    color(cr, TEXT, 1.0);
    label(cr, text, (x, y + 4, half), 12, Semibold, Center);
  }
  Ok(())
}

fn paint_panel(cr: &Context, model: &Model) -> cairo::Result<()> {
  color(cr, TEXT, 1.0);
  let left = PANEL_X + 12;
  if model.panel == Panel::Music {
    if !model.signed_in
      && let Some(pending) = &model.confirmation
    {
      return paint_music_confirmation(cr, model, pending);
    }
    if !model.library_checked && model.playlist_error.is_none() {
      label(
        cr,
        "Loading library…",
        (left, PANEL_Y + 21, PANEL_WIDTH - 24),
        14,
        Semibold,
        Center,
      );
      return Ok(());
    }
    if !model.wide_music() {
      let width = model.sign_in_width();
      round(cr, SIGN_IN_X, SIGN_IN_Y, width, SIGN_IN_BUTTON_HEIGHT, 9.0);
      color(cr, ACCENT, 0.14 + 0.18 * model.sign_in_hover.opacity());
      cr.fill_preserve()?;
      color(cr, ACCENT, 0.32 + 0.45 * model.sign_in_hover.opacity());
      cr.set_line_width(1.0);
      cr.stroke()?;
      color(cr, ACCENT, 1.0);
      label(
        cr,
        if matches!(model.signing_in, Some(SignInStage::Library)) {
          "Loading your library…"
        } else if model.signing_in.is_some() {
          "Close the browser after signing in"
        } else if !model.library_checked {
          "Retry loading your library"
        } else if model.reconnect {
          "Reconnect to YouTube Music"
        } else {
          "Sign in to YouTube Music"
        },
        (SIGN_IN_X, SIGN_IN_Y + 9, width),
        if model.reconnect { 13 } else { 15 },
        Semibold,
        Center,
      );
      if let Some(status) = model
        .playlist_error
        .as_deref()
        .filter(|_| model.signing_in.is_none())
      {
        color(cr, DIM, 1.0);
        label(
          cr,
          status,
          (
            left,
            SIGN_IN_Y + SIGN_IN_BUTTON_HEIGHT + 5,
            PANEL_WIDTH - 24,
          ),
          13,
          Normal,
          Center,
        );
      }
      if model.reconnect {
        sign_out_button(
          cr,
          SIGN_IN_X + RECONNECT_WIDTH + 8,
          SIGN_IN_Y,
          SIGN_IN_BUTTON_HEIGHT,
        )?;
      }
      return Ok(());
    }
    let artist = model
      .starting_song
      .as_ref()
      .map_or(model.track.artist.as_str(), |(song, _)| {
        song.artist.as_str()
      });
    let lyrics = model.lyrics_view();
    if !lyrics {
      fill_round(
        cr,
        (PLAYER_X, PANEL_Y + 19, 1, MUSIC_BOTTOM - PANEL_Y - 38),
        0.5,
        TEXT,
        0.11,
      )?;
    }
    let (x, y, size) = if lyrics {
      paint_music_library(cr, model)?;
      (MUSIC_LEFT, LYRICS_FOOTER_Y + 9, 58)
    } else {
      (PLAYER_X + (PLAYER_WIDTH - COVER) / 2, COVER_Y, COVER)
    };
    let cover = model
      .large_cover
      .as_ref()
      .filter(|(url, _)| url == model.cover_url())
      .and_then(|(_, image)| image.as_ref());
    picture(cr, cover, x, y, size, "♪")?;
    player_title(cr, model)?;
    color(cr, DIM, 1.0);
    if lyrics {
      label(
        cr,
        model.music_status().unwrap_or(artist),
        (
          MUSIC_LEFT + 72,
          LYRICS_FOOTER_Y + 40,
          PLAYER_X - MUSIC_LEFT - 86,
        ),
        12,
        Normal,
        Left,
      );
    } else {
      label(
        cr,
        artist,
        (PLAYER_X + 12, PLAYER_ARTIST_Y, PLAYER_WIDTH - 24),
        13,
        Normal,
        Center,
      );
      if let Some(status) = model.music_status() {
        color(cr, model.music_accent(), 1.0);
        label(
          cr,
          status,
          (PLAYER_X + 8, STATUS_Y, PLAYER_WIDTH - 18),
          11,
          Normal,
          Center,
        );
      }
      paint_music_library(cr, model)?;
    }
    if let Some(pending) = &model.confirmation {
      return paint_music_confirmation(cr, model, pending);
    }
    paint_timeline(cr, model)?;
    cr.save()?;
    cr.translate(
      0.0,
      f64::from(PANEL_Y + TRANSPORT_Y + model.player_shift() - 5),
    );
    transport(cr, model)?;
    cr.restore()?;
    return Ok(());
  }

  if model.panel == Panel::Time {
    return paint_calendar(cr, model);
  }
  if model.panel == Panel::History {
    fill_round(
      cr,
      (
        HISTORY_TAB_X,
        HISTORY_TAB_Y,
        HISTORY_TRACK_WIDTH,
        HISTORY_TAB_HEIGHT,
      ),
      8.0,
      TEXT,
      0.06,
    )?;
    for (section, name, x, width) in model.history_tabs() {
      let selected = model.history_tab == section;
      let hovered = model.hovering((x, HISTORY_TAB_Y, width, HISTORY_TAB_HEIGHT));
      let rect = (x, HISTORY_TAB_Y, width, HISTORY_TAB_HEIGHT);
      segment(cr, rect, 3, selected, hovered)?;
      let weight = if selected { Semibold } else { Normal };
      let text_width = label_layout(cr, name, 0, 12, weight, Center, 1)
        .pixel_size()
        .0;
      color(
        cr,
        match (selected, hovered) {
          (true, _) => ACCENT,
          (false, true) => TEXT,
          (false, false) => DIM,
        },
        1.0,
      );
      label_middle(cr, name, rect, 12, weight, Center);
      if model.has_unseen(section) {
        color(cr, ACCENT, 1.0);
        cr.arc(
          f64::from(x + (width + text_width) / 2 + 6),
          f64::from(HISTORY_TAB_Y + HISTORY_TAB_HEIGHT / 2),
          2.5,
          0.0,
          TAU,
        );
        cr.fill()?;
      }
    }
    if model.clearable() {
      let rect = (
        HISTORY_TAB_X,
        model.clear_y(),
        HISTORY_TRACK_WIDTH,
        CLEAR_HEIGHT,
      );
      text_button(cr, model, "Clear", rect)?;
    }
    let clip = (
      PANEL_X,
      HISTORY_TOP - 2,
      PANEL_WIDTH,
      VISIBLE_ROWS as i32 * ROW_HEIGHT,
    );
    paint_scrolled(cr, model, clip, model.history_rows(), |_, y, index| {
      let notice = &model.notices[index];
      let dismiss_x = PANEL_X + PANEL_WIDTH - 36;
      let dismiss_y = y + 3;
      let close_hovered =
        model.hovering((dismiss_x, dismiss_y, POPUP_CLOSE_SIZE, POPUP_CLOSE_SIZE));
      let rect = (left - 4, y - 2, PANEL_WIDTH - 16, ROW_HEIGHT - 2);
      if model.hovering(rect) {
        fill_round(cr, rect, 6.0, ACCENT, 0.12)?;
      }
      if !notice.seen {
        color(cr, ACCENT, 1.0);
        cr.arc(f64::from(left + 2), f64::from(y + 8), 2.5, 0.0, TAU);
        cr.fill()?;
      }
      let text_x = if let Some(icon) = &notice.image {
        picture(cr, Some(icon), left + 12, y + 2, 27, "")?;
        left + 47
      } else {
        left + 12
      };
      let text_width = if notice.mirrored {
        dismiss_x + POPUP_CLOSE_SIZE - text_x
      } else {
        dismiss_x - text_x - 4
      };
      color(cr, if notice.seen { DIM } else { TEXT }, 1.0);
      label(
        cr,
        &notice.summary,
        (text_x, y, text_width),
        13,
        Semibold,
        Left,
      );
      color(cr, DIM, 1.0);
      label(
        cr,
        &notice.body,
        (text_x, y + 16, text_width),
        11,
        Normal,
        Left,
      );
      if notice.mirrored {
        return Ok(());
      }
      dismissal(cr, dismiss_x, dismiss_y, close_hovered)
    })?;
  } else {
    label(
      cr,
      "Tray",
      (left, PANEL_Y + 10, PANEL_WIDTH - 24),
      14,
      Semibold,
      Left,
    );
    let clip = (
      PANEL_X,
      TRAY_TOP,
      PANEL_WIDTH,
      VISIBLE_ROWS as i32 * ROW_HEIGHT,
    );
    paint_scrolled(cr, model, clip, model.trays.iter(), |_, y, item| {
      let rect = (left - 4, y, PANEL_WIDTH - 16, ROW_HEIGHT - 2);
      if model.hovering(rect) {
        fill_round(cr, rect, 6.0, ACCENT, 0.12)?;
      }
      picture(cr, item.image.as_ref(), left, y + 4, 26, "•")?;
      color(cr, TEXT, 1.0);
      label(
        cr,
        &item.title,
        (left + 36, y + 9, PANEL_WIDTH - 60),
        13,
        Normal,
        Left,
      );
      Ok(())
    })?;
  }
  if model.count() == 0 {
    if model.panel == Panel::History {
      let top = HISTORY_TAB_Y + HISTORY_TAB_HEIGHT;
      let rect = (left, top, PANEL_WIDTH - 24, model.panel_bottom() - top);
      color(cr, DIM, 0.75);
      label_middle(cr, "No notifications", rect, 13, Normal, Center);
    } else {
      color(cr, DIM, 1.0);
      label(
        cr,
        "No tray items",
        (left, PANEL_Y + 42, PANEL_WIDTH - 24),
        13,
        Normal,
        Left,
      );
    }
  }
  Ok(())
}

/// Paints a plain button that brightens while hovered.
fn text_button(
  cr: &Context,
  model: &Model,
  text: &str,
  rect: (i32, i32, i32, i32),
) -> cairo::Result<()> {
  let hovered = model.hovering(rect);
  fill_round(cr, rect, 7.0, TEXT, if hovered { 0.15 } else { 0.07 })?;
  color(cr, if hovered { TEXT } else { DIM }, 1.0);
  label_middle(cr, text, rect, 12, Semibold, Center);
  Ok(())
}

/// Paints the pill under a selected or hovered tab of a segmented control, inset by `inset`.
fn segment(
  cr: &Context,
  (x, y, width, height): (i32, i32, i32, i32),
  inset: i32,
  selected: bool,
  hovered: bool,
) -> cairo::Result<()> {
  if !selected && !hovered {
    return Ok(());
  }
  let (rgb, alpha) = if selected {
    (ACCENT, 0.20)
  } else {
    (TEXT, 0.07)
  };
  let rect = (x + inset, y + 3, width - 2 * inset, height - 6);
  fill_round(cr, rect, 6.0, rgb, alpha)
}

fn calendar_chevron(cr: &Context, model: &Model, x: i32, forward: bool) -> cairo::Result<()> {
  let rect = (x, CALENDAR_NAV_Y, CALENDAR_NAV_SIZE, CALENDAR_NAV_SIZE);
  if model.hovering(rect) {
    fill_round(cr, rect, 6.0, ACCENT, 0.25)?;
  }
  let center = f64::from(x + CALENDAR_NAV_SIZE / 2);
  let middle = f64::from(CALENDAR_NAV_Y + CALENDAR_NAV_SIZE / 2);
  let reach = if forward { -2.5 } else { 2.5 };
  color(cr, TEXT, 1.0);
  cr.save()?;
  cr.set_line_width(1.6);
  cr.set_line_cap(cairo::LineCap::Round);
  cr.set_line_join(cairo::LineJoin::Round);
  cr.move_to(center + reach, middle - 5.0);
  cr.line_to(center - reach, middle);
  cr.line_to(center + reach, middle + 5.0);
  cr.stroke()?;
  cr.restore()
}

fn paint_calendar_header(cr: &Context, model: &Model) -> cairo::Result<()> {
  let header = model.calendar_header();
  let away = model.calendar_offset != 0;
  let control = |x, width| (x, CALENDAR_NAV_Y, width, CALENDAR_NAV_SIZE);
  if let Some(title) = model.calendar_title() {
    let end = if away { header.today } else { header.tabs };
    color(cr, TEXT, 1.0);
    // The compact month header leaves room for the longest month at 13px.
    let rect = control(header.left, end - 6 - header.left);
    label_middle(cr, &title, rect, 13, Semibold, Left);
  }
  if away {
    text_button(cr, model, "Today", control(header.today, TODAY_WIDTH))?;
  }
  let track = control(header.tabs, header.previous - 6 - header.tabs);
  fill_round(cr, track, 8.0, TEXT, 0.06)?;
  for (view, name, x, width) in model.calendar_tabs() {
    let tab = control(x, width);
    let selected = model.calendar_view == view;
    let hovered = model.hovering(tab);
    segment(cr, tab, 2, selected, hovered)?;
    color(cr, if selected || hovered { TEXT } else { DIM }, 1.0);
    let weight = if selected { Semibold } else { Normal };
    label_middle(cr, name, tab, 12, weight, Center);
  }
  calendar_chevron(cr, model, header.previous, false)?;
  calendar_chevron(cr, model, header.next, true)
}

/// Paints a day of the month centered in a `width` wide cell, on an accent circle `size` across
/// when it is today and otherwise in `ink`.
fn day_number(
  cr: &Context,
  date: &DateTime,
  (x, y, width, size): (i32, i32, i32, i32),
  today: bool,
  (rgb, alpha): (u32, f64),
) -> cairo::Result<()> {
  let weight = if today {
    let circle = (x + (width - size) / 2, y, size, size);
    fill_round(cr, circle, f64::from(size / 2), ACCENT, 1.0)?;
    color(cr, 0x1e1e2e, 1.0);
    Bold
  } else {
    color(cr, rgb, alpha);
    Normal
  };
  let text = date.day_of_month().to_string();
  label_middle(cr, &text, (x, y, width, size), 12, weight, Center);
  Ok(())
}

fn paint_calendar(cr: &Context, model: &Model) -> cairo::Result<()> {
  paint_calendar_header(cr, model)?;
  if model.calendar_view == CalendarView::Week {
    return paint_week(cr, model);
  }
  let Some((today, first, start)) = model.calendar_month() else {
    return Ok(());
  };
  let left = PANEL_X + 12;
  color(cr, DIM, 1.0);
  for (column, name) in WEEKDAYS.into_iter().enumerate() {
    label(
      cr,
      name,
      (
        CALENDAR_X + column as i32 * CALENDAR_CELL,
        CALENDAR_WEEKDAYS_Y,
        CALENDAR_CELL,
      ),
      11,
      Semibold,
      Center,
    );
  }
  let selected = model.calendar_day();
  for cell in 0..crate::calendar::GRID_DAYS {
    let day = start + cell;
    let Some(date) = crate::calendar::date(day) else {
      continue;
    };
    let current = date.month() == first.month();
    let x = CALENDAR_X + cell % 7 * CALENDAR_CELL;
    let y = CALENDAR_Y + cell / 7 * CALENDAR_ROW;
    let circle_x = x + (CALENDAR_CELL - CALENDAR_DAY) / 2;
    let circle_y = y + 2;
    let radius = f64::from(CALENDAR_DAY / 2);
    if day == selected && day != today {
      round(cr, circle_x, circle_y, CALENDAR_DAY, CALENDAR_DAY, radius);
      color(cr, ACCENT, 0.18);
      cr.fill_preserve()?;
      color(cr, ACCENT, 0.9);
      cr.set_line_width(1.5);
      cr.stroke()?;
    } else if day != today && model.hovering((x, y, CALENDAR_CELL, CALENDAR_ROW)) {
      fill_round(
        cr,
        (circle_x, circle_y, CALENDAR_DAY, CALENDAR_DAY),
        radius,
        ACCENT,
        0.12,
      )?;
    }
    let ink = if current { (TEXT, 1.0) } else { (DIM, 0.45) };
    let rect = (x, circle_y, CALENDAR_CELL, CALENDAR_DAY);
    day_number(cr, &date, rect, day == today, ink)?;
    let mut colors = Vec::with_capacity(3);
    for entry in model.day_events(day) {
      if !colors.contains(&entry.color) {
        colors.push(entry.color);
        if colors.len() == 3 {
          break;
        }
      }
    }
    let center = f64::from(x) + f64::from(CALENDAR_CELL) / 2.0;
    for (index, &dot) in colors.iter().enumerate() {
      let offset = (index as f64 - (colors.len() - 1) as f64 / 2.0) * 6.0;
      cr.arc(
        center + offset,
        f64::from(circle_y + CALENDAR_DAY) + 3.5,
        1.75,
        0.0,
        TAU,
      );
      color(cr, dot, if current { 1.0 } else { 0.45 });
      cr.fill()?;
    }
  }
  color(cr, DIM, 0.15);
  cr.rectangle(
    f64::from(left),
    f64::from(CALENDAR_DIVIDER_Y),
    f64::from(PANEL_WIDTH - 24),
    1.0,
  );
  cr.fill()?;
  if model.count() == 0 {
    color(cr, DIM, 0.75);
    let rect = (left, AGENDA_Y, PANEL_WIDTH - 24, AGENDA_ROW);
    label_middle(cr, "No events", rect, 13, Normal, Center);
  }
  let clip = (
    PANEL_X,
    AGENDA_Y,
    PANEL_WIDTH,
    AGENDA_ROWS as i32 * AGENDA_ROW,
  );
  paint_scrolled(
    cr,
    model,
    clip,
    model.day_events(selected),
    |_, y, entry| {
      fill_round(cr, (left, y + 6, 3, AGENDA_ROW - 12), 1.5, entry.color, 1.0)?;
      color(cr, TEXT, 1.0);
      label(
        cr,
        &entry.title,
        (left + 12, y + 4, PANEL_WIDTH - 36),
        13,
        Normal,
        Left,
      );
      color(cr, DIM, 1.0);
      label(
        cr,
        &entry.time(selected),
        (left + 12, y + 21, PANEL_WIDTH - 36),
        11,
        Normal,
        Left,
      );
      Ok(())
    },
  )
}

/// Paints an event card with its title wrapped over the lines that fit, fading the last line out
/// instead of ellipsizing it when the card cannot hold the whole title.
fn paint_week_item(
  cr: &Context,
  model: &Model,
  item: &WeekItem,
  top: i32,
  hovered: Option<(&crate::calendar::Entry, i32)>,
) -> cairo::Result<()> {
  let y = top + item.y;
  let radius = WEEK_RADIUS.min(f64::from(item.height.min(item.width)) / 2.0);
  round(cr, item.x, y, item.width, item.height, radius);
  let Some(entry) = item.entry.map(|index| &model.calendar.entries[index]) else {
    color(cr, TEXT, 0.1);
    cr.fill()?;
    color(cr, DIM, 1.0);
    let rect = (item.x, y, item.width, item.height);
    label_middle(cr, &format!("+{}", item.hidden), rect, 10, Semibold, Center);
    return Ok(());
  };
  let active = hovered.is_some_and(|(hover, day)| std::ptr::eq(hover, entry) && day == item.day);
  let (red, green, blue) = blend_color(entry.color, 0xffffff, if active { 0.3 } else { 0.0 });
  cr.set_source_rgb(red, green, blue);
  cr.fill()?;
  let padding = if item.width < 72 { 4 } else { 6 };
  let padding_y = if item.height < 28 { 1 } else { 3 };
  let (left, width) = (item.x + padding, item.width - 2 * padding);
  let height = item.height - 2 * padding_y;
  // Lanes too narrow for a letter stay plain, and hovering still names them.
  if width < 12 {
    return Ok(());
  }
  let layout = text_layout(cr, &entry.title, 11, Semibold);
  layout.set_width(width * SCALE);
  layout.set_wrap(pango::WrapMode::Word);
  // Split lanes center their title unless a word overflows, which then fades out from the left.
  if item.width < WEEK_COLUMN - 2 && layout.pixel_extents().1.width() <= width {
    layout.set_alignment(Center);
  }
  // Collects the top, bottom, start and overflow of the lines that fit, and always the first.
  let mut lines = Vec::new();
  let mut iter = layout.iter();
  loop {
    let (line_top, line_bottom) = iter.line_yrange();
    let bottom = (line_bottom + SCALE - 1) / SCALE;
    if !lines.is_empty() && bottom > height {
      break;
    }
    let overflow = iter.line_extents().1.width() > width * SCALE;
    lines.push((line_top / SCALE, bottom, iter.index(), overflow));
    if !iter.next_line() {
      break;
    }
  }
  let cut = lines.len() < layout.line_count() as usize;
  let (last_top, text_height, start, _) = lines[lines.len() - 1];
  let text_y = y + padding_y + (height - text_height).max(0) / 2;
  cr.save()?;
  clip(cr, (left, y + padding_y, width, height));
  color(cr, WEEK_INK, 1.0);
  cr.save()?;
  if cut {
    clip(cr, (left, text_y, width, last_top));
  }
  cr.move_to(f64::from(left), f64::from(text_y));
  pangocairo::functions::show_layout(cr, &layout);
  cr.restore()?;
  // The last line of a cut title runs on unwrapped.
  if cut {
    let rest = text_layout(cr, &entry.title[start as usize..], 11, Semibold);
    cr.move_to(f64::from(left), f64::from(text_y + last_top));
    pangocairo::functions::show_layout(cr, &rest);
  }
  // Lines running past the card fade into it.
  let right = f64::from(left + width);
  let fade_width = WEEK_TEXT_FADE.min(f64::from(width) / 2.0);
  for &(line_top, line_bottom, _, overflow) in &lines {
    if overflow || cut && line_top == last_top {
      cr.rectangle(
        right - fade_width,
        f64::from(text_y + line_top),
        fade_width,
        f64::from(line_bottom - line_top),
      );
    }
  }
  let fade = cairo::LinearGradient::new(right - fade_width, 0.0, right, 0.0);
  fade.add_color_stop_rgba(0.0, red, green, blue, 0.0);
  fade.add_color_stop_rgba(1.0, red, green, blue, 1.0);
  cr.set_source(&fade)?;
  cr.fill()?;
  cr.restore()
}

/// Paints an hour such as `7 AM` with a smaller suffix, right-aligned in the gutter and centered on `line`.
fn paint_hour_label(cr: &Context, hour: i32, line: i32, alpha: f64) {
  let number = label_layout(
    cr,
    &((hour + 11) % 12 + 1).to_string(),
    0,
    11,
    Medium,
    Left,
    1,
  );
  let suffix = label_layout(
    cr,
    if hour < 12 { "AM" } else { "PM" },
    0,
    9,
    Medium,
    Left,
    1,
  );
  let (number_width, number_height) = number.pixel_size();
  let suffix_width = suffix.pixel_size().0;
  let number_y = f64::from(line) - f64::from(number_height) / 2.0;
  let baseline = number_y + f64::from(number.baseline() - suffix.baseline()) / f64::from(SCALE);
  let right = f64::from(WEEK_COLUMNS_X - 6);
  color(cr, DIM, alpha);
  cr.move_to(right - f64::from(suffix_width), baseline);
  pangocairo::functions::show_layout(cr, &suffix);
  cr.move_to(right - f64::from(suffix_width + 2 + number_width), number_y);
  pangocairo::functions::show_layout(cr, &number);
}

fn paint_week(cr: &Context, model: &Model) -> cairo::Result<()> {
  let start = model.calendar_week();
  let today = crate::calendar::today();
  let hovered = model.week_hover();
  for (column, name) in (0..).zip(WEEKDAYS) {
    let day = start + column;
    let x = WEEK_COLUMNS_X + column * WEEK_COLUMN;
    color(cr, if day == today { ACCENT } else { DIM }, 1.0);
    label(
      cr,
      name,
      (x, WEEK_WEEKDAYS_Y, WEEK_COLUMN),
      11,
      Semibold,
      Center,
    );
    let Some(date) = crate::calendar::date(day) else {
      continue;
    };
    let rect = (x, WEEK_DATE_Y, WEEK_COLUMN, WEEK_DATE);
    day_number(cr, &date, rect, day == today, (TEXT, 1.0))?;
  }
  for chip in &model.week_chips().0 {
    paint_week_item(cr, model, chip, 0, hovered)?;
  }
  let top = model.week_grid_top();
  let bottom = top + WEEK_VIEW_HEIGHT;
  let scroll = model.week_offset();
  // Rows sit on whole pixels and the remaining fraction shifts them together.
  let (origin, shift) = (top - scroll.floor() as i32, scroll.fract());
  let columns = 7 * WEEK_COLUMN;
  // The gutter reaches above the timeline so the first label shows whole, and labels fade out
  // at the edges instead of being cut in half.
  cr.save()?;
  clip(
    cr,
    (
      WEEK_LEFT,
      top - 2 * WEEK_LABEL_FADE,
      WEEK_GUTTER,
      WEEK_VIEW_HEIGHT + 2 * WEEK_LABEL_FADE,
    ),
  );
  cr.translate(0.0, -shift);
  let fade = |distance: i32| (f64::from(distance) / f64::from(WEEK_LABEL_FADE)).clamp(0.0, 1.0);
  for hour in 0..24 {
    let line = origin + hour * WEEK_HOUR;
    let alpha = fade(line - top + WEEK_LABEL_FADE) * fade(bottom - line);
    if alpha > 0.0 {
      paint_hour_label(cr, hour, line, alpha);
    }
  }
  cr.restore()?;
  cr.save()?;
  clip(cr, (WEEK_COLUMNS_X, top, columns, WEEK_VIEW_HEIGHT));
  cr.save()?;
  cr.translate(0.0, -shift);
  let first_hour = (top - origin) / WEEK_HOUR;
  for hour in first_hour..(first_hour + WEEK_VIEW_HEIGHT / WEEK_HOUR + 1).min(24) {
    let y = origin + hour * WEEK_HOUR;
    for column in 0..7 {
      let x = WEEK_COLUMNS_X + column * WEEK_COLUMN;
      round(
        cr,
        x + 1,
        y + 1,
        WEEK_COLUMN - 2,
        WEEK_HOUR - 2,
        WEEK_RADIUS,
      );
      color(cr, 0x313244, 0.55);
      if start + column == today {
        cr.fill_preserve()?;
        color(cr, ACCENT, 0.16);
      }
      cr.fill()?;
    }
  }
  let blocks = model.week_blocks();
  for block in &blocks {
    paint_week_item(cr, model, block, origin, hovered)?;
  }
  if (start..start + 7).contains(&today)
    && let Ok(now) = DateTime::now_local()
  {
    let minute = now.hour() * 60 + now.minute();
    let now_y = minute * WEEK_HOUR / 60;
    // The line darkens over an event so it stays visible on the pastel card.
    let covered = blocks.iter().any(|block| {
      block.day == today
        && block.entry.is_some()
        && (block.y..block.y + block.height).contains(&now_y)
    });
    let x = f64::from(WEEK_COLUMNS_X + (today - start) * WEEK_COLUMN);
    let y = f64::from(origin) + f64::from(minute * WEEK_HOUR) / 60.0;
    cr.set_line_width(2.5);
    cr.set_line_cap(cairo::LineCap::Round);
    // Round caps reach 1.25px past each end, leaving a 5px inset.
    cr.move_to(x + 6.25, y);
    cr.line_to(x + f64::from(WEEK_COLUMN) - 6.25, y);
    if covered {
      color(cr, WEEK_INK, 0.6);
    } else {
      color(cr, ACCENT, 1.0);
    }
    cr.stroke()?;
  }
  cr.restore()?;
  // Content scrolled under the top edge fades into the header.
  let (red, green, blue) = blend_color(model.bar_background(), 0, 0.0);
  let seam = cairo::LinearGradient::new(0.0, f64::from(top), 0.0, f64::from(top) + WEEK_SEAM);
  seam.add_color_stop_rgba(0.0, red, green, blue, 0.45);
  seam.add_color_stop_rgba(1.0, red, green, blue, 0.0);
  cr.set_source(&seam)?;
  cr.rectangle(
    f64::from(WEEK_COLUMNS_X),
    f64::from(top),
    f64::from(columns),
    WEEK_SEAM,
  );
  cr.fill()?;
  cr.restore()?;
  // Hovering an event spells out its full title and time in a pill over the timeline, which
  // moves to the top while the pointer is in the lower half.
  let Some((entry, day)) = hovered else {
    return Ok(());
  };
  let time = entry.time(day);
  let time_width = label_layout(cr, &time, 0, 11, Normal, Left, 1)
    .pixel_size()
    .0;
  let title_width = label_layout(cr, &entry.title, 0, 12, Semibold, Left, 1)
    .pixel_size()
    .0;
  let height = 28;
  let title_x = 28 + time_width + 10;
  let width = (title_x + title_width + 14).min(columns - 16);
  let x = WEEK_COLUMNS_X + (columns - width) / 2;
  let lower = (model.bar_pointer).is_some_and(|(_, y)| y > f64::from(top + WEEK_VIEW_HEIGHT / 2));
  let y = if lower { top + 8 } else { bottom - 8 - height };
  fill_round(
    cr,
    (x, y, width, height),
    f64::from(height) / 2.0,
    0x11111b,
    0.94,
  )?;
  cr.arc(f64::from(x + 16), f64::from(y + height / 2), 4.0, 0.0, TAU);
  color(cr, entry.color, 1.0);
  cr.fill()?;
  color(cr, DIM, 1.0);
  label_middle(
    cr,
    &time,
    (x + 28, y, time_width + 2, height),
    11,
    Normal,
    Left,
  );
  color(cr, TEXT, 1.0);
  let rect = (x + title_x, y, width - title_x - 14, height);
  label_middle(cr, &entry.title, rect, 12, Semibold, Left);
  Ok(())
}

pub fn paint(cr: &Context, model: &Model, layer: Layer) -> cairo::Result<()> {
  cr.set_operator(Operator::Source);
  color(cr, 0, 0.0);
  cr.paint()?;
  cr.set_operator(Operator::Over);
  if layer == Layer::Picker {
    return crate::picker::paint(cr, &model.picker, model.opacity);
  }
  if layer == Layer::Popup {
    let (cards, card_cr) = offscreen(cr, POPUP_WIDTH, model.popup_height().unwrap_or(0))?;
    let pointer = model.popup_at_pointer();
    for (row, (notice, y)) in model.popups().zip(model.popup_rows()).enumerate() {
      let target = pointer
        .filter(|(hovered, _)| *hovered == row)
        .map(|(_, target)| target);
      card_cr.save()?;
      card_cr.translate(0.0, f64::from(y));
      paint_popup(
        &card_cr,
        model,
        notice,
        model.popup_close_hover == Some(notice.id),
        target.is_some(),
        match target {
          Some(PopupTarget::Action(index)) => Some(index),
          _ => None,
        },
      )?;
      card_cr.restore()?;
    }
    drop(card_cr);
    POPUP_CARDS.set(Some(cards));
    return paint_countdowns(cr, model);
  }
  if !model.bar_visible && model.volume_feedback.is_none() {
    return Ok(());
  }
  paint_bar(cr, model)
}

thread_local! {
  /// The popup cards from the last full popup paint, which only countdown rings change until the
  /// next one.
  static POPUP_CARDS: RefCell<Option<ImageSurface>> = RefCell::default();
}

pub fn forget_popup_cards() {
  POPUP_CARDS.set(None);
}

/// Paints the cached popup cards with each countdown's ring over its border.
fn paint_countdowns(cr: &Context, model: &Model) -> cairo::Result<()> {
  POPUP_CARDS.with_borrow(|cards| {
    cards
      .as_ref()
      .map_or(Ok(()), |cards| paint_image(cr, cards))
  })?;
  let width = POPUP_WIDTH - 1;
  let height = POPUP_HEIGHT - 1;
  let radius = POPUP_RADIUS - 0.5;
  let perimeter = f64::from(2 * (width + height)) - (8.0 - TAU) * radius;
  cr.set_line_width(1.0);
  cr.set_line_cap(cairo::LineCap::Round);
  color(cr, ACCENT, 0.72);
  for (notice, y) in model.popups().zip(model.popup_rows()) {
    let Some(countdown) = &notice.countdown else {
      continue;
    };
    let fraction = countdown.remaining().as_secs_f64() / countdown.duration.as_secs_f64();
    if fraction > 0.0 {
      cr.save()?;
      cr.translate(0.0, f64::from(y));
      cr.translate(0.5, 0.5);
      round(cr, 0, 0, width, height, radius);
      cr.set_dash(&[perimeter * fraction.min(1.0), perimeter], 0.0);
      cr.stroke()?;
      cr.restore()?;
    }
  }
  Ok(())
}

/// An image of `width` by `height` at `cr`'s scale, with a context painting it in the same units.
fn offscreen(cr: &Context, width: i32, height: i32) -> cairo::Result<(ImageSurface, Context)> {
  let scale = cr.matrix().xx();
  let pixels = |size: i32| (f64::from(size) * scale).ceil() as i32;
  let image = ImageSurface::create(cairo::Format::ARgb32, pixels(width), pixels(height))?;
  let context = Context::new(&image)?;
  context.scale(scale, scale);
  Ok((image, context))
}

/// Replaces the untranslated area `cr` paints with an image from `offscreen`.
fn paint_image(cr: &Context, image: &ImageSurface) -> cairo::Result<()> {
  let scale = cr.matrix().xx();
  cr.save()?;
  cr.scale(1.0 / scale, 1.0 / scale);
  cr.set_source_surface(image, 0.0, 0.0)?;
  cr.set_operator(Operator::Source);
  cr.paint()?;
  cr.restore()
}

fn paint_popup(
  cr: &Context,
  model: &Model,
  notice: &Notice,
  close_hovered: bool,
  hovered: bool,
  hovered_action: Option<usize>,
) -> cairo::Result<()> {
  fill_round(
    cr,
    (0, 0, POPUP_WIDTH, POPUP_HEIGHT),
    POPUP_RADIUS,
    if hovered { 0x29283b } else { 0x1e1e2e },
    model.opacity,
  )?;
  let width = POPUP_WIDTH - 1;
  let height = POPUP_HEIGHT - 1;
  let radius = POPUP_RADIUS - 0.5;
  cr.save()?;
  cr.translate(0.5, 0.5);
  round(cr, 0, 0, width, height, radius);
  color(cr, ACCENT, 0.25);
  cr.set_line_width(1.0);
  cr.stroke()?;
  cr.restore()?;
  let text_x = notice.popup_text_x();
  let header_width = POPUP_CLOSE_X - text_x - 8;
  if let Some(icon) = &notice.image {
    picture(cr, Some(icon), POPUP_PADDING, 14, 36, "")?;
  }
  let source = notice.source.as_deref();
  let has_header = notice.image.is_some() || source.is_some();
  let has_actions = notice.popup_actions().next().is_some();
  color(cr, 0xf5f3ff, 1.0);
  label(
    cr,
    &notice.summary,
    (text_x, 13, header_width),
    15,
    Semibold,
    Left,
  );
  dismissal(cr, POPUP_CLOSE_X, POPUP_CLOSE_Y, close_hovered)?;
  if let Some(source) = source {
    color(cr, DIM, 0.88);
    label(cr, source, (text_x, 33, header_width), 12, Normal, Left);
  }
  color(cr, 0xbac2de, 1.0);
  label_lines(
    cr,
    &notice.body,
    (
      POPUP_PADDING,
      if has_header { 56 } else { 36 },
      POPUP_WIDTH - 2 * POPUP_PADDING,
    ),
    13,
    Normal,
    Left,
    match (has_header, has_actions) {
      (true, true) => 2,
      (false, false) => 4,
      _ => 3,
    },
  );
  for (index, (_, action)) in notice.popup_actions().enumerate() {
    let (x, y, w, h) = popup_action_rect(index);
    let action_hovered = hovered_action == Some(index);
    let (rgb, alpha) = if action_hovered {
      (0x585b70, 0.95)
    } else {
      (0x45475a, 0.78)
    };
    fill_round(cr, (x, y, w, h), 6.0, rgb, alpha)?;
    color(cr, if action_hovered { 0xf5f3ff } else { TEXT }, 1.0);
    label(cr, action, (x + 6, y + 4, w - 12), 12, Semibold, Center);
  }
  Ok(())
}

pub(crate) fn bar_outline(cr: &Context, height: i32, wide: bool) {
  let start = f64::from(HEADER_X);
  let width = f64::from(WIDTH - HEADER_X);
  let wing = f64::from(WING);
  cr.move_to(start, 0.0);
  cr.line_to(width, 0.0);
  cr.curve_to(width - wing, 0.0, width - wing, 17.0, width - wing, 21.0);
  if height > HEIGHT {
    let (left, right) = if wide {
      (f64::from(MUSIC_PANEL_X), f64::from(WIDTH - MUSIC_PANEL_X))
    } else {
      (start + wing, width - wing)
    };
    let bottom = f64::from(height);
    let radius = 15.0;
    if wide {
      cr.curve_to(
        width - wing,
        32.0,
        width - wing + 6.0,
        40.0,
        width - wing + 19.0,
        40.0,
      );
      cr.line_to(right - radius, 40.0);
      cr.arc(right - radius, 40.0 + radius, radius, -FRAC_PI_2, 0.0);
    } else {
      cr.line_to(right, f64::from(PANEL_Y));
    }
    cr.arc(right - radius, bottom - radius, radius, 0.0, FRAC_PI_2);
    cr.arc(left + radius, bottom - radius, radius, FRAC_PI_2, PI);
    if wide {
      cr.arc(left + radius, 40.0 + radius, radius, PI, PI * 1.5);
      cr.line_to(start + wing - 19.0, 40.0);
      cr.curve_to(
        start + wing - 6.0,
        40.0,
        start + wing,
        32.0,
        start + wing,
        21.0,
      );
    } else {
      cr.line_to(left, 21.0);
    }
  } else {
    cr.curve_to(
      width - wing,
      32.0,
      width - wing - 7.0,
      40.0,
      width - wing - 17.0,
      40.0,
    );
    cr.line_to(start + wing + 17.0, 40.0);
    cr.curve_to(
      start + wing + 7.0,
      40.0,
      start + wing,
      32.0,
      start + wing,
      21.0,
    );
  }
  cr.curve_to(start + wing, 17.0, start + wing, 0.0, start, 0.0);
  cr.close_path();
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BarRegion {
  Header,
  Timeline,
  Lyrics,
  /// One painted lyric row, while the lyrics around it stay where they were painted.
  LyricRow(usize),
  Search,
  MusicTitle,
  MusicList,
  /// The list row whose title scrolls under the pointer.
  MusicRow,
  /// The popup countdown rings, over the cards from the last full popup paint.
  Countdown,
  /// The week timeline with its hour labels, which fade in above it.
  Week,
}

impl BarRegion {
  pub fn bounds(self, model: &Model) -> (i32, i32, i32, i32) {
    let left = MUSIC_LEFT;
    match self {
      Self::Header => (0, 0, WIDTH, HEIGHT),
      Self::Timeline => (
        PLAYER_X + 6,
        PANEL_Y + SEEK_Y - 18 + model.player_shift(),
        PLAYER_WIDTH - 14,
        24,
      ),
      Self::Lyrics => (
        MUSIC_LEFT,
        LYRICS_TOP,
        WIDTH - 2 * MUSIC_LEFT,
        LYRICS_BOTTOM - LYRICS_TOP,
      ),
      Self::LyricRow(row) => {
        let (x, y, w, h) = Self::Lyrics.bounds(model);
        model
          .lyric_hits
          .borrow()
          .iter()
          .find(|hit| hit.3 == row)
          .map_or((x, y, w, h), |&(top, bottom, ..)| {
            // Leaves room for glyphs rising above their row.
            let top = (top - 10).max(y);
            (x, top, w, bottom - top)
          })
      }
      Self::MusicTitle => player_title_bounds(model),
      Self::MusicList => (
        MUSIC_LEFT - 4,
        LIST_Y,
        PLAYER_X - MUSIC_LEFT + 4,
        TAB_END - LIST_Y,
      ),
      Self::MusicRow => {
        let (x, y, w, h) = Self::MusicList.bounds(model);
        model.row_scroll.get().map_or((x, y, w, h), |(key, _)| {
          let (pitch, ..) = model.list_frame();
          let top = f64::from(LIST_Y) + key as f64 - model.list_offset();
          let bottom = ((top + f64::from(pitch)).ceil() as i32).min(y + h);
          let top = (top.floor() as i32).max(y);
          (x, top, w, (bottom - top).max(0))
        })
      }
      Self::Search => (left - 3, LIST_Y, PLAYER_X - left - 5, 30),
      Self::Countdown => (0, 0, POPUP_WIDTH, model.popup_height().unwrap_or(0)),
      Self::Week => (
        WEEK_LEFT,
        model.week_grid_top() - 2 * WEEK_LABEL_FADE,
        WEEK_GUTTER + 7 * WEEK_COLUMN,
        WEEK_VIEW_HEIGHT + 2 * WEEK_LABEL_FADE,
      ),
    }
  }

  pub fn paint(self, cr: &Context, model: &Model) -> cairo::Result<()> {
    if self == Self::Countdown {
      return paint_countdowns(cr, model);
    }
    if self == Self::Header {
      paint_bar_background(cr, model)?;
      return paint_bar_header(cr, model);
    }
    // These regions are entirely inside the bar outline.
    cr.set_operator(Operator::Source);
    color(cr, model.bar_background(), model.opacity);
    cr.paint()?;
    cr.set_operator(Operator::Over);
    match self {
      Self::Timeline => paint_timeline(cr, model),
      Self::Lyrics | Self::LyricRow(_) => paint_lyrics(cr, model),
      Self::MusicTitle => player_title(cr, model),
      Self::MusicList | Self::MusicRow => paint_music_library(cr, model),
      Self::Search => paint_search_field(cr, model),
      Self::Week => paint_week(cr, model),
      Self::Header | Self::Countdown => unreachable!(),
    }
  }
}

/// The bar outline's height, wide mode, colour, opacity bits and scale bits.
type BackgroundKey = (i32, bool, u32, u64, u64);

thread_local! {
  /// The shadowed outline is most of a full bar paint, so it is reused until its look changes.
  static BAR_BACKGROUND: RefCell<Option<(BackgroundKey, ImageSurface)>> = RefCell::default();
}

/// Replaces what the untranslated bar surface shows with its background.
fn paint_bar_background(cr: &Context, model: &Model) -> cairo::Result<()> {
  let height = model.bar_height();
  let key = (
    height,
    model.wide_panel(),
    model.bar_background(),
    model.opacity.to_bits(),
    cr.matrix().xx().to_bits(),
  );
  let image = BAR_BACKGROUND.with_borrow_mut(|cache| {
    if let Some((cached, image)) = cache
      && *cached == key
    {
      return Ok::<_, cairo::Error>(image.clone());
    }
    let (image, cr) = offscreen(cr, WIDTH, height + SHADOW_DEPTH)?;
    bar_outline(&cr, height, key.1);
    let outline = cr.copy_path()?;
    cr.save()?;
    cr.rectangle(0.0, 0.0, f64::from(WIDTH), f64::from(height + SHADOW_DEPTH));
    cr.set_fill_rule(cairo::FillRule::EvenOdd);
    cr.clip();
    for (stroke, alpha) in [(14.0, 0.025), (10.0, 0.035), (6.0, 0.06), (3.0, 0.11)] {
      cr.append_path(&outline);
      cr.set_line_width(stroke);
      // Fade into the top edge, where the shoulder meets the surface boundary.
      let fade = cairo::LinearGradient::new(0.0, 0.0, 0.0, 18.0);
      fade.add_color_stop_rgba(0.0, 0.0, 0.0, 0.0, 0.0);
      fade.add_color_stop_rgba(1.0, 0.0, 0.0, 0.0, alpha);
      cr.set_source(&fade)?;
      cr.stroke()?;
    }
    cr.restore()?;
    cr.append_path(&outline);
    color(&cr, key.2, model.opacity);
    cr.fill()?;
    drop(cr);
    *cache = Some((key, image.clone()));
    Ok(image)
  })?;
  paint_image(cr, &image)
}

fn paint_bar_header(cr: &Context, model: &Model) -> cairo::Result<()> {
  for ((_, left, width), hover) in BUTTONS.into_iter().zip(&model.hover) {
    let opacity = hover.opacity();
    if opacity > 0.0 {
      fill_round(
        cr,
        (left + 4, 5, width - 8, HEIGHT - 10),
        8.0,
        ACCENT,
        opacity * 0.17,
      )?;
    }
  }
  let icon_color = |open, active| color(cr, if open { active } else { TEXT }, 1.0);
  icon_color(model.panel == Panel::Time, ACCENT);
  if let Ok(now) = DateTime::now_local().and_then(|time| time.format("%-I:%M %p")) {
    label(cr, &now, (CLOCK_X, 11, CLOCK_WIDTH), 14, Semibold, Center);
  }
  icon_color(model.panel == Panel::History, ACCENT);
  let bell = f64::from(HISTORY_X + UTILITY_WIDTH / 2);
  cr.set_line_width(1.4);
  cr.new_sub_path();
  cr.arc(bell, 18.0, 5.0, -PI, 0.0);
  cr.line_to(bell + 5.0, 22.0);
  cr.line_to(bell + 6.0, 24.0);
  cr.line_to(bell - 6.0, 24.0);
  cr.line_to(bell - 5.0, 22.0);
  cr.close_path();
  cr.stroke()?;
  cr.arc(bell, 26.0, 1.0, 0.0, TAU);
  cr.fill()?;
  if model.do_not_disturb {
    cr.move_to(bell - 8.0, 27.0);
    cr.line_to(bell + 8.0, 12.0);
    cr.stroke()?;
  }
  if model.history().any(|notice| !notice.seen) {
    color(cr, ACCENT, 1.0);
    cr.arc(bell + 9.0, 12.0, 2.5, 0.0, TAU);
    cr.fill()?;
  }
  icon_color(model.panel == Panel::Tray, ACCENT);
  let tray = f64::from(TRAY_X + UTILITY_WIDTH / 2);
  for dx in [-6.0, 1.0] {
    for y in [14.0, 21.0] {
      cr.rectangle(tray + dx, y, 5.0, 5.0);
    }
  }
  cr.fill()?;
  if model.recording != Recording::Idle {
    let started_at = match model.recording {
      Recording::Recording { started_at } => Some(started_at),
      _ => None,
    };
    // Starting and stopping dim the dot until the recorder settles.
    color(cr, ERROR, if started_at.is_some() { 1.0 } else { 0.4 });
    cr.arc(f64::from(RECORDING_X + 9), 20.0, 4.0, 0.0, TAU);
    cr.fill()?;
    if let Some(started_at) = started_at {
      color(cr, TEXT, 1.0);
      let elapsed = clock_text(started_at.elapsed().as_secs_f64());
      // Long recordings may extend into the clock's centered padding.
      let x = RECORDING_X + 17;
      label(cr, &elapsed, (x, 12, CLOCK_X + 14 - x), 12, Semibold, Left);
    }
  }
  icon_color(model.sound_open(), ACCENT);
  paint_speaker(cr, f64::from(AUDIO_X + UTILITY_WIDTH / 2), 20.0)?;
  icon_color(
    model.panel == Panel::Music && !model.sound_open(),
    model.music_accent(),
  );
  let music = f64::from(MUSIC_X + UTILITY_WIDTH / 2);
  cr.new_sub_path();
  cr.arc(music - 2.0, 24.0, 3.0, 0.0, TAU);
  cr.fill()?;
  cr.move_to(music + 0.5, 24.0);
  cr.line_to(music + 0.5, 13.0);
  cr.curve_to(music + 1.5, 15.0, music + 4.0, 15.0, music + 4.5, 18.0);
  cr.stroke()?;
  Ok(())
}

fn paint_bar(cr: &Context, model: &Model) -> cairo::Result<()> {
  paint_bar_background(cr, model)?;
  paint_bar_header(cr, model)?;
  if model.panel != Panel::None {
    paint_panel(cr, model)?;
  }
  if let Some((_, volume)) = model.volume_feedback {
    let left = PANEL_X + 15;
    let x = left + 25;
    let y = model.panel_bottom();
    let width = PANEL_WIDTH - 30 - 25 - 52;
    let text = if volume.muted {
      "Muted".into()
    } else {
      format!("{}%", volume.percent)
    };
    color(cr, TEXT, 1.0);
    paint_speaker(cr, f64::from(left + 7), f64::from(y + 14))?;
    label(cr, &text, (x + width + 6, y + 5, 46), 13, Semibold, Right);
    fill_round(cr, (x, y + 12, width, 5), 2.5, 0x45475a, 1.0)?;
    let filled = width * i32::from(volume.percent.min(100)) / 100;
    if filled > 0 {
      let radius = 2.5_f64.min(f64::from(filled) / 2.0);
      let ink = if volume.muted { 0x7f849c } else { ACCENT };
      fill_round(cr, (x, y + 12, filled, 5), radius, ink, 1.0)?;
    }
  }
  Ok(())
}

use super::*;
use crate::media::{
  Playback,
  catalog::{Link, Page, Source},
};

const DESTINATIONS: [(&str, &str); 6] = [
  ("Home", "FEmusic_home"),
  ("Explore", "FEmusic_explore"),
  ("History", "FEmusic_history"),
  ("Liked songs", "VLLM"),
  ("Albums", "FEmusic_liked_albums"),
  ("Artists", "FEmusic_library_corpus_track_artists"),
];
pub(super) const PLAYLIST_Y: i32 = LIST_Y + 78;
const TILE: i32 = 105;

pub(super) fn library(cr: &Context, model: &Model) -> cairo::Result<()> {
  for (i, (title, _)) in DESTINATIONS.iter().enumerate() {
    let x = TAB_START + i as i32 % 3 * TILE;
    let y = LIST_Y + i as i32 / 3 * 36;
    let rect = (x, y, TILE - 5, 31);
    fill_round(
      cr,
      rect,
      8.,
      model.music_accent(),
      if model.hovering(rect) { 0.25 } else { 0.09 },
    )?;
    color(cr, TEXT, 1.);
    label(cr, title, (x, y + 7, TILE - 5), 13, Medium, Center);
  }
  Ok(())
}

#[derive(Clone)]
pub enum Row {
  Link(Link),
  Song(Song),
  Heading(String),
}
impl Row {
  pub(super) fn art(&self) -> &str {
    match self {
      Self::Link(l) => &l.art,
      Self::Song(s) => &s.art,
      Self::Heading(_) => "",
    }
  }
}

struct CachedPage {
  source: Source,
  loaded: Instant,
  rows: Vec<Row>,
  next: Option<String>,
  paged: bool,
  scroll: Scroll,
}

#[derive(Default)]
pub struct Browser {
  pub rows: Vec<Row>,
  history: Vec<(String, Source)>,
  recent: VecDeque<CachedPage>,
  loaded: Option<Instant>,
  cursor: usize,
  next: Option<String>,
  paged: bool,
  pub loading: bool,
  /// The previous search's rows, shown until the next search replaces them.
  stale: bool,
  options: Option<(Song, Scroll, MusicTab)>,
}

impl Browser {
  pub fn invalidate(&mut self) {
    self.recent.clear();
    self.loaded = None;
  }

  fn remember(&mut self, scroll: Scroll) {
    if let Some(loaded) = self.loaded.take()
      && !self.rows.is_empty()
      && self.rows.len() <= 400
      && !self.loading
    {
      self.recent.truncate(7);
      self.recent.push_front(CachedPage {
        source: self.history[self.cursor].1.clone(),
        loaded,
        rows: self.rows.clone(),
        next: self.next.take(),
        paged: self.paged,
        scroll,
      });
    }
  }

  pub fn append(&mut self, page: Page) {
    self.loaded.get_or_insert_with(Instant::now);
    if let Some(header) = page.header
      && !header.name.is_empty()
    {
      self.history[self.cursor].0 = header.name;
    }
    self.next = page.next;
    self.paged |= self.next.is_some();
    for section in page.sections {
      if !section.name.is_empty() {
        self.rows.push(Row::Heading(section.name));
      }
      self.rows.extend(section.songs.into_iter().map(Row::Song));
      self.rows.extend(section.links.into_iter().map(Row::Link));
    }
  }

  pub(super) fn clear_search(&mut self, scroll: Scroll, keep: bool) {
    self.remember(scroll);
    let rows = if keep {
      std::mem::take(&mut self.rows)
    } else {
      Vec::new()
    };
    *self = Self {
      recent: std::mem::take(&mut self.recent),
      stale: !rows.is_empty(),
      rows,
      ..Default::default()
    };
  }

  /// Ends a load, dropping rows kept from the previous search.
  pub fn finish_load(&mut self) {
    self.loading = false;
    if std::mem::take(&mut self.stale) {
      self.rows.clear();
    }
  }

  fn playlist(&self) -> Option<&str> {
    match &self.history.get(self.cursor)?.1 {
      Source::Browse(id) if id.starts_with("VL") => Some(id),
      _ => None,
    }
  }

  fn play(&self, row: Option<usize>, shuffle: bool) -> Option<Action> {
    let all = row.is_none() || self.playlist().is_some();
    let row = row.unwrap_or(0);
    let mut songs = Vec::new();
    let mut index = 0;
    for (i, item) in self.rows.iter().enumerate() {
      if let Row::Song(song) = item {
        if i == row {
          index = songs.len();
        }
        songs.push(song.clone());
      } else if !all && i < row {
        songs.clear();
      } else if !all && !songs.is_empty() {
        break;
      }
    }
    if songs.is_empty() {
      return None;
    }
    let playlist = self.playlist().filter(|_| self.paged).map(str::to_owned);
    Some(Action::Playback(Playback::Play(
      songs, index, shuffle, playlist,
    )))
  }
}

impl Model {
  pub(super) fn library_hit(&mut self, x: i32, y: i32) -> Option<Action> {
    if y < PLAYLIST_Y {
      let col = (x - TAB_START) / TILE;
      if col >= 3 {
        return None;
      }
      if !self.signed_in && (y >= LIST_Y + 36 || col == 2) {
        return Some(Action::SignIn);
      }
      let (name, id) = DESTINATIONS.get(((y - LIST_Y) / 36 * 3 + col) as usize)?;
      return Some(self.navigate(name.to_string(), Source::Browse(id.to_string())));
    }
    let list = self.playlists.get(self.list_row_at(y)?)?.clone();
    if x >= PLAYER_X - 46 {
      let id = format!("VL{}", list.id.trim_start_matches("VL"));
      return Some(self.navigate(list.name, Source::Browse(id)));
    }
    self
      .selected_playlist
      .as_ref()
      .is_none_or(|a| a.id != list.id)
      .then_some(Action::Play(list))
  }

  pub fn navigate(&mut self, title: String, source: Source) -> Action {
    let b = &mut self.browser;
    b.remember(if self.music_tab == MusicTab::Search {
      self.scroll
    } else {
      self.catalog_scroll
    });
    if self.music_tab == MusicTab::Playlists {
      b.history.clear();
    }
    b.history.truncate(b.cursor + 1);
    if b.history.last().is_none_or(|r| r.1 != source) {
      b.history.push((title, source));
    }
    b.cursor = b.history.len() - 1;
    self.show_catalog()
  }

  fn show_catalog(&mut self) -> Action {
    let action = self.reload_catalog();
    let b = &mut self.browser;
    if let Some(i) = b
      .recent
      .iter()
      .position(|p| p.source == b.history[b.cursor].1)
      && let Some(page) = b.recent.remove(i)
      && page.loaded.elapsed() < Duration::from_secs(120)
    {
      b.rows = page.rows;
      b.stale = false;
      b.loaded = Some(page.loaded);
      b.paged = page.paged;
      b.next = page.next;
      self.scroll = page.scroll;
      self.catalog_scroll = page.scroll;
    }
    action
  }

  pub fn reload_catalog(&mut self) -> Action {
    self.catalog_scroll = Scroll::default();
    self.music_tab = MusicTab::Search;
    self.search_pending = None;
    self.search_status = None;
    self.search_revision += 1;
    self.reset_music_scroll();
    self.clear_search_focus();
    self.add_feedback = None;
    let b = &mut self.browser;
    b.options = None;
    b.next = None;
    b.loading = false;
    b.loaded = None;
    b.paged = false;
    if !b.stale {
      b.rows.clear();
    }
    self.search_query = match &b.history[b.cursor].1 {
      Source::Search(q) => q.clone(),
      _ => {
        // Only browsed pages slide in, since sliding would shake the search field.
        self.list_started = Some(Instant::now());
        String::new()
      }
    };
    self.search_cursor = self.search_query.len();
    Action::Catalog
  }

  pub fn catalog_request(&mut self) -> Option<(Source, Option<String>)> {
    if !self.wide_music()
      || self.music_tab != MusicTab::Search
      || self.playlist_target.is_some()
      || self.browser.loading
      || self.browser.options.is_some()
    {
      return None;
    }
    let b = &self.browser;
    let source = b.history.get(b.cursor)?.1.clone();
    if !b.stale
      && !b.rows.is_empty()
      && (b.next.is_none() || self.passing_rows().end + 2 < b.rows.len())
    {
      return None;
    }
    if self.search_status.is_some() {
      return None;
    }
    self.browser.loading = true;
    Some((source, self.browser.next.take()))
  }

  pub(super) fn queue_options(&mut self, index: usize) -> Option<Action> {
    let song = crate::media::queued_song(index, self.track.queue.get(index)?)?;
    self.browser.options = Some((song, self.scroll, MusicTab::Queue));
    self.music_tab = MusicTab::Search;
    self.scroll = Scroll::default();
    self.search_row = None;
    None
  }

  pub(super) fn close_options(&mut self) -> bool {
    if let Some((_, scroll, tab)) = self.browser.options.take() {
      self.music_tab = tab;
      self.scroll = scroll;
      true
    } else {
      false
    }
  }

  fn choose_playlist(&mut self, song: Song) -> Action {
    self.playlist_target = Some(PlaylistTarget {
      tab: self.music_tab,
      song,
      results_scroll: self.scroll,
      search_row: self.search_row.take(),
    });
    self.music_tab = MusicTab::Search;
    self.add_feedback = None;
    self.scroll = Scroll::default();
    Action::SmallCovers
  }

  fn track_actions(
    &self,
    song: &Song,
    tab: MusicTab,
  ) -> impl Iterator<Item = (usize, &'static str)> {
    let queue = tab == MusicTab::Queue;
    [
      (!queue).then_some("Add to queue"),
      self.signed_in.then_some("Add to playlist"),
      Some("Copy song link"),
      (!song.artist.is_empty()).then_some("Search for artist"),
      (!queue && self.signed_in && self.browser.playlist().is_some())
        .then_some("Remove from playlist"),
    ]
    .into_iter()
    .enumerate()
    .filter_map(|(i, name)| Some((i, name?)))
  }

  pub(super) fn catalog_hit(&mut self, x: i32, y: i32, right: bool) -> Option<Action> {
    if let Some((song, _, tab)) = self.browser.options.clone() {
      if y < RESULTS_Y {
        self.close_options();
        return Some(Action::SmallCovers);
      }
      if (y - RESULTS_Y) % RESULTS_ROW >= 30 {
        return None;
      }
      let (action, _) = self
        .track_actions(&song, tab)
        .nth(((y - RESULTS_Y) / RESULTS_ROW) as usize)?;
      self.close_options();
      return match action {
        0 => {
          self.add_feedback = Some("Added to queue".into());
          Some(Action::Playback(Playback::Append(song)))
        }
        1 => Some(self.choose_playlist(song)),
        2 => Some(Action::CopySong(song.id)),
        3 if !song.artist.is_empty() => {
          Some(self.navigate(song.artist.clone(), Source::Search(song.artist)))
        }
        4 => {
          self.confirmation = Some(MusicConfirmation::RemoveTrack(Removal {
            playlist: self.browser.playlist()?.trim_start_matches("VL").into(),
            song: song.id,
            title: song.title,
          }));
          None
        }
        _ => None,
      };
    }
    if y < RESULTS_Y {
      self.clear_search_focus();
      if self.browsing() {
        if x < TAB_START + 34 {
          if self.browser.cursor == 0 {
            return self.music_tab_shortcut(0);
          }
          self.browser.remember(self.scroll);
          self.browser.cursor -= 1;
          return Some(self.show_catalog());
        } else if x < TAB_START + 68 {
          if self.browser.cursor + 1 >= self.browser.history.len() {
            return None;
          }
          self.browser.remember(self.scroll);
          self.browser.cursor += 1;
          return Some(self.show_catalog());
        } else if x < PLAYER_X - 43 {
          return None;
        }
        self.search_status = None;
        return Some(self.reload_catalog());
      }
      let query = self.search_query.trim();
      return (x >= PLAYER_X - 36 && !query.is_empty()).then(|| Action::Search(query.into()));
    }
    if y >= SEARCH_END && self.browsing() {
      return (x < MUSIC_LEFT + 190)
        .then(|| self.browser.play(None, x >= MUSIC_LEFT + 100))
        .flatten();
    }
    let row = self.list_row_at(y)?;
    match self.browser.rows.get(row)? {
      Row::Heading(_) => None,
      Row::Link(link) => Some(self.navigate(link.name.clone(), Source::Browse(link.id.clone()))),
      Row::Song(song) if right || x >= PLAYER_X - 42 => {
        self.browser.options = Some((song.clone(), self.scroll, self.music_tab));
        self.scroll = Scroll::default();
        self.search_row = None;
        None
      }
      Row::Song(song) if self.signed_in && x >= SAVE_X - 18 && !self.adding_song => {
        Some(self.choose_playlist(song.clone()))
      }
      Row::Song(_) => self.browser.play(Some(row), false),
    }
  }

  pub fn browsing(&self) -> bool {
    matches!(
      self.browser.history.get(self.browser.cursor),
      Some((_, Source::Browse(_)))
    )
  }
  pub(super) fn active_music_tab(&self) -> MusicTab {
    if self
      .browser
      .options
      .as_ref()
      .is_some_and(|(_, _, tab)| *tab == MusicTab::Queue)
      || self
        .playlist_target
        .as_ref()
        .is_some_and(|target| target.tab == MusicTab::Queue)
    {
      MusicTab::Queue
    } else if self.music_tab == MusicTab::Search && self.browsing() {
      MusicTab::Playlists
    } else {
      self.music_tab
    }
  }

  pub(super) fn options_open(&self) -> bool {
    self.browser.options.is_some()
  }
}

pub(super) fn paint(cr: &Context, m: &Model, clip: (i32, i32, i32, i32)) -> cairo::Result<()> {
  let left = MUSIC_LEFT;
  let width = PLAYER_X - left - 8;
  let b = &m.browser;
  let button = |name: &str, x, y, w| {
    let rect = (x, y, w, 30);
    fill_round(
      cr,
      rect,
      7.,
      m.music_accent(),
      if m.hovering(rect) { 0.26 } else { 0.12 },
    )?;
    color(cr, m.music_accent(), 1.);
    label(cr, name, (x, y + 7, w), 13, Semibold, Center);
    Ok::<_, cairo::Error>(())
  };
  if let Some((song, _, tab)) = &b.options {
    color(cr, TEXT, 1.);
    label(
      cr,
      &format!("‹   {}", song.title),
      (left, LIST_Y + 6, width),
      14,
      Semibold,
      Left,
    );
    for (i, (_, name)) in m.track_actions(song, *tab).enumerate() {
      button(name, left, RESULTS_Y + i as i32 * RESULTS_ROW, width)?;
    }
    return Ok(());
  }
  if m.browsing() {
    button("‹", TAB_START, LIST_Y, 30)?;
    if b.cursor + 1 < b.history.len() {
      button("›", TAB_START + 34, LIST_Y, 30)?;
    }
    button("↻", PLAYER_X - 40, LIST_Y, 32)?;
    color(cr, TEXT, 1.);
    label(
      cr,
      &b.history[b.cursor].0,
      (left + 66, LIST_Y + 6, width - 106),
      14,
      Semibold,
      Left,
    );
  } else {
    paint_search_field(cr, m)?;
  }
  if let Some(status) = m
    .search_status
    .as_deref()
    .or((b.loading && b.rows.is_empty()).then_some("Loading…"))
  {
    color(cr, DIM, 1.);
    label(cr, status, (left, RESULTS_Y, width), 13, Normal, Left);
  }
  paint_scrolled(cr, m, clip, b.rows.iter(), |row, y, item| {
    let (name, detail, action) = match item {
      Row::Heading(name) => {
        color(cr, m.music_accent(), 1.);
        label(cr, name, (left, y + 13, width), 14, Bold, Left);
        return Ok(());
      }
      Row::Song(s) => (&s.title, &s.artist, false),
      Row::Link(l) => (&l.name, &l.subtitle, true),
    };
    let rect = (left - 4, y, width + 4, RESULTS_ROW - 2);
    if m.search_row == Some(row) || m.hovering(rect) {
      fill_round(cr, rect, 6., m.music_accent(), 0.17)?;
    }
    picture(
      cr,
      m.small_covers.get(item.art()).and_then(Option::as_ref),
      left,
      y + 5,
      32,
      "♪",
    )?;
    color(cr, TEXT, 1.);
    let text_width = width - if action { 66 } else { 120 };
    row_title(
      cr,
      m,
      name,
      (left + 39, y + 4, text_width),
      y,
      RESULTS_ROW,
      Semibold,
    )?;
    color(cr, DIM, 1.);
    label(
      cr,
      detail,
      (left + 39, y + 23, text_width),
      11,
      Normal,
      Left,
    );
    if !action && m.signed_in {
      button("+", SAVE_X - 18, y + 6, 34)?;
    }
    button(if action { "›" } else { "…" }, PLAYER_X - 40, y + 6, 32)
  })
}

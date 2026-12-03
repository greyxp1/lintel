mod apps;
mod clipboard;
mod paint;
pub mod vault;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::process::{Command as Process, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use cairo::ImageSurface;
use gio::glib::MainContext;
use xkbcommon::xkb::keysyms;

pub use paint::{RADIUS, paint, size};

use crate::background;
use crate::pinentry::Prompt;
use crate::services::Services;
use crate::ui::{Model, Notice, image};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
  Apps,
  Clipboard,
  Passwords,
}

impl Mode {
  pub fn parse(name: &str) -> Option<Self> {
    match name {
      "apps" => Some(Self::Apps),
      "clipboard" => Some(Self::Clipboard),
      "passwords" => Some(Self::Passwords),
      _ => None,
    }
  }
}

pub enum Command {
  Activate,
  Delete,
  /// Inserts the clipboard text into the query.
  Paste,
  /// Runs a vault action by its index in `vault::ACTIONS`.
  Perform(usize),
  Previews,
  /// Renders icons and previews again for a new output scale.
  Scale,
}

pub struct Key<'a> {
  pub sym: u32,
  pub text: &'a str,
  pub ctrl: bool,
  pub alt: bool,
  pub shift: bool,
}

impl Key<'_> {
  fn printable(&self) -> bool {
    !self.ctrl && !self.alt && !self.text.is_empty() && !self.text.chars().any(char::is_control)
  }

  fn paste(&self) -> bool {
    match self.sym {
      keysyms::KEY_v => self.ctrl,
      keysyms::KEY_Insert => self.shift,
      _ => false,
    }
  }

  /// The key symbol with `Ctrl+L` and `Ctrl+H` standing in for Enter and Escape.
  pub fn sym(&self) -> u32 {
    match self.sym {
      keysyms::KEY_l if self.ctrl => keysyms::KEY_Return,
      keysyms::KEY_h if self.ctrl => keysyms::KEY_Escape,
      sym => sym,
    }
  }
}

/// A decoded clipboard image keyed by entry ID and size in device pixels.
type ImageKey = (u64, u32, u32);

// Large previews beyond this many bytes are dropped unless the view still shows them.
const IMAGE_BUDGET: u64 = 96 << 20;

enum Step {
  List,
  /// The chosen login with the list query and selection to restore.
  Actions(vault::Login, String, usize),
  Wipe,
}

#[derive(PartialEq)]
enum Status {
  Ready,
  Loading,
  Unlocking,
  Failed(String),
}

struct View {
  mode: Mode,
  initial: String,
  query: String,
  /// A byte offset into the query.
  cursor: usize,
  matches: Vec<usize>,
  selected: usize,
  offset: usize,
  hover: Option<usize>,
  scroll: f64,
  step: Step,
  status: Status,
  /// A pinentry request from `rbw unlock`, cancelled when dropped.
  prompt: Option<Prompt>,
}

impl View {
  /// Replaces the query with the cursor at its end, returning the previous query.
  fn set_query(&mut self, query: String) -> String {
    self.cursor = query.len();
    std::mem::replace(&mut self.query, query)
  }

  fn rows_visible(&self) -> bool {
    self.prompt.is_none() && !matches!(self.status, Status::Failed(_)) && !self.matches.is_empty()
  }

  fn selected_row(&self) -> Option<usize> {
    self
      .rows_visible()
      .then(|| self.matches.get(self.selected).copied())
      .flatten()
  }
}

/// The stable identity of a listed item, which survives reloads that reorder the list.
#[derive(PartialEq)]
enum Item {
  App(String),
  Clip(u64),
  Login(String),
}

#[derive(Default)]
pub struct Picker {
  view: Option<View>,
  session: u64,
  unmapped: Option<mpsc::Sender<()>>,
  pub scale: i32,
  apps: Vec<apps::App>,
  apps_loading: bool,
  apps_stale: bool,
  /// Read the first time the app picker opens.
  launches: Option<apps::Launches>,
  icons: HashMap<String, Option<ImageSurface>>,
  icon_size: i32,
  clips: Vec<clipboard::Clip>,
  clips_loaded: bool,
  /// Bumped by every refresh and removal so older listings are discarded.
  clipboard_gen: u64,
  images: HashMap<ImageKey, Option<ImageSurface>>,
  images_pending: HashSet<ImageKey>,
  /// Whether a large preview is decoding, so fast scrolling decodes one full image at a time.
  focus_decoding: bool,
  /// Full text of entries, which `cliphist list` shortens to one line.
  texts: HashMap<u64, String>,
  texts_pending: HashSet<u64>,
  logins: Vec<vault::Login>,
  favicons: HashMap<String, ImageSurface>,
  favicons_pending: HashSet<String>,
  /// Hosts without an icon, while failed requests are retried the next time the vault loads.
  favicons_missing: HashSet<String>,
  favicon_size: i32,
}

impl Picker {
  pub fn pending_unmap(&self) -> Option<u64> {
    self.unmapped.as_ref().map(|_| self.session)
  }

  pub fn unmapped(&mut self, session: u64) {
    if self.session == session
      && let Some(waiter) = self.unmapped.take()
    {
      let _ = waiter.send(());
    }
  }

  pub fn visible(&self) -> bool {
    self.view.is_some()
  }

  pub fn close(&mut self) {
    self.view = None;
    self.unmapped = None;
    self.session += 1;
  }

  fn open(&mut self, mode: Mode, search: &str) {
    let ready = match mode {
      Mode::Apps => !self.apps.is_empty(),
      Mode::Clipboard => self.clips_loaded,
      Mode::Passwords => false,
    };
    match mode {
      Mode::Apps if self.launches.is_none() => self.launches = Some(apps::Launches::load()),
      Mode::Passwords => self.logins.clear(),
      _ => {}
    }
    self.unmapped = None;
    self.session += 1;
    self.view = Some(View {
      mode,
      initial: search.to_owned(),
      query: search.to_owned(),
      cursor: search.len(),
      matches: Vec::new(),
      selected: 0,
      offset: 0,
      hover: None,
      scroll: 0.0,
      step: Step::List,
      prompt: None,
      status: if ready {
        Status::Ready
      } else {
        Status::Loading
      },
    });
    self.refilter(false);
  }

  /// Drops decoded images the view no longer shows once they take too much memory.
  fn trim_images(&mut self) {
    let bytes: u64 = self
      .images
      .keys()
      .map(|&(_, width, height)| u64::from(width) * u64::from(height) * 4)
      .sum();
    if bytes <= IMAGE_BUDGET {
      return;
    }
    let wanted: HashSet<ImageKey> = match &self.view {
      Some(view) if view.mode == Mode::Clipboard => {
        let (rows, focus, _) = paint::previews(self, view);
        rows.into_iter().chain(focus).collect()
      }
      _ => HashSet::new(),
    };
    self.images.retain(|key, _| wanted.contains(key));
  }

  fn set_status(&mut self, status: Status) {
    self.reload(|picker| picker.status(status));
  }

  /// Sets the status without filtering again, for changes made inside `reload`.
  fn status(&mut self, status: Status) {
    if let Some(view) = &mut self.view {
      view.status = status;
    }
  }

  /// Applies a change to the listed items or status, keeping the same item selected when it
  /// remains listed and the same row otherwise.
  fn reload(&mut self, change: impl FnOnce(&mut Self)) {
    let item = self.selected_item();
    change(self);
    self.refilter(true);
    if let Some(row) = item.and_then(|item| self.row_of(&item)) {
      self.select(row as isize);
    }
  }

  fn selected_item(&self) -> Option<Item> {
    let view = self.view.as_ref()?;
    let index = *view.matches.get(view.selected)?;
    match (&view.step, view.mode) {
      (Step::List, Mode::Apps) => Some(Item::App(self.apps.get(index)?.id.clone())),
      (Step::List, Mode::Clipboard) => Some(Item::Clip(self.clips.get(index)?.id)),
      (Step::List, Mode::Passwords) => Some(Item::Login(self.logins.get(index)?.id.clone())),
      _ => None,
    }
  }

  fn row_of(&self, item: &Item) -> Option<usize> {
    let view = self
      .view
      .as_ref()
      .filter(|view| matches!(view.step, Step::List))?;
    view.matches.iter().position(|&index| match item {
      Item::App(id) => self.apps.get(index).is_some_and(|app| app.id == *id),
      Item::Clip(id) => self.clips.get(index).is_some_and(|clip| clip.id == *id),
      Item::Login(id) => self.logins.get(index).is_some_and(|login| login.id == *id),
    })
  }

  fn showing(&self, mode: Mode) -> bool {
    self.view.as_ref().is_some_and(|view| view.mode == mode)
  }

  fn refilter(&mut self, keep: bool) {
    let Some(view) = &mut self.view else {
      return;
    };
    view.matches = match (&view.step, view.mode) {
      (Step::Wipe, _) => Vec::new(),
      (Step::Actions(..), _) => {
        let actions = vault::ACTIONS.map(|(_, name)| Haystack::new([(name, 1, true)]));
        ranked(&view.query, actions.iter().map(|action| (action, 0)))
      }
      // Entry names stay hidden until the vault is known to be unlocked.
      (_, Mode::Passwords) if view.status != Status::Ready => Vec::new(),
      (_, Mode::Apps) => {
        let launches = self.launches.as_ref();
        let rank = |app: &apps::App| launches.map_or(0, |launches| launches.rank(&app.id));
        ranked(
          &view.query,
          self.apps.iter().map(|app| (&app.search, rank(app))),
        )
      }
      (_, Mode::Clipboard) => ranked(&view.query, self.clips.iter().map(|clip| (&clip.search, 0))),
      (_, Mode::Passwords) => ranked(
        &view.query,
        self.logins.iter().map(|login| (&login.search, 0)),
      ),
    };
    view.hover = None;
    if keep {
      let selected = view.selected as isize;
      self.select(selected);
    } else {
      view.selected = 0;
      view.offset = 0;
    }
  }

  /// Selects row `index`, scrolling as little as possible to show it.
  fn select(&mut self, index: isize) {
    let Some(view) = &self.view else {
      return;
    };
    let (selected, offset) = paint::reveal(view, index);
    if let Some(view) = &mut self.view {
      view.selected = selected;
      view.offset = offset;
    }
  }

  fn back(&mut self) {
    let Some(view) = &mut self.view else {
      return;
    };
    match std::mem::replace(&mut view.step, Step::List) {
      Step::List => self.close(),
      Step::Actions(login, query, selected) => {
        view.set_query(query);
        self.refilter(false);
        // A vault sync may have reordered the list while the actions were shown.
        let row = self.row_of(&Item::Login(login.id)).unwrap_or(selected);
        self.select(row as isize);
      }
      Step::Wipe => self.refilter(true),
    }
  }

  /// Edits the query, returning whether it or the cursor changed.
  fn edit(&mut self, edit: impl FnOnce(&mut String, &mut usize)) -> bool {
    let Some(view) = self
      .view
      .as_mut()
      .filter(|view| !matches!(view.step, Step::Wipe))
    else {
      return false;
    };
    let previous = (view.query.len(), view.cursor);
    edit(&mut view.query, &mut view.cursor);
    if view.query.len() != previous.0 {
      self.refilter(false);
      return true;
    }
    view.cursor != previous.1
  }

  /// Inserts clipboard text at the cursor, with line breaks and tabs as spaces.
  pub fn paste(&mut self, text: &str) -> bool {
    let text = text.replace(char::is_control, " ");
    self.edit(|query, cursor| crate::line::insert(query, cursor, &text))
  }

  pub fn key(&mut self, key: Key) -> (bool, Option<Command>) {
    let sym = key.sym();
    let Some(view) = &mut self.view else {
      return (false, None);
    };
    if let Some(prompt) = &mut view.prompt {
      let input = &mut prompt.input;
      match sym {
        keysyms::KEY_Escape => self.close(),
        keysyms::KEY_Return | keysyms::KEY_KP_Enter => {
          if let Some(prompt) = view.prompt.take() {
            prompt.submit();
          }
        }
        keysyms::KEY_BackSpace => input.pop(),
        keysyms::KEY_u if key.ctrl => input.clear(),
        _ if key.printable() => {
          input.push(key.text);
        }
        _ => return (false, None),
      }
      return (true, None);
    }
    let list = matches!(view.step, Step::List);
    let clipboard = list && view.mode == Mode::Clipboard;
    let empty = view.query.is_empty();
    let rows = paint::visible(view, view.offset) as isize;
    let previous = (view.selected, view.offset);
    let movement = match sym {
      keysyms::KEY_Up | keysyms::KEY_ISO_Left_Tab => Some(-1),
      keysyms::KEY_Down | keysyms::KEY_Tab => Some(1),
      keysyms::KEY_p if key.ctrl => Some(-1),
      // Ctrl+K moves up only when there is nothing after the cursor for it to delete.
      keysyms::KEY_k if key.ctrl && view.cursor == view.query.len() => Some(-1),
      keysyms::KEY_n | keysyms::KEY_j if key.ctrl => Some(1),
      keysyms::KEY_Page_Up => Some(-rows),
      keysyms::KEY_Page_Down => Some(rows),
      _ => None,
    };
    let changed = if let Some(delta) = movement {
      self.select(previous.0 as isize + delta);
      self
        .view
        .as_ref()
        .is_some_and(|view| previous != (view.selected, view.offset))
    } else {
      match sym {
        keysyms::KEY_Escape => {
          self.back();
          true
        }
        keysyms::KEY_Return | keysyms::KEY_KP_Enter => return (false, Some(Command::Activate)),
        keysyms::KEY_BackSpace if empty && !list => {
          self.back();
          true
        }
        _ if key.paste() => return (false, Some(Command::Paste)),
        keysyms::KEY_1 if key.alt && clipboard => return (false, Some(Command::Delete)),
        keysyms::KEY_0 if key.alt && clipboard && !self.clips.is_empty() => {
          view.step = Step::Wipe;
          view.hover = None;
          true
        }
        keysyms::KEY_1..=keysyms::KEY_4 if key.alt && view.mode == Mode::Passwords => {
          return (
            false,
            Some(Command::Perform((sym - keysyms::KEY_1) as usize)),
          );
        }
        _ => {
          let text = if key.alt { "" } else { key.text };
          self.edit(|query, cursor| {
            crate::line::key(query, cursor, sym, key.ctrl, text);
          })
        }
      }
    };
    let previews = changed && self.showing(Mode::Clipboard);
    (changed, previews.then_some(Command::Previews))
  }

  /// Updates hover from a pointer position relative to the card.
  pub fn hover(&mut self, pointer: Option<(f64, f64)>) -> bool {
    let Some(view) = &self.view else {
      return false;
    };
    let hover = pointer.and_then(|(x, y)| paint::row_at(view, x, y));
    let Some(view) = &mut self.view else {
      return false;
    };
    std::mem::replace(&mut view.hover, hover) != hover
  }

  /// Handles a primary click relative to the card.
  pub fn click(&mut self, x: f64, y: f64) -> Option<Command> {
    let view = self.view.as_ref()?;
    if matches!(view.step, Step::Wipe) {
      return match paint::wipe_button(view, x, y)? {
        true => Some(Command::Activate),
        false => {
          self.back();
          None
        }
      };
    }
    let row = paint::row_at(view, x, y)?;
    self.view.as_mut()?.selected = row;
    Some(Command::Activate)
  }

  pub fn scroll(&mut self, amount: f64) -> bool {
    let Some(view) = &mut self.view else {
      return false;
    };
    // Wheel notches arrive as 15 units, touchpads as many smaller steps.
    view.scroll += amount;
    let rows = (view.scroll / 15.0).trunc();
    view.scroll -= rows * 15.0;
    let Some(view) = &self.view else {
      return false;
    };
    let last = paint::last_offset(view);
    let offset = (view.offset as isize + rows as isize).clamp(0, last as isize) as usize;
    if offset == view.offset {
      return false;
    }
    let visible = paint::visible(view, offset);
    let Some(view) = &mut self.view else {
      return false;
    };
    view.offset = offset;
    view.selected = view.selected.clamp(offset, offset + visible - 1);
    true
  }
}

/// Lowercase search fields with a weight and whether they allow scattered matches.
#[derive(Clone, PartialEq)]
pub struct Haystack(Vec<(String, i32, bool)>);

impl Haystack {
  fn new<'a>(fields: impl IntoIterator<Item = (&'a str, i32, bool)>) -> Self {
    Self(
      fields
        .into_iter()
        .filter(|(text, ..)| !text.is_empty())
        .map(|(text, weight, fuzzy)| (text.to_lowercase(), weight, fuzzy))
        .collect(),
    )
  }

  /// Every token must match some field. Exact, prefix and word matches rank first.
  fn score(&self, tokens: &[&str]) -> Option<i32> {
    tokens
      .iter()
      .map(|token| {
        self
          .0
          .iter()
          .filter_map(|(text, weight, fuzzy)| Some(field_score(token, text, *fuzzy)? * weight))
          .max()
      })
      .sum()
  }
}

/// Orders matching items by score, then by preference such as app launch history, then by index.
fn ranked<'a>(query: &str, items: impl Iterator<Item = (&'a Haystack, u32)>) -> Vec<usize> {
  use std::cmp::Reverse;
  let query = query.to_lowercase();
  let tokens: Vec<_> = query.split_whitespace().collect();
  let mut scored: Vec<_> = items
    .enumerate()
    .filter_map(|(index, (item, preference))| {
      Some((Reverse(item.score(&tokens)?), Reverse(preference), index))
    })
    .collect();
  scored.sort_unstable();
  scored.into_iter().map(|(.., index)| index).collect()
}

fn field_score(token: &str, text: &str, fuzzy: bool) -> Option<i32> {
  if let Some(position) = text.find(token) {
    let word = text[..position]
      .chars()
      .next_back()
      .is_none_or(|previous| !previous.is_alphanumeric());
    let bonus = match () {
      () if text.len() == token.len() => 3000,
      () if position == 0 => 2000,
      () if word => 1000,
      () => 0,
    };
    return Some(1000 + bonus - position.min(500) as i32);
  }
  if !fuzzy {
    return None;
  }
  let mut wanted = token.chars();
  let mut next = wanted.next()?;
  let (mut matched, mut score, mut first, mut last) = (0, 0, 0, 0);
  let mut previous = None;
  for (index, character) in text.chars().enumerate() {
    if character == next {
      score += 10;
      if previous.is_none_or(|c: char| !c.is_alphanumeric()) {
        score += 15;
      }
      if matched == 0 {
        first = index;
      } else if last + 1 == index {
        score += 20;
      }
      matched += 1;
      let Some(letter) = wanted.next() else {
        let span = index - first;
        return (span < matched * 3 + 2).then(|| score - (span + 1 - matched) as i32);
      };
      next = letter;
      last = index;
    }
    previous = Some(character);
  }
  None
}

fn run(program: &str, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, String> {
  let mut command = Process::new(program);
  command.args(args);
  output(command, input)
}

fn output(command: Process, input: Option<&[u8]>) -> Result<Vec<u8>, String> {
  let program = command.get_program().to_string_lossy().into_owned();
  let output = crate::process::output(command, input)
    .map_err(|error| format!("Could not run {program}: {error}"))?;
  crate::process::stdout(&program, output)
}

fn copy(data: &[u8], trim: bool) -> Result<(), String> {
  // The forked clipboard server would otherwise hold output pipes open.
  let mut child = Process::new("wl-copy")
    .args(trim.then_some("--trim-newline"))
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .map_err(|error| format!("Could not run wl-copy: {error}"))?;
  if let Some(mut stdin) = child.stdin.take() {
    let _ = stdin.write_all(data);
  }
  match child.wait() {
    Ok(status) if status.success() => Ok(()),
    _ => Err("Could not copy to the clipboard".into()),
  }
}

pub struct Controller {
  model: Rc<RefCell<Model>>,
  refresh: Rc<dyn Fn()>,
  services: Rc<Services>,
  saving_launches: Cell<bool>,
  pending_launches: Cell<bool>,
}

impl Controller {
  pub fn new(model: Rc<RefCell<Model>>, refresh: Rc<dyn Fn()>, services: Rc<Services>) -> Rc<Self> {
    Rc::new(Self {
      model,
      refresh,
      services,
      saving_launches: Cell::new(false),
      pending_launches: Cell::new(false),
    })
  }

  pub fn toggle(self: &Rc<Self>, mode: Mode, search: &str) {
    let mut model = self.model.borrow_mut();
    let picker = &mut model.picker;
    let opened = match &mut picker.view {
      Some(view) if view.mode == mode => {
        if search.is_empty() || search == view.initial {
          picker.close();
        } else {
          view.initial = search.to_owned();
          view.set_query(search.to_owned());
          view.step = Step::List;
          picker.refilter(false);
        }
        false
      }
      _ => {
        picker.open(mode, search);
        true
      }
    };
    drop(model);
    if opened {
      match mode {
        Mode::Apps => self.load_apps(),
        Mode::Clipboard => self.load_clips(),
        Mode::Passwords => self.load_logins(),
      }
    }
    (self.refresh)();
    self.previews();
  }

  pub fn run(self: &Rc<Self>, command: Command) {
    match command {
      Command::Activate => self.activate(),
      Command::Delete => self.delete(),
      Command::Paste => self.paste(),
      Command::Perform(index) => self.perform(index),
      Command::Previews => self.previews(),
      Command::Scale => {
        self.load_apps();
        self.previews();
        self.favicons();
      }
    }
  }

  fn activate(self: &Rc<Self>) {
    let mut model = self.model.borrow_mut();
    let picker = &mut model.picker;
    let Some(view) = &mut picker.view else {
      return;
    };
    let selected = view.selected_row();
    match (&view.step, view.mode) {
      (Step::Wipe, _) => {
        picker.clips.clear();
        picker.clipboard_gen += 1;
        picker.images.clear();
        picker.texts.clear();
        picker.back();
        drop(model);
        (self.refresh)();
        let controller = self.clone();
        background(clipboard::wipe, move |result| {
          if let Err(error) = result {
            controller.notify("Could not wipe clipboard history", error);
            controller.load_clips();
          }
        });
      }
      (Step::Actions(..), _) => {
        if let Some(index) = selected {
          drop(model);
          self.perform(index);
        }
      }
      (Step::List, Mode::Apps) => {
        let Some(app) = selected.and_then(|index| picker.apps.get(index)) else {
          return;
        };
        let result = apps::launch(app);
        let id = app.id.clone();
        picker.close();
        drop(model);
        (self.refresh)();
        match result {
          Ok(()) => {
            {
              let picker = &mut self.model.borrow_mut().picker;
              let launches = picker.launches.get_or_insert_with(apps::Launches::load);
              launches.record(&id);
            }
            self.save_launches();
          }
          Err(error) => self.notify("Could not launch application", error),
        }
      }
      (Step::List, Mode::Clipboard) => {
        let Some(id) = selected
          .and_then(|index| picker.clips.get(index))
          .map(|clip| clip.id)
        else {
          return;
        };
        picker.close();
        drop(model);
        (self.refresh)();
        let controller = self.clone();
        background(
          move || clipboard::select(id),
          move |result| {
            if let Err(error) = result {
              controller.notify("Could not copy clipboard entry", error);
            }
          },
        );
      }
      (Step::List, Mode::Passwords) => {
        let Some(login) = selected.and_then(|index| picker.logins.get(index)) else {
          return;
        };
        let query = view.set_query(String::new());
        view.step = Step::Actions(login.clone(), query, view.selected);
        picker.refilter(false);
        drop(model);
        (self.refresh)();
      }
    }
  }

  /// Runs vault action `index` on the login whose actions are shown or that is selected.
  fn perform(self: &Rc<Self>, index: usize) {
    let mut model = self.model.borrow_mut();
    let picker = &mut model.picker;
    let Some(view) = picker
      .view
      .as_ref()
      .filter(|view| view.mode == Mode::Passwords)
    else {
      return;
    };
    let login = match &view.step {
      Step::Actions(login, ..) => Some(login),
      _ => view.selected_row().and_then(|row| picker.logins.get(row)),
    };
    let (Some(login), Some(&(action, _))) = (login, vault::ACTIONS.get(index)) else {
      return;
    };
    let id = login.id.clone();
    picker.close();
    let (unmapped, wait) = mpsc::channel();
    picker.unmapped = Some(unmapped);
    drop(model);
    (self.refresh)();
    let controller = self.clone();
    background(
      move || vault::perform(action, &id, &wait),
      move |result| {
        if let Err(error) = result {
          controller.notify("Password picker", error);
        }
      },
    );
  }

  /// Reads text from the clipboard into the query of the picker session that asked for it.
  fn paste(self: &Rc<Self>) {
    let session = self.model.borrow().picker.session;
    let controller = self.clone();
    background(
      || run("wl-paste", &["--no-newline", "--type", "text"], None),
      move |result| {
        let Ok(text) = result else {
          return;
        };
        let mut model = controller.model.borrow_mut();
        let picker = &mut model.picker;
        if picker.session != session || !picker.paste(&String::from_utf8_lossy(&text)) {
          return;
        }
        let previews = picker.showing(Mode::Clipboard);
        drop(model);
        (controller.refresh)();
        if previews {
          controller.previews();
        }
      },
    );
  }

  fn delete(self: &Rc<Self>) {
    let mut model = self.model.borrow_mut();
    let picker = &mut model.picker;
    let Some(index) = picker
      .view
      .as_ref()
      .filter(|view| view.mode == Mode::Clipboard && matches!(view.step, Step::List))
      .and_then(View::selected_row)
    else {
      return;
    };
    let id = picker.clips.remove(index).id;
    picker.clipboard_gen += 1;
    picker.images.retain(|key, _| key.0 != id);
    picker.texts.remove(&id);
    picker.refilter(true);
    drop(model);
    (self.refresh)();
    self.previews();
    let controller = self.clone();
    background(
      move || clipboard::delete(id),
      move |result| {
        if let Err(error) = result {
          controller.notify("Could not delete clipboard entry", error);
          controller.load_clips();
        }
      },
    );
  }

  /// Serializes launch-history writes so an older snapshot cannot overwrite a newer launch.
  fn save_launches(self: &Rc<Self>) {
    if self.saving_launches.replace(true) {
      self.pending_launches.set(true);
      return;
    }
    let Some(launches) = self.model.borrow().picker.launches.clone() else {
      self.saving_launches.set(false);
      return;
    };
    let controller = self.clone();
    background(
      move || launches.save(),
      move |result| {
        if let Err(error) = result {
          eprintln!("Save app launches: {error}");
        }
        controller.saving_launches.set(false);
        if controller.pending_launches.replace(false) {
          controller.save_launches();
        }
      },
    );
  }

  fn load_apps(self: &Rc<Self>) {
    let mut model = self.model.borrow_mut();
    let picker = &mut model.picker;
    if std::mem::replace(&mut picker.apps_loading, true) {
      picker.apps_stale = true;
      return;
    }
    let size = paint::ICON * picker.scale.max(1);
    if picker.icon_size != size {
      picker.icons.clear();
      picker.icon_size = size;
    }
    let known: HashSet<String> = picker.icons.keys().cloned().collect();
    drop(model);
    let controller = self.clone();
    background(
      move || apps::load(size, &known),
      move |(apps, icons)| {
        let mut model = controller.model.borrow_mut();
        let picker = &mut model.picker;
        picker.apps_loading = false;
        if picker.icon_size == size {
          picker.icons.extend(
            icons
              .into_iter()
              .map(|(name, art)| (name, art.and_then(image))),
          );
        }
        let showing = picker.showing(Mode::Apps);
        if showing || picker.apps != apps {
          picker.reload(|picker| {
            picker.apps = apps;
            if showing {
              picker.status(Status::Ready);
            }
          });
        }
        let again = std::mem::take(&mut picker.apps_stale);
        drop(model);
        (controller.refresh)();
        if again {
          controller.load_apps();
        }
      },
    );
  }

  fn load_clips(self: &Rc<Self>) {
    let generation = {
      let picker = &mut self.model.borrow_mut().picker;
      picker.clipboard_gen += 1;
      picker.clipboard_gen
    };
    let controller = self.clone();
    background(clipboard::list, move |result| {
      let mut model = controller.model.borrow_mut();
      let picker = &mut model.picker;
      if picker.clipboard_gen != generation {
        return;
      }
      let showing = picker.showing(Mode::Clipboard);
      match result {
        Ok(clips) => {
          let ids: HashSet<u64> = clips.iter().map(|clip| clip.id).collect();
          picker.images.retain(|key, _| ids.contains(&key.0));
          picker.texts.retain(|id, _| ids.contains(id));
          picker.reload(|picker| {
            picker.clips = clips;
            picker.clips_loaded = true;
            if showing {
              picker.status(Status::Ready);
            }
          });
        }
        Err(error) if showing => picker.set_status(Status::Failed(error)),
        Err(_) => {}
      }
      drop(model);
      (controller.refresh)();
      controller.previews();
    });
  }

  fn load_logins(self: &Rc<Self>) {
    let session = self.model.borrow().picker.session;
    let controller = self.clone();
    background(vault::unlocked, move |unlocked| {
      if unlocked {
        controller.list_logins(session);
        return;
      }
      let locked = controller.update(session, |picker| picker.set_status(Status::Unlocking));
      if !locked {
        return;
      }
      let (prompts, requests) = async_channel::unbounded();
      let asking = controller.clone();
      MainContext::default().spawn_local(async move {
        while let Ok(prompt) = requests.recv().await {
          // A prompt for a closed session is dropped, which cancels it.
          asking.update(session, |picker| {
            if let Some(view) = &mut picker.view {
              view.prompt = Some(prompt);
            }
          });
        }
      });
      let controller = controller.clone();
      background(
        move || vault::unlock(&prompts),
        move |result| match result {
          Ok(()) => controller.list_logins(session),
          Err(error) => {
            controller.update(session, |picker| {
              picker.set_status(Status::Failed(format!(
                "Could not unlock the vault: {error}"
              )));
            });
          }
        },
      );
    });
  }

  /// Shows the cached list first and replaces it once `rbw sync` finishes.
  fn list_logins(self: &Rc<Self>, session: u64) {
    // Whether the synced list was applied, so the cached one cannot override it.
    let synced = Rc::new(Cell::new(false));
    for sync in [false, true] {
      let controller = self.clone();
      let synced = synced.clone();
      background(
        move || {
          if sync {
            vault::sync();
          }
          vault::list()
        },
        move |result| {
          if synced.get() {
            return;
          }
          controller.update(session, |picker| match result {
            Ok(logins) => {
              synced.set(sync);
              picker.reload(|picker| {
                picker.logins = logins;
                picker.status(Status::Ready);
              });
            }
            Err(error) if !sync => {
              if picker
                .view
                .as_ref()
                .is_some_and(|view| view.status != Status::Ready)
              {
                picker.set_status(Status::Failed(error));
              }
            }
            Err(_) => {}
          });
          controller.favicons();
        },
      );
    }
  }

  /// Applies a vault result only while the picker session that requested it is open.
  fn update(&self, session: u64, change: impl FnOnce(&mut Picker)) -> bool {
    let mut model = self.model.borrow_mut();
    if model.picker.session != session || !model.picker.showing(Mode::Passwords) {
      return false;
    }
    change(&mut model.picker);
    drop(model);
    (self.refresh)();
    true
  }

  /// Decodes the clipboard images and text the picker shows, sharp at the output scale.
  fn previews(self: &Rc<Self>) {
    let mut model = self.model.borrow_mut();
    let picker = &mut model.picker;
    let Some(view) = picker
      .view
      .as_ref()
      .filter(|view| view.mode == Mode::Clipboard && matches!(view.step, Step::List))
    else {
      return;
    };
    let (rows, focus, text) = paint::previews(picker, view);
    let fresh =
      |key: &ImageKey| !picker.images.contains_key(key) && !picker.images_pending.contains(key);
    let rows: Vec<ImageKey> = rows.into_iter().filter(fresh).collect();
    // The entry selected once the running decode finishes is decoded next.
    let focus = focus.filter(|key| !picker.focus_decoding && fresh(key));
    let text = text.filter(|id| !picker.texts.contains_key(id) && picker.texts_pending.insert(*id));
    picker.images_pending.extend(rows.iter().chain(&focus));
    picker.focus_decoding |= focus.is_some();
    drop(model);
    if !rows.is_empty() {
      self.decode(rows, false);
    }
    if let Some(key) = focus {
      self.decode(vec![key], true);
    }
    if let Some(id) = text {
      let controller = self.clone();
      background(
        move || clipboard::text(id),
        move |text| {
          {
            let picker = &mut controller.model.borrow_mut().picker;
            picker.texts_pending.remove(&id);
            picker.texts.insert(id, text.unwrap_or_default());
          }
          (controller.refresh)();
        },
      );
    }
  }

  /// Decodes images in the background, where `focus` marks the single large preview.
  fn decode(self: &Rc<Self>, keys: Vec<ImageKey>, focus: bool) {
    let controller = self.clone();
    background(
      move || {
        keys
          .into_iter()
          .map(|key| (key, clipboard::preview(key)))
          .collect::<Vec<_>>()
      },
      move |images| {
        let mut model = controller.model.borrow_mut();
        let picker = &mut model.picker;
        for (key, art) in images {
          picker.images_pending.remove(&key);
          picker.images.insert(key, art.and_then(image));
        }
        picker.focus_decoding &= !focus;
        picker.trim_images();
        drop(model);
        (controller.refresh)();
        controller.previews();
      },
    );
  }

  /// Loads website icons for vault entries, from the disk cache or the Bitwarden icon service.
  fn favicons(self: &Rc<Self>) {
    let mut model = self.model.borrow_mut();
    let picker = &mut model.picker;
    if !picker.showing(Mode::Passwords) {
      return;
    }
    let size = paint::FAVICON * picker.scale.max(1);
    if picker.favicon_size != size {
      picker.favicons.clear();
      picker.favicons_pending.clear();
      picker.favicons_missing.clear();
      picker.favicon_size = size;
    }
    let hosts: Vec<String> = picker
      .logins
      .iter()
      .filter_map(|login| login.host.clone())
      .filter(|host| {
        !picker.favicons.contains_key(host)
          && !picker.favicons_missing.contains(host)
          && picker.favicons_pending.insert(host.clone())
      })
      .collect();
    drop(model);
    if hosts.is_empty() {
      return;
    }
    let (send, receive) = async_channel::unbounded();
    let queue = Arc::new(Mutex::new(hosts.into_iter()));
    // A few parallel requests keep a large vault quick without flooding the service.
    for _ in 0..4 {
      let (queue, send) = (queue.clone(), send.clone());
      thread::spawn(move || {
        while let Some(host) = queue.lock().ok().and_then(|mut queue| queue.next()) {
          let art = vault::favicon(&host, size as u32);
          if send.send_blocking((host, art)).is_err() {
            break;
          }
        }
      });
    }
    drop(send);
    let controller = self.clone();
    MainContext::default().spawn_local(async move {
      while let Ok(first) = receive.recv().await {
        let mut model = controller.model.borrow_mut();
        let picker = &mut model.picker;
        if picker.favicon_size != size {
          return;
        }
        // Icons read from the disk cache arrive together and are painted at once.
        for (host, art) in
          std::iter::once(first).chain(std::iter::from_fn(|| receive.try_recv().ok()))
        {
          picker.favicons_pending.remove(&host);
          let icon = match art {
            vault::Favicon::Found(art) => image(art),
            vault::Favicon::Missing => None,
            vault::Favicon::Unreachable => continue,
          };
          if let Some(icon) = icon {
            picker.favicons.insert(host, icon);
          } else {
            picker.favicons_missing.insert(host);
          }
        }
        let showing = picker.showing(Mode::Passwords);
        drop(model);
        if showing {
          (controller.refresh)();
        }
      }
    });
  }

  fn notify(&self, summary: &str, body: String) {
    self.services.notify_local(
      "picker".into(),
      Notice {
        summary: summary.into(),
        body,
        ..Notice::default()
      },
      true,
      |_| {},
    );
  }
}

use std::ops::Range;

use cairo::{Context, ImageSurface};
use pango::Alignment::{Center, Left, Right};
use pango::Weight::{Normal, Semibold};
use pango::{EllipsizeMode, WrapMode};

use super::{ImageKey, Mode, Picker, Status, Step, View, clipboard::Clip, vault};
use crate::ui::{
  ACCENT, DIM, ERROR, TEXT, color, edge_mask, fill_round, label, label_lines, picture, round,
  search_symbol, text_layout,
};

pub const RADIUS: f64 = 14.0;
pub(super) const ICON: i32 = 36;
/// Favicons sit inset on a light tile so dark logos stay visible on the dark card.
pub(super) const FAVICON: i32 = 26;
const WIDTH: i32 = 520;
const PAD: i32 = 12;
const FIELD: i32 = 50;
const LIST_Y: i32 = PAD + FIELD + 10;
const ROW: i32 = 56;
const MAX_ROWS: usize = 8;
const ROW_PAD: i32 = 14;
const CLIP_WIDTH: i32 = 960;
const CLIP_ROW: i32 = 52;
const CLIP_ROWS: i32 = 9;
const CLIP_LIST: i32 = 360;
const BADGE: (i32, i32) = (48, 34);
const CAPTION: i32 = 30;
const BUTTON: (i32, i32) = (110, 34);
const BRIGHT: u32 = 0xf5f3ff;

type Rect = (i32, i32, i32, i32);

pub(super) struct Card {
  pub width: i32,
  height: i32,
  row: i32,
  list: Rect,
  /// The preview beside the clipboard list.
  pane: Option<Rect>,
}

impl Card {
  fn rows(&self) -> usize {
    (self.list.3 / self.row) as usize
  }
}

pub(super) fn card(view: &View) -> Card {
  if view.mode == Mode::Clipboard {
    let height = CLIP_ROWS * CLIP_ROW;
    return Card {
      width: CLIP_WIDTH,
      height: LIST_Y + height + PAD,
      row: CLIP_ROW,
      list: (PAD, LIST_Y, CLIP_LIST, height),
      pane: Some((
        2 * PAD + CLIP_LIST,
        LIST_Y,
        CLIP_WIDTH - 3 * PAD - CLIP_LIST,
        height,
      )),
    };
  }
  let height = MAX_ROWS as i32 * ROW;
  Card {
    width: WIDTH,
    height: LIST_Y + height + PAD,
    row: ROW,
    list: (PAD, LIST_Y, WIDTH - 2 * PAD, height),
    pane: None,
  }
}

/// The card size for the current view, which the picker surface centers.
pub fn size(picker: &Picker) -> (i32, i32) {
  picker.view.as_ref().map_or((0, 0), |view| {
    let card = card(view);
    (card.width, card.height)
  })
}

/// How many whole rows the list shows, which paging moves by.
pub(super) fn page(view: &View) -> usize {
  card(view).rows()
}

pub(super) fn row_height(view: &View) -> f64 {
  f64::from(card(view).row)
}

/// The largest scroll offset, which shows the last row at the bottom of the list.
pub(super) fn max_scroll(view: &View) -> f64 {
  let card = card(view);
  (view.matches.len() as f64 * f64::from(card.row) - f64::from(card.list.3)).max(0.0)
}

/// The rows that overlap the list scrolled to `offset`.
fn rows(view: &View, card: &Card, offset: f64) -> Range<usize> {
  let row = f64::from(card.row);
  let first = ((offset / row).floor().max(0.0) as usize).min(view.matches.len());
  let end = ((offset + f64::from(card.list.3)) / row).ceil().max(0.0) as usize;
  first..end.min(view.matches.len()).max(first)
}

/// The rows wholly inside the list once it reaches its scroll target.
pub(super) fn full_rows(view: &View) -> Range<usize> {
  let card = card(view);
  let (row, target) = (f64::from(card.row), view.scroll.target(max_scroll(view)));
  let first = (target / row).ceil() as usize;
  let end = ((target + f64::from(card.list.3)) / row).floor() as usize;
  first..end.min(view.matches.len()).max(first)
}

/// The selection and scroll target that show row `index` whole with the least scrolling.
pub(super) fn reveal(view: &View, index: isize) -> (usize, f64) {
  let last = view.matches.len().saturating_sub(1);
  let selected = index.clamp(0, last as isize) as usize;
  let card = card(view);
  let top = selected as f64 * f64::from(card.row);
  let target = view
    .scroll
    .target(max_scroll(view))
    .min(top)
    .max(top + f64::from(card.row - card.list.3));
  (selected, target)
}

pub(super) fn row_at(view: &View, scale: i32, x: f64, y: f64) -> Option<usize> {
  if !view.rows_visible() {
    return None;
  }
  let card = card(view);
  let (left, top, width, height) = card.list;
  if !(f64::from(left)..f64::from(left + width)).contains(&x)
    || !(f64::from(top)..f64::from(top + height)).contains(&y)
  {
    return None;
  }
  let offset = crate::scroll::snap(view.scroll.offset(max_scroll(view)), f64::from(scale));
  let row = ((y - f64::from(top) + offset) / f64::from(card.row)) as usize;
  (row < view.matches.len()).then_some(row)
}

fn device(picker: &Picker, (width, height): (i32, i32)) -> (u32, u32) {
  let scale = picker.scale.max(1);
  ((width * scale) as u32, (height * scale) as u32)
}

fn cached(picker: &Picker, id: u64, size: (i32, i32)) -> Option<&ImageSurface> {
  let (width, height) = device(picker, size);
  picker.images.get(&(id, width, height))?.as_ref()
}

/// Where the selected clipboard entry is shown large.
fn focus_frame(card: &Card) -> Option<Rect> {
  card
    .pane
    .map(|(x, y, w, h)| (x + 14, y + 14, w - 28, h - 28))
}

fn selected_clip<'a>(picker: &'a Picker, view: &View) -> Option<&'a Clip> {
  view
    .matches
    .get(view.selected)
    .and_then(|&index| picker.clips.get(index))
}

/// Clipboard images the picker shows, for the visible rows and the large preview, and the entry
/// whose full text is shown.
pub(super) fn previews(
  picker: &Picker,
  view: &View,
) -> (Vec<ImageKey>, Option<ImageKey>, Option<u64>) {
  let card = card(view);
  let (width, height) = device(picker, BADGE);
  // Rows the list passes on its way to the scroll target load ahead of it.
  let max = max_scroll(view);
  let (shown, target) = (view.scroll.offset(max), view.scroll.target(max));
  let passing =
    rows(view, &card, shown.min(target)).start..rows(view, &card, shown.max(target)).end;
  let rows = view.matches[passing]
    .iter()
    .filter_map(|&index| picker.clips.get(index))
    .filter(|clip| clip.image.is_some())
    .map(|clip| (clip.id, width, height))
    .collect();
  let (mut focus, mut text) = (None, None);
  if let Some((_, _, width, height)) = focus_frame(&card)
    && let Some(clip) = selected_clip(picker, view)
  {
    if clip.image.is_some() {
      let (width, height) = device(picker, (width, height - CAPTION));
      focus = Some((clip.id, width, height));
    } else {
      text = Some(clip.id);
    }
  }
  (rows, focus, text)
}

/// The top of the wipe buttons, below the centered question.
fn button_y(card: &Card) -> i32 {
  LIST_Y + card.list.3 / 2 + 4
}

fn buttons(width: i32) -> [(i32, &'static str); 2] {
  [
    (width / 2 - 6 - BUTTON.0, "Cancel"),
    (width / 2 + 6, "Wipe"),
  ]
}

/// Whether a click landed on the confirming or the cancelling wipe button.
pub(super) fn wipe_button(view: &View, x: f64, y: f64) -> Option<bool> {
  let card = card(view);
  let top = button_y(&card);
  if !(f64::from(top)..f64::from(top + BUTTON.1)).contains(&y) {
    return None;
  }
  buttons(card.width)
    .into_iter()
    .position(|(left, _)| (f64::from(left)..f64::from(left + BUTTON.0)).contains(&x))
    .map(|index| index == 1)
}

pub fn paint(cr: &Context, picker: &Picker, opacity: f64) -> cairo::Result<()> {
  let Some(view) = &picker.view else {
    return Ok(());
  };
  let card = card(view);
  fill_round(
    cr,
    (0, 0, card.width, card.height),
    RADIUS,
    0x1e1e2e,
    opacity,
  )?;
  cr.save()?;
  cr.translate(0.5, 0.5);
  round(cr, 0, 0, card.width - 1, card.height - 1, RADIUS - 0.5);
  color(cr, ACCENT, 0.25);
  cr.set_line_width(1.0);
  cr.stroke()?;
  cr.restore()?;
  search_field(cr, view, &card)?;
  if matches!(view.step, Step::Wipe) {
    return wipe(cr, &card);
  }
  if let Some(prompt) = &view.prompt {
    color(cr, ERROR, 1.0);
    message_at(cr, &card, &prompt.error, -30, 2);
    color(cr, DIM, 1.0);
    message_at(cr, &card, &prompt.desc, 0, 3);
  } else if let Status::Failed(error) = &view.status {
    message(cr, &card, error, ERROR);
  } else if view.matches.is_empty() {
    let searching = !view.query.is_empty();
    let text = match (&view.step, view.mode) {
      _ if view.status == Status::Unlocking => "Unlocking…",
      _ if view.status != Status::Ready => "Loading…",
      (Step::Actions(..), _) => "No matching actions",
      (_, Mode::Apps) if searching => "No matching applications",
      (_, Mode::Apps) => "No applications found",
      (_, Mode::Clipboard) if !picker.clips.is_empty() => "No matching entries",
      (_, Mode::Clipboard) => "Clipboard history is empty",
      (_, Mode::Passwords) if !picker.logins.is_empty() => "No matching entries",
      (_, Mode::Passwords) => "The vault is empty",
    };
    message(cr, &card, text, DIM);
  } else {
    list(cr, picker, view, &card)?;
    if let Some((x, y, w, h)) = card.pane {
      fill_round(cr, (x, y, w, h), 10.0, 0x313244, 0.45)?;
      if let (Some(frame), Some(clip)) = (focus_frame(&card), selected_clip(picker, view)) {
        focus(cr, picker, clip, frame)?;
      }
    }
  }
  Ok(())
}

fn search_field(cr: &Context, view: &View, card: &Card) -> cairo::Result<()> {
  let field_width = card.width - 2 * PAD;
  fill_round(cr, (PAD, PAD, field_width, FIELD), 10.0, 0x313244, 0.9)?;
  color(cr, DIM, 1.0);
  if view.prompt.is_some() {
    lock_symbol(cr, PAD + 20, PAD + FIELD / 2)?;
  } else {
    search_symbol(cr, PAD + 20, PAD + FIELD / 2)?;
  }
  let mut right = PAD + field_width - 14;
  // Clipboard shortcuts are shown until typing needs the room.
  if view.mode == Mode::Clipboard
    && matches!(view.step, Step::List)
    && view.query.is_empty()
    && view.rows_visible()
  {
    let layout = text_layout(cr, "Alt+1 delete   Alt+0 wipe", 12, Normal);
    right -= layout.pixel_extents().1.width();
    cr.move_to(f64::from(right), f64::from(PAD + FIELD / 2 - 8));
    pangocairo::functions::show_layout(cr, &layout);
    right -= 12;
  }
  let (placeholder, text, cursor) = match &view.prompt {
    Some(prompt) => {
      let dots = "•".repeat(prompt.input.chars());
      let end = dots.len();
      (prompt.prompt.clone(), dots, end)
    }
    None => (
      match (&view.step, view.mode) {
        (Step::Actions(login, ..), _) => format!("Choose an action for {}", login.name),
        (_, Mode::Apps) => "Search applications".into(),
        (_, Mode::Clipboard) => "Search clipboard".into(),
        (_, Mode::Passwords) => "Search passwords".into(),
      },
      view.query.clone(),
      view.cursor,
    ),
  };
  let empty = text.is_empty();
  let layout = text_layout(cr, if empty { &placeholder } else { &text }, 16, Normal);
  let (_, extents) = layout.pixel_extents();
  let x = PAD + 40;
  let width = right - x;
  let caret = if empty {
    0
  } else {
    layout.cursor_pos(cursor as i32).0.x() / pango::SCALE
  };
  let scroll = f64::from((caret - width + 2).max(0));
  let y = f64::from(PAD + (FIELD - extents.height()) / 2);
  cr.save()?;
  cr.rectangle(
    f64::from(x),
    f64::from(PAD),
    f64::from(width),
    f64::from(FIELD),
  );
  cr.clip();
  color(cr, if empty { DIM } else { TEXT }, 1.0);
  cr.move_to(f64::from(x) - scroll, y);
  pangocairo::functions::show_layout(cr, &layout);
  color(cr, ACCENT, 1.0);
  cr.rectangle(
    f64::from(x + caret) - scroll,
    y + 1.0,
    1.5,
    f64::from(extents.height() - 2),
  );
  cr.fill()?;
  cr.restore()
}

fn message(cr: &Context, card: &Card, text: &str, rgb: u32) {
  color(cr, rgb, 1.0);
  message_at(cr, card, text, 0, 3);
}

/// Centers text in the list area, `offset` pixels below the usual message line.
fn message_at(cr: &Context, card: &Card, text: &str, offset: i32, lines: i32) {
  label_lines(
    cr,
    text,
    (
      PAD + 30,
      LIST_Y + card.list.3 / 2 - 20 + offset,
      card.width - 2 * PAD - 60,
    ),
    14,
    Normal,
    Center,
    lines,
  );
}

fn lock_symbol(cr: &Context, x: i32, y: i32) -> cairo::Result<()> {
  let (x, y) = (f64::from(x), f64::from(y));
  cr.set_line_width(1.45);
  cr.new_sub_path();
  cr.arc(x, y - 2.5, 3.2, std::f64::consts::PI, 0.0);
  cr.line_to(x + 3.2, y);
  cr.move_to(x - 3.2, y);
  cr.line_to(x - 3.2, y - 2.5);
  cr.stroke()?;
  round(cr, x as i32 - 5, y as i32 - 1, 10, 8, 2.0);
  cr.fill()
}

/// Three short lines standing for a text entry.
fn text_symbol(cr: &Context, x: i32, y: i32) -> cairo::Result<()> {
  for (row, width) in [(-4, 12), (0, 12), (4, 8)] {
    round(cr, x - 6, y + row - 1, width, 2, 1.0);
  }
  cr.fill()
}

fn wipe(cr: &Context, card: &Card) -> cairo::Result<()> {
  let (width, top) = (card.width, button_y(card));
  color(cr, BRIGHT, 1.0);
  label(
    cr,
    "Wipe all clipboard history?",
    (width / 2, top - 56, 0),
    16,
    Semibold,
    Center,
  );
  color(cr, DIM, 1.0);
  label(
    cr,
    "Enter wipes and Escape cancels",
    (width / 2, top - 30, 0),
    12,
    Normal,
    Center,
  );
  for (index, (x, name)) in buttons(width).into_iter().enumerate() {
    let confirm = index == 1;
    round(cr, x, top, BUTTON.0, BUTTON.1, 8.0);
    if confirm {
      color(cr, ERROR, 0.9);
    } else {
      color(cr, 0x45475a, 0.78);
    }
    cr.fill()?;
    color(cr, if confirm { 0x1e1e2e } else { TEXT }, 1.0);
    label(cr, name, (x, top + 8, BUTTON.0), 13, Semibold, Center);
  }
  Ok(())
}

fn list(cr: &Context, picker: &Picker, view: &View, card: &Card) -> cairo::Result<()> {
  let (left, top, width, list_height) = card.list;
  let height = card.row;
  let text_x = left + ROW_PAD;
  let max = max_scroll(view);
  let offset = crate::scroll::snap(view.scroll.offset(max), f64::from(picker.scale));
  let shown = rows(view, card, offset);
  cr.save()?;
  cr.rectangle(
    f64::from(left),
    f64::from(top),
    f64::from(width),
    f64::from(list_height),
  );
  cr.clip();
  if max > 0.0 {
    cr.push_group();
  }
  // Rows paint at their unscrolled positions, shifted together by the offset.
  cr.translate(0.0, -offset);
  for (row, &index) in view
    .matches
    .iter()
    .enumerate()
    .skip(shown.start)
    .take(shown.len())
  {
    let y = top + row as i32 * height;
    let selected = row == view.selected;
    if selected || view.hover == Some(row) {
      round(cr, left, y, width, height, 10.0);
      if selected {
        color(cr, 0x45475a, 0.7);
      } else {
        color(cr, 0x313244, 0.55);
      }
      cr.fill()?;
    }
    let slot = (text_x, y + (height - ICON) / 2);
    let label_x = text_x + ICON + 12;
    let text_rect = |x| (x, y, left + width - ROW_PAD - x, height);
    match (&view.step, view.mode) {
      (Step::Actions(..), _) => {
        // Alt with the number also runs the action from the password list.
        color(cr, DIM, 1.0);
        label(
          cr,
          &format!("Alt+{}", index + 1),
          (text_x, y + height / 2 - 8, left + width - ROW_PAD - text_x),
          13,
          Normal,
          Right,
        );
        entry(
          cr,
          vault::ACTIONS[index].1,
          None,
          text_rect(text_x),
          (16, selected),
        );
      }
      (_, Mode::Apps) => {
        let app = &picker.apps[index];
        let icon = app
          .icon
          .as_ref()
          .and_then(|icon| picker.icons.get(icon))
          .and_then(Option::as_ref);
        if let Some(icon) = icon {
          fit(cr, icon, (slot.0, slot.1, ICON, ICON), 0.0)?;
        } else {
          let initial = app
            .name
            .chars()
            .next()
            .map(String::from)
            .unwrap_or_default();
          picture(cr, None, slot.0, slot.1, ICON, &initial)?;
        }
        entry(
          cr,
          &app.name,
          app.detail.as_deref(),
          text_rect(label_x),
          (16, selected),
        );
      }
      (_, Mode::Clipboard) => {
        compact(
          cr,
          picker,
          &picker.clips[index],
          text_rect(text_x),
          selected,
        )?;
      }
      (_, Mode::Passwords) => {
        let login = &picker.logins[index];
        round(cr, slot.0, slot.1, ICON, ICON, 6.0);
        match login
          .host
          .as_ref()
          .and_then(|host| picker.favicons.get(host))
        {
          Some(icon) => {
            color(cr, TEXT, 0.92);
            cr.fill()?;
            let inset = (ICON - FAVICON) / 2;
            fit(
              cr,
              icon,
              (slot.0 + inset, slot.1 + inset, FAVICON, FAVICON),
              0.0,
            )?;
          }
          None => {
            color(cr, 0x313244, 1.0);
            cr.fill()?;
            color(cr, DIM, 0.8);
            lock_symbol(cr, slot.0 + ICON / 2, slot.1 + ICON / 2 - 1)?;
          }
        }
        let user = Some(login.user.as_str()).filter(|user| !user.is_empty());
        entry(cr, &login.name, user, text_rect(label_x), (16, selected));
      }
    }
  }
  if max > 0.0 {
    // Rows fade into the list's edges, more gently than the music panel's lists.
    cr.pop_group_to_source()?;
    cr.mask(edge_mask(
      f64::from(top),
      f64::from(top + list_height),
      offset,
      max - offset,
      20.0,
      false,
    ))?;
  }
  cr.restore()?;
  if max > 0.0 {
    let content = view.matches.len() as f64 * f64::from(height);
    let thumb = (f64::from(list_height) * f64::from(list_height) / content).max(24.0);
    cr.save()?;
    cr.translate(0.0, (f64::from(list_height) - thumb) * offset / max);
    fill_round(
      cr,
      (left + width + 3, top, 3, thumb.round() as i32),
      1.5,
      TEXT,
      0.25,
    )?;
    cr.restore()?;
  }
  Ok(())
}

/// A clipboard row with a small thumbnail or text symbol.
fn compact(
  cr: &Context,
  picker: &Picker,
  clip: &Clip,
  (x, y, width, height): Rect,
  selected: bool,
) -> cairo::Result<()> {
  let frame = (x, y + (height - BADGE.1) / 2, BADGE.0, BADGE.1);
  let rect = (x + BADGE.0 + 12, y, width - BADGE.0 - 12, height);
  if let Some((kind, size)) = &clip.image {
    match cached(picker, clip.id, BADGE) {
      Some(thumbnail) => fit(cr, thumbnail, frame, 4.0)?,
      None => {
        fill_round(cr, (frame.0, frame.1, frame.2, frame.3), 4.0, 0x313244, 0.8)?;
      }
    }
    entry(cr, kind, Some(size), rect, (15, selected));
  } else {
    color(cr, DIM, 0.8);
    text_symbol(cr, frame.0 + frame.2 / 2, frame.1 + frame.3 / 2)?;
    entry(cr, &clip.text, None, rect, (15, selected));
  }
  Ok(())
}

/// The selected entry shown large, as a sharp image or its full text.
fn focus(
  cr: &Context,
  picker: &Picker,
  clip: &Clip,
  (x, y, width, height): Rect,
) -> cairo::Result<()> {
  if clip.image.is_none() {
    let text = picker.texts.get(&clip.id).unwrap_or(&clip.text);
    paragraph(cr, text, (x + 2, y, width - 4, height));
    return Ok(());
  }
  let size = (width, height - CAPTION);
  let frame = (x, y, size.0, size.1);
  // The row thumbnail stands in until the sharp preview is decoded.
  if let Some(image) = cached(picker, clip.id, size) {
    sharp(cr, image, frame, 8.0)?;
  } else if let Some(thumbnail) = cached(picker, clip.id, BADGE) {
    fit(cr, thumbnail, frame, 8.0)?;
  }
  caption(cr, clip, (x, y + height - CAPTION + 8, width), true);
  Ok(())
}

fn caption(cr: &Context, clip: &Clip, (x, y, width): (i32, i32, i32), selected: bool) {
  let Some((kind, size)) = &clip.image else {
    return;
  };
  color(cr, if selected { BRIGHT } else { TEXT }, 1.0);
  label(cr, kind, (x, y, width), 12, Normal, Left);
  color(cr, DIM, 1.0);
  label(cr, size, (x, y, width), 12, Normal, Right);
}

/// Wrapped multi-line text that keeps its line breaks and ends with an ellipsis when cut off.
fn paragraph(cr: &Context, text: &str, (x, y, width, height): Rect) {
  let layout = text_layout(cr, text, 14, Normal);
  layout.set_single_paragraph_mode(false);
  layout.set_width(width * pango::SCALE);
  layout.set_height(height * pango::SCALE);
  layout.set_wrap(WrapMode::WordChar);
  layout.set_ellipsize(EllipsizeMode::End);
  color(cr, TEXT, 1.0);
  cr.move_to(f64::from(x), f64::from(y));
  pangocairo::functions::show_layout(cr, &layout);
}

fn entry(
  cr: &Context,
  title: &str,
  detail: Option<&str>,
  (x, y, width, height): Rect,
  (size, selected): (i32, bool),
) {
  let middle = y + height / 2;
  color(cr, if selected { BRIGHT } else { TEXT }, 1.0);
  let top = if detail.is_some() {
    middle - size - 3
  } else {
    middle - size * 5 / 8
  };
  label(cr, title, (x, top, width), size, Normal, Left);
  if let Some(detail) = detail {
    color(cr, DIM, 1.0);
    label(cr, detail, (x, middle + 1, width), 13, Normal, Left);
  }
}

/// Paints a preview decoded for this frame with one image pixel per device pixel, centered.
fn sharp(cr: &Context, image: &ImageSurface, frame: Rect, radius: f64) -> cairo::Result<()> {
  let scale = cr.matrix().xx();
  let (x, y, width, height) = frame;
  let (w, h) = (
    f64::from(image.width()) / scale,
    f64::from(image.height()) / scale,
  );
  if w > f64::from(width) || h > f64::from(height) {
    return fit(cr, image, frame, radius);
  }
  let snap = |start: i32, space: i32, size: f64| {
    ((f64::from(start) + (f64::from(space) - size) / 2.0) * scale).round() / scale
  };
  let (left, top) = (snap(x, width, w), snap(y, height, h));
  cr.save()?;
  round(
    cr,
    left.round() as i32,
    top.round() as i32,
    w.round() as i32,
    h.round() as i32,
    radius,
  );
  cr.clip();
  cr.translate(left, top);
  cr.scale(1.0 / scale, 1.0 / scale);
  cr.set_source_surface(image, 0.0, 0.0)?;
  cr.paint()?;
  cr.restore()
}

/// Paints an image centered inside a frame without cropping it.
fn fit(
  cr: &Context,
  image: &ImageSurface,
  (x, y, width, height): Rect,
  radius: f64,
) -> cairo::Result<()> {
  let (w, h) = (f64::from(image.width()), f64::from(image.height()));
  let scale = (f64::from(width) / w).min(f64::from(height) / h);
  let (drawn_w, drawn_h) = (w * scale, h * scale);
  let left = f64::from(x) + (f64::from(width) - drawn_w) / 2.0;
  let top = f64::from(y) + (f64::from(height) - drawn_h) / 2.0;
  cr.save()?;
  if radius > 0.0 {
    round(
      cr,
      left.round() as i32,
      top.round() as i32,
      drawn_w.round() as i32,
      drawn_h.round() as i32,
      radius,
    );
    cr.clip();
  }
  cr.translate(left, top);
  cr.scale(scale, scale);
  cr.set_source_surface(image, 0.0, 0.0)?;
  cr.paint()?;
  cr.restore()
}

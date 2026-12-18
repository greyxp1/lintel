use std::cell::RefCell;
use std::collections::HashMap;
use std::os::fd::{AsFd, AsRawFd, RawFd};
use std::os::unix::fs::FileExt;
use std::rc::Rc;
use std::time::{Duration, Instant};

use cairo::{Context, Format, ImageSurface};
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
  wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_region,
  wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::ext::background_effect::v1::client::{
  ext_background_effect_manager_v1, ext_background_effect_surface_v1,
};
use wayland_protocols::wp::cursor_shape::v1::client::{
  wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

use crate::Result;
use crate::picker;
use crate::scroll::Delta;
use crate::ui::{self, Action, HEIGHT, Layer, Model, POPUP_HEIGHT, POPUP_WIDTH, WIDTH};

const CARET_PERIOD: Duration = Duration::from_millis(500);

/// A shared memory mapping that cairo draws into.
struct Pixels(&'static mut [u8]);

impl AsMut<[u8]> for Pixels {
  fn as_mut(&mut self) -> &mut [u8] {
    self.0
  }
}

impl Drop for Pixels {
  fn drop(&mut self) {
    let _ = unsafe { munmap(self.0.as_mut_ptr().cast(), self.0.len()) };
  }
}

struct Buffer {
  handle: wl_buffer::WlBuffer,
  image: ImageSurface,
  busy: bool,
  damage: Damage,
  /// The picker card painted into this buffer at its scale, the only part that is not transparent.
  card: Option<(Rect, i32)>,
}

/// Vertical scrolling reported since the last pointer frame.
#[derive(Default)]
struct AxisFrame {
  source: Option<wl_pointer::AxisSource>,
  value: f64,
  value120: i32,
  discrete: i32,
}

impl AxisFrame {
  fn delta(&self) -> Option<Delta> {
    use wl_pointer::AxisSource::{Wheel, WheelTilt};
    // Wheels also report the axis value, which only counts when no notches were reported.
    if self.value120 != 0 {
      Some(Delta::Steps(f64::from(self.value120) / 120.0))
    } else if self.discrete != 0 {
      Some(Delta::Steps(f64::from(self.discrete)))
    } else if self.value == 0.0 {
      None
    } else if matches!(self.source, Some(Wheel | WheelTilt)) {
      // Compositors report 15 units per notch.
      Some(Delta::Steps(self.value / 15.0))
    } else {
      Some(Delta::Pixels(self.value))
    }
  }
}

#[derive(Clone, Copy, Default)]
enum Damage {
  #[default]
  Clean,
  Partial([Option<ui::BarRegion>; 3]),
  Full,
}

impl Damage {
  fn add(&mut self, region: ui::BarRegion) {
    use ui::BarRegion::{LyricRow, Lyrics};
    match self {
      Self::Clean => *self = Self::Partial([Some(region), None, None]),
      Self::Partial(regions) => {
        // Lyrics repaints every lyric row.
        if regions.contains(&Some(region))
          || matches!(region, LyricRow(_)) && regions.contains(&Some(Lyrics))
        {
          return;
        }
        if region == Lyrics {
          for slot in regions.iter_mut() {
            if matches!(slot, Some(LyricRow(_))) {
              *slot = None;
            }
          }
        }
        if let Some(slot) = regions.iter_mut().find(|slot| slot.is_none()) {
          *slot = Some(region);
        } else {
          *self = Self::Full;
        }
      }
      _ => {}
    }
  }
}

impl Drop for Buffer {
  fn drop(&mut self) {
    self.handle.destroy();
  }
}

type Rect = (i32, i32, i32, i32);

struct Surface {
  /// The bar input region in the last full draw, which the backdrop leaves out of its own.
  input: [Rect; 2],
  blur: Option<ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1>,
  blur_size: Option<(i32, i32, bool)>,
  /// The picker card in the last committed buffer, which bounds the next damage.
  card: Option<(i32, i32, i32, i32)>,
  backing: Vec<Buffer>,
  surface: wl_surface::WlSurface,
  layer: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
  requested: (i32, i32),
  configure: Option<(i32, i32)>,
  scale: i32,
  dirty: bool,
  damage: Damage,
  painted: Option<ImageSurface>,
  motion: Option<BarMotion>,
  frame: Option<wl_callback::WlCallback>,
}

struct BarMotion {
  started: Instant,
  from: i32,
  to: i32,
  closing: Option<ImageSurface>,
  wide: bool,
}

impl BarMotion {
  const DURATION: Duration = Duration::from_millis(115);

  fn height(&self) -> i32 {
    let fraction = (self.started.elapsed().as_secs_f64() / Self::DURATION.as_secs_f64()).min(1.0);
    let eased = 1.0 - (1.0 - fraction).powi(3);
    self.from + (f64::from(self.to - self.from) * eased).round() as i32
  }
}

impl Surface {
  fn animate_height(&mut self, target: i32) -> Result<i32> {
    let current = bar_content_height(self.requested.1);
    let previous_target = self.motion.as_ref().map_or(current, |motion| motion.to);
    if previous_target != target {
      let from = self.motion.as_ref().map_or(current, BarMotion::height);
      let mut closing = None;
      if from > target
        && target <= HEIGHT
        && let Some(image) = &self.painted
      {
        let copy = ImageSurface::create(Format::ARgb32, image.width(), image.height())?;
        let cr = Context::new(&copy)?;
        cr.set_source_surface(image, 0.0, 0.0)?;
        cr.paint()?;
        closing = Some(copy);
      }
      self.motion = Some(BarMotion {
        started: Instant::now(),
        from,
        to: target,
        closing,
        wide: self.blur_size.is_some_and(|(_, _, wide)| wide),
      });
      self.dirty = true;
    }
    if let Some(motion) = &self.motion {
      if motion.started.elapsed() < BarMotion::DURATION {
        return Ok(current.max(target).max(motion.from));
      }
      self.motion = None;
      self.dirty = true;
    }
    Ok(target)
  }
}

fn bar_content_height(height: i32) -> i32 {
  if height > ui::REVEAL_HEIGHT {
    height - ui::SHADOW_DEPTH
  } else {
    height
  }
}

fn bar_buffer_height(content: i32) -> i32 {
  if content > ui::REVEAL_HEIGHT {
    content + ui::SHADOW_DEPTH
  } else {
    content
  }
}

impl Drop for Surface {
  fn drop(&mut self) {
    if let Some(blur) = &self.blur {
      blur.destroy();
    }
    self.layer.destroy();
    self.surface.destroy();
  }
}

/// A transparent surface over the bar's output that takes pointer and keyboard focus from the
/// focused window, including pointer-locked games, while the bar is grabbed.
struct Backdrop {
  surface: wl_surface::WlSurface,
  layer: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
  viewport: wp_viewport::WpViewport,
  buffer: wl_buffer::WlBuffer,
  configure: Option<(i32, i32)>,
  applied: Option<((i32, i32), [Rect; 2])>,
}

impl Drop for Backdrop {
  fn drop(&mut self) {
    self.viewport.destroy();
    self.layer.destroy();
    self.surface.destroy();
    self.buffer.destroy();
  }
}

pub struct Desktop {
  conn: Connection,
  queue: Option<EventQueue<Self>>,
  qh: QueueHandle<Self>,
  compositor: wl_compositor::WlCompositor,
  shm: wl_shm::WlShm,
  shell: zwlr_layer_shell_v1::ZwlrLayerShellV1,
  effects: Option<ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1>,
  viewporter: Option<wp_viewporter::WpViewporter>,
  cursor_shapes: Option<wp_cursor_shape_manager_v1::WpCursorShapeManagerV1>,
  cursor: Option<wp_cursor_shape_device_v1::WpCursorShapeDeviceV1>,
  bar: Option<Surface>,
  bar_output: Option<wl_output::WlOutput>,
  backdrop: Option<Backdrop>,
  popup: Option<Surface>,
  picker: Option<Surface>,
  corners: HashMap<(u32, u8), Surface>,
  outputs: HashMap<u32, wl_output::WlOutput>,
  pointer: Option<wl_pointer::WlPointer>,
  keyboard: Option<wl_keyboard::WlKeyboard>,
  keyboard_state: Option<xkbcommon::xkb::State>,
  keyboard_repeat: Option<(Duration, Duration)>,
  repeated_key: Option<(u32, Instant)>,
  caret_tick: Option<Instant>,
  bar_keyboard_focus: bool,
  backdrop_keyboard_focus: bool,
  picker_keyboard_focus: bool,
  bar_on_demand: bool,
  target: Option<Layer>,
  xy: (f64, f64),
  axis: AxisFrame,
  model: Rc<RefCell<Model>>,
  actions: Vec<Action>,
}

impl Desktop {
  pub fn connect(model: Rc<RefCell<Model>>) -> Result<Self> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Self>(&conn)?;
    let qh = queue.handle();
    let compositor = globals.bind(&qh, 4..=6, ())?;
    let shm = globals.bind(&qh, 1..=1, ())?;
    let shell = globals.bind(&qh, 4..=5, ())?;
    let effects = globals.bind(&qh, 1..=1, ()).ok();
    let viewporter = globals.bind(&qh, 1..=1, ()).ok();
    let cursor_shapes = globals.bind(&qh, 1..=1, ()).ok();
    // Version 8 reports high-resolution wheel steps.
    let _ = globals.bind::<wl_seat::WlSeat, _, _>(&qh, 5..=8, ());
    let mut desktop = Self {
      conn,
      queue: Some(queue),
      qh,
      compositor,
      shm,
      shell,
      effects,
      viewporter,
      cursor_shapes,
      cursor: None,
      bar: None,
      bar_output: None,
      backdrop: None,
      popup: None,
      picker: None,
      corners: HashMap::new(),
      outputs: HashMap::new(),
      pointer: None,
      keyboard: None,
      keyboard_state: None,
      keyboard_repeat: None,
      repeated_key: None,
      caret_tick: None,
      bar_keyboard_focus: false,
      backdrop_keyboard_focus: false,
      picker_keyboard_focus: false,
      bar_on_demand: false,
      target: None,
      xy: (0.0, 0.0),
      axis: AxisFrame::default(),
      model,
      actions: Vec::new(),
    };
    for global in globals.contents().clone_list() {
      if global.interface == "wl_output" {
        desktop.add_output(globals.registry(), global.name, global.version);
      }
    }
    desktop.ensure_bar();
    desktop.flush()?;
    Ok(desktop)
  }

  // The compositor closes the bar with its output, and a layer surface needs an output to exist.
  fn ensure_bar(&mut self) {
    if self.bar.is_none() && !self.outputs.is_empty() {
      self.bar = Some(self.create(Layer::Bar, (WIDTH, ui::REVEAL_HEIGHT), None));
    }
  }

  fn close_bar(&mut self) {
    self.bar = None;
    self.bar_output = None;
    self.bar_on_demand = false;
    self.repeated_key = None;
    if std::mem::take(&mut self.bar_keyboard_focus) {
      self.actions.push(Action::BarFocusLost);
    }
    self.target = self.target.filter(|&target| target != Layer::Bar);
    self.model.borrow_mut().bar_closed();
  }

  fn create_backdrop(&self, viewport: &wp_viewporter::WpViewporter) -> Result<Backdrop> {
    // Niri supports viewports but does not advertise the single-pixel buffer protocol.
    let file = memfd_create(c"lintel-backdrop", MemfdFlags::CLOEXEC)?;
    ftruncate(&file, 4)?;
    let pool = self.shm.create_pool(file.as_fd(), 4, &self.qh, ());
    let buffer = pool.create_buffer(
      0,
      1,
      1,
      4,
      wl_shm::Format::Argb8888,
      &self.qh,
      Layer::Backdrop,
    );
    pool.destroy();
    let (surface, layer) = self.layer_surface(Layer::Backdrop, (0, 0), self.bar_output.as_ref());
    surface.commit();
    Ok(Backdrop {
      viewport: viewport.get_viewport(&surface, &self.qh, ()),
      buffer,
      surface,
      layer,
      configure: None,
      applied: None,
    })
  }

  fn close_backdrop(&mut self) {
    self.backdrop = None;
    // The compositor sends no leave for a destroyed surface.
    if std::mem::take(&mut self.backdrop_keyboard_focus) {
      self.bar_keyboard_focus = false;
      self.repeated_key = None;
    }
    self.target = self.target.filter(|&target| target != Layer::Backdrop);
  }

  /// Covers the output except where the bar takes input, so the bar stays clickable above it.
  fn update_backdrop(&mut self) {
    let input = self.bar.as_ref().map(|bar| bar.input).unwrap_or_default();
    let Some(backdrop) = &mut self.backdrop else {
      return;
    };
    let Some((width, height)) = backdrop.configure else {
      return;
    };
    let wanted = ((width, height), input);
    if backdrop.applied == Some(wanted) {
      return;
    }
    if backdrop.applied.map(|(size, _)| size) != Some((width, height)) {
      backdrop.viewport.set_destination(width, height);
      backdrop.surface.attach(Some(&backdrop.buffer), 0, 0);
      backdrop.surface.damage_buffer(0, 0, 1, 1);
    }
    let region = self.compositor.create_region(&self.qh, ());
    region.add(0, 0, width, height);
    // The bar is centered on the same output.
    let left = (width - WIDTH) / 2;
    for (x, y, w, h) in input {
      if w > 0 && h > 0 {
        region.subtract(left + x, y, w, h);
      }
    }
    backdrop.surface.set_input_region(Some(&region));
    region.destroy();
    backdrop.surface.commit();
    backdrop.applied = Some(wanted);
  }

  fn close_popup(&mut self) {
    self.popup = None;
    ui::forget_popup_cards();
    if self.target == Some(Layer::Popup) {
      self.target = None;
      if self.model.borrow_mut().hover_popup(None) {
        self.actions.push(Action::PopupHover);
      }
    }
  }

  fn close_picker(&mut self) {
    if self.picker.take().is_some()
      && let Some(session) = self.model.borrow().picker.pending_unmap()
    {
      // Typing into the focused window waits until the compositor has processed the unmap.
      self.conn.display().sync(&self.qh, Unmapped(session));
    }
    self.picker_keyboard_focus = false;
    self.repeated_key = None;
    self.target = self.target.filter(|&target| target != Layer::Picker);
  }

  /// The pointer position relative to the picker card while it is over the card.
  fn picker_pointer(&self) -> Option<(f64, f64)> {
    if self.target != Some(Layer::Picker) {
      return None;
    }
    let size = self.picker.as_ref()?.configure?;
    let (left, top, width, height) = picker_card(size, &self.model.borrow());
    let (x, y) = (self.xy.0 - f64::from(left), self.xy.1 - f64::from(top));
    ((0.0..f64::from(width)).contains(&x) && (0.0..f64::from(height)).contains(&y))
      .then_some((x, y))
  }

  fn hover_picker(&mut self) {
    let pointer = self.picker_pointer();
    if self.model.borrow_mut().picker.hover(pointer) {
      invalidate(&mut self.picker);
    }
  }

  fn leave_pointer(&mut self) {
    if self.target == Some(Layer::Bar) {
      let mut model = self.model.borrow_mut();
      if model.hover_bar(None) {
        invalidate(&mut self.bar);
      }
      model.pointer_generation = model.pointer_generation.wrapping_add(1);
      self.actions.push(Action::HideBar(model.pointer_generation));
    }
    if self.target == Some(Layer::Popup) && self.model.borrow_mut().hover_popup(None) {
      self.actions.push(Action::PopupHover);
    }
    self.target = None;
    self.hover_picker();
  }

  fn move_pointer(&mut self, x: f64, y: f64) {
    self.xy = (x, y);
    self.hover_picker();
    if self.target == Some(Layer::Popup) && self.model.borrow_mut().hover_popup(Some(self.xy)) {
      self.actions.push(Action::PopupHover);
    }
  }

  // Events can still name a surface this client already replaced.
  fn current(&self, surface: &wl_surface::WlSurface) -> Option<Layer> {
    let kind = *surface.data::<Layer>()?;
    let current = match kind {
      Layer::Bar => self.bar.as_ref().map(|bar| &bar.surface),
      Layer::Popup => self.popup.as_ref().map(|popup| &popup.surface),
      Layer::Picker => self.picker.as_ref().map(|picker| &picker.surface),
      Layer::Corner(name, corner) => self.corners.get(&(name, corner)).map(|mask| &mask.surface),
      Layer::Backdrop => self.backdrop.as_ref().map(|backdrop| &backdrop.surface),
    }?;
    (current == surface).then_some(kind)
  }

  fn add_output(&mut self, registry: &wl_registry::WlRegistry, name: u32, version: u32) {
    if self.outputs.contains_key(&name) {
      return;
    }
    let output = registry.bind::<wl_output::WlOutput, _, _>(name, version.min(4), &self.qh, ());
    for corner in 0..4 {
      let size = (ui::CORNER_SIZE, ui::CORNER_SIZE);
      let mask = self.create(Layer::Corner(name, corner), size, Some(&output));
      self.corners.insert((name, corner), mask);
    }
    self.outputs.insert(name, output);
  }

  fn layer_surface(
    &self,
    kind: Layer,
    size: (i32, i32),
    output: Option<&wl_output::WlOutput>,
  ) -> (
    wl_surface::WlSurface,
    zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
  ) {
    use zwlr_layer_shell_v1::Layer as Level;
    use zwlr_layer_surface_v1::Anchor;
    let surface = self.compositor.create_surface(&self.qh, kind);
    let full = Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right;
    let (namespace, level, anchor) = match kind {
      Layer::Bar => ("top-bar", Level::Overlay, Anchor::Top),
      Layer::Popup => (
        "desktop-notification",
        Level::Overlay,
        Anchor::Top | Anchor::Right,
      ),
      Layer::Picker => ("lintel-picker", Level::Overlay, full),
      // A separate namespace keeps compositor rules for the bar, such as blur, off the output.
      Layer::Backdrop => ("lintel-backdrop", Level::Overlay, full),
      Layer::Corner(_, corner) => {
        let vertical = if corner & 2 == 0 {
          Anchor::Top
        } else {
          Anchor::Bottom
        };
        let horizontal = if corner & 1 == 0 {
          Anchor::Left
        } else {
          Anchor::Right
        };
        ("desktop-screen-corner", Level::Top, vertical | horizontal)
      }
    };
    let layer =
      self
        .shell
        .get_layer_surface(&surface, output, level, namespace.into(), &self.qh, kind);
    layer.set_anchor(anchor);
    match kind {
      Layer::Bar => {}
      Layer::Popup => layer.set_margin(HEIGHT + 8, 16, 0, 0),
      Layer::Picker | Layer::Backdrop => {
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
      }
      Layer::Corner(..) => {
        layer.set_exclusive_zone(-1);
        let region = self.compositor.create_region(&self.qh, ());
        surface.set_input_region(Some(&region));
        region.destroy();
      }
    }
    layer.set_size(size.0 as u32, size.1 as u32);
    (surface, layer)
  }

  fn create(&self, kind: Layer, size: (i32, i32), output: Option<&wl_output::WlOutput>) -> Surface {
    let (surface, layer) = self.layer_surface(kind, size, output);
    let blur = if !matches!(kind, Layer::Corner(..)) {
      self
        .effects
        .as_ref()
        .map(|effects| effects.get_background_effect(&surface, &self.qh, ()))
    } else {
      None
    };
    surface.commit();
    Surface {
      input: Default::default(),
      blur,
      blur_size: None,
      card: None,
      backing: Vec::new(),
      surface,
      layer,
      requested: size,
      configure: None,
      scale: 1,
      dirty: true,
      damage: Damage::Clean,
      painted: None,
      motion: None,
      frame: None,
    }
  }

  pub fn fd(&self) -> RawFd {
    self.conn.backend().poll_fd().as_raw_fd()
  }

  pub fn dispatch(&mut self) -> Result<Vec<Action>> {
    let mut queue = self.queue.take().expect("Wayland queue");
    queue.dispatch_pending(self)?;
    if let Some(read) = queue.prepare_read() {
      match read.read() {
        Ok(_) => {}
        Err(wayland_client::backend::WaylandError::Io(err))
          if err.kind() == std::io::ErrorKind::WouldBlock => {}
        Err(err) => return Err(err.into()),
      }
      queue.dispatch_pending(self)?;
    }
    self.queue = Some(queue);
    Ok(std::mem::take(&mut self.actions))
  }

  pub fn flush(&self) -> Result<bool> {
    match self.conn.flush() {
      Ok(()) => Ok(true),
      Err(wayland_client::backend::WaylandError::Io(err))
        if err.kind() == std::io::ErrorKind::WouldBlock =>
      {
        Ok(false)
      }
      Err(err) => Err(err.into()),
    }
  }

  pub fn redraw(&mut self) -> Result<bool> {
    invalidate(&mut self.bar);
    for surface in [&mut self.popup, &mut self.picker].into_iter().flatten() {
      surface.dirty = true;
    }
    self.draw_pending()
  }

  pub fn repaint_bar(&mut self, region: ui::BarRegion) {
    if let Some(bar) = &mut self.bar {
      bar.damage.add(region);
    }
  }

  pub fn draw_pending(&mut self) -> Result<bool> {
    self.ensure_bar();
    self.update_search_focus();
    let grabbed = self.model.borrow().bar_grabbed;
    if grabbed && self.backdrop.is_none() && !self.outputs.is_empty() {
      if let Some(viewporter) = &self.viewporter {
        self.backdrop = Some(self.create_backdrop(viewporter)?);
        // Map notifications above the new input surface, including cards already on screen.
        if self.popup.is_some() {
          self.close_popup();
        }
      }
    } else if !grabbed && self.backdrop.is_some() {
      self.close_backdrop();
    }
    let popup_height = self.model.borrow().popup_height();
    // Reserve the notification layer before a drawing overlay can open above it.
    // Keep its place in the stack even when there are no cards to display.
    let wanted = (POPUP_WIDTH, popup_height.unwrap_or(1));
    if let Some(popup) = &mut self.popup {
      if popup.requested != wanted {
        if popup_height.is_none() {
          ui::forget_popup_cards();
          popup.surface.attach(None, 0, 0);
          popup.surface.commit();
          // Unmapping resets layer-shell state and requires a fresh configure.
          use zwlr_layer_surface_v1::Anchor;
          popup.layer.set_anchor(Anchor::Top | Anchor::Right);
          popup.layer.set_margin(HEIGHT + 8, 16, 0, 0);
          popup.configure = None;
          popup.frame = None;
          popup.backing.clear();
          popup.blur_size = None;
        }
        popup.layer.set_size(wanted.0 as u32, wanted.1 as u32);
        popup.surface.commit();
        popup.requested = wanted;
      }
    } else if !self.outputs.is_empty() {
      self.popup = Some(self.create(Layer::Popup, wanted, None));
    }
    let picker = self.model.borrow().picker.visible();
    if picker && self.picker.is_none() && !self.outputs.is_empty() {
      // The picker covers the output so clicks around its card dismiss it.
      self.picker = Some(self.create(Layer::Picker, (0, 0), None));
    } else if !picker && self.picker.is_some() {
      self.close_picker();
    }
    let model = self.model.borrow();
    let draw = |surface: &mut Surface, kind| {
      Self::draw(&self.shm, &self.compositor, &self.qh, surface, &model, kind)
    };
    if let Some(bar) = &mut self.bar {
      let wanted = (
        WIDTH,
        bar_buffer_height(bar.animate_height(model.bar_height())?),
      );
      if bar.requested != wanted {
        bar.layer.set_size(wanted.0 as u32, wanted.1 as u32);
        bar.requested = wanted;
        bar.surface.commit();
      }
      draw(bar, Layer::Bar)?;
      // The click that opens a panel has to focus the bar so clicking elsewhere closes it, while
      // focus from clicks that open nothing goes straight back. Niri also focuses on-demand
      // surfaces as they map, so the bar asks for focus only once mapped. While grabbed, the
      // backdrop keeps focus instead, so dismissing the bar returns it to the window.
      let on_demand = bar.painted.is_some()
        && !model.bar_grabbed
        && (model.panel != ui::Panel::None || !self.bar_keyboard_focus);
      if self.bar_on_demand != on_demand {
        self.bar_on_demand = on_demand;
        use zwlr_layer_surface_v1::KeyboardInteractivity;
        bar.layer.set_keyboard_interactivity(if on_demand {
          KeyboardInteractivity::OnDemand
        } else {
          KeyboardInteractivity::None
        });
        bar.surface.commit();
      }
    }
    if popup_height.is_some()
      && let Some(popup) = &mut self.popup
    {
      draw(popup, Layer::Popup)?;
    }
    if let Some(picker) = &mut self.picker {
      draw(picker, Layer::Picker)?;
    }
    for (&(name, corner), surface) in &mut self.corners {
      draw(surface, Layer::Corner(name, corner))?;
    }
    drop(model);
    self.update_backdrop();
    self.flush()
  }

  fn update_search_focus(&mut self) {
    let mut model = self.model.borrow_mut();
    if self.bar_keyboard_focus && model.search_keyboard() {
      if self.caret_tick.is_none() {
        self.caret_tick = Some(Instant::now() + CARET_PERIOD);
        model.search_cursor_visible = true;
        invalidate(&mut self.bar);
      }
    } else {
      if !self.picker_keyboard_focus {
        self.repeated_key = None;
      }
      if self.caret_tick.take().is_some() {
        model.search_cursor_visible = false;
        invalidate(&mut self.bar);
      }
    }
  }

  pub fn search_deadline(&self) -> Option<Instant> {
    self
      .caret_tick
      .into_iter()
      .chain(self.repeated_key.map(|(_, deadline)| deadline))
      .chain(self.model.borrow().search_pending)
      .min()
  }

  pub fn tick_search(&mut self) {
    self.update_search_focus();
    let now = Instant::now();
    if let Some((key, deadline)) = self.repeated_key
      && deadline <= now
    {
      self.repeated_key = self
        .keyboard_repeat
        .map(|(_, interval)| (key, now + interval));
      if self.picker_keyboard_focus {
        self.picker_key(key);
      } else {
        self.edit_search_key(key);
      }
    }
    if self.caret_tick.is_some_and(|deadline| deadline <= now) {
      self.caret_tick = Some(now + CARET_PERIOD);
      let mut model = self.model.borrow_mut();
      model.search_cursor_visible = !model.search_cursor_visible;
      drop(model);
      self.repaint_bar(ui::BarRegion::Search);
    }
  }

  /// Returns whether holding the key should repeat it.
  fn picker_key(&mut self, key: u32) -> bool {
    use xkbcommon::xkb;
    let Some(keyboard) = &self.keyboard_state else {
      return false;
    };
    let code = xkb::Keycode::new(key.saturating_add(8));
    let sym = keyboard.key_get_one_sym(code).raw();
    let text = keyboard.key_get_utf8(code);
    let active = |name| keyboard.mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE);
    let input = picker::Key {
      sym,
      text: &text,
      ctrl: active(xkb::MOD_NAME_CTRL),
      alt: active(xkb::MOD_NAME_ALT),
      shift: active(xkb::MOD_NAME_SHIFT),
    };
    let repeats =
      keyboard.get_keymap().key_repeats(code) && input.sym() != xkb::keysyms::KEY_Escape;
    let (changed, command) = self.model.borrow_mut().picker.key(input);
    if changed && let Some(surface) = &mut self.picker {
      surface.dirty = true;
    }
    let navigation = matches!(command, None | Some(picker::Command::Previews));
    if let Some(command) = command {
      self.actions.push(Action::Picker(command));
    }
    repeats && changed && navigation
  }

  fn edit_search_key(&mut self, key: u32) -> bool {
    use xkbcommon::xkb;
    let Some(keyboard) = &self.keyboard_state else {
      return false;
    };
    let key = xkb::Keycode::new(key.saturating_add(8));
    let mut model = self.model.borrow_mut();
    if !self.bar_keyboard_focus || !model.search_keyboard() {
      return false;
    }
    let previous_len = model.search_query.len();
    let search = &mut *model;
    if !crate::line::key(
      &mut search.search_query,
      &mut search.search_cursor,
      keyboard.key_get_one_sym(key).raw(),
      keyboard.mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE),
      &keyboard.key_get_utf8(key),
    ) {
      return false;
    }
    let edited = model.search_query.len() != previous_len;
    if edited {
      model.search_edited();
    }
    model.search_cursor_visible = true;
    self.caret_tick = Some(Instant::now() + CARET_PERIOD);
    drop(model);
    if edited {
      invalidate(&mut self.bar);
    } else {
      self.repaint_bar(ui::BarRegion::Search);
    }
    true
  }

  fn draw(
    shm: &wl_shm::WlShm,
    compositor: &wl_compositor::WlCompositor,
    qh: &QueueHandle<Self>,
    surface: &mut Surface,
    model: &Model,
    kind: Layer,
  ) -> Result<()> {
    let Some((width, height)) = surface.configure else {
      return Ok(());
    };
    // While a frame callback is pending, changes collect until it paints them at the next frame.
    if (!surface.dirty && matches!(surface.damage, Damage::Clean))
      || surface.requested != (width, height)
      || surface.frame.is_some()
    {
      return Ok(());
    }
    let scale = surface.scale;
    let pixels = |size: i32| {
      size
        .checked_mul(scale)
        .filter(|&n| n > 0)
        .ok_or("invalid surface dimensions")
    };
    let (pixel_w, pixel_h) = (pixels(width)?, pixels(height)?);
    surface
      .backing
      .retain(|b| b.image.width() == pixel_w && b.image.height() == pixel_h);
    // A released buffer can be several frames behind the one on screen.
    for buffer in &mut surface.backing {
      if surface.dirty || surface.motion.is_some() {
        buffer.damage = Damage::Full;
      } else {
        match surface.damage {
          Damage::Partial(regions) => {
            for region in regions.into_iter().flatten() {
              buffer.damage.add(region);
            }
          }
          Damage::Full => buffer.damage = Damage::Full,
          Damage::Clean => {}
        }
      }
    }
    let free = surface.backing.iter().position(|buffer| !buffer.busy);
    let index = match free {
      Some(index) => index,
      None if surface.backing.len() < 2 => {
        let stride = Format::ARgb32.stride_for_width(pixel_w as u32)?;
        let bytes = stride
          .checked_mul(pixel_h)
          .ok_or("surface exceeds the Wayland SHM pool size")?;
        let file = memfd_create(c"lintel", MemfdFlags::CLOEXEC)?;
        ftruncate(&file, bytes as u64)?;
        // Each mapping is written only after the compositor releases its buffer.
        let pixels = unsafe {
          let data = mmap(
            std::ptr::null_mut(),
            bytes as usize,
            ProtFlags::READ | ProtFlags::WRITE,
            MapFlags::SHARED,
            &file,
            0,
          )?;
          Pixels(std::slice::from_raw_parts_mut(data.cast(), bytes as usize))
        };
        let pool = shm.create_pool(file.as_fd(), bytes, qh, ());
        let handle = pool.create_buffer(
          0,
          pixel_w,
          pixel_h,
          stride,
          wl_shm::Format::Argb8888,
          qh,
          kind,
        );
        pool.destroy();
        let image =
          ImageSurface::create_for_data(pixels, Format::ARgb32, pixel_w, pixel_h, stride)?;
        surface.backing.push(Buffer {
          handle,
          image,
          busy: false,
          damage: Damage::Full,
          card: None,
        });
        surface.backing.len() - 1
      }
      None => return Ok(()),
    };
    let buffer = &mut surface.backing[index];
    let cr = Context::new(&buffer.image)?;
    cr.scale(f64::from(scale), f64::from(scale));
    if kind == Layer::Bar {
      model.bar_scale.set(scale);
    }
    if let Damage::Partial(regions) = buffer.damage {
      for region in regions.into_iter().flatten() {
        let (x, y, w, h) = region.bounds(model);
        cr.save()?;
        cr.rectangle(f64::from(x), f64::from(y), f64::from(w), f64::from(h));
        cr.clip();
        region.paint(&cr, model)?;
        cr.restore()?;
        surface
          .surface
          .damage_buffer(x * scale, y * scale, w * scale, h * scale);
      }
      drop(cr);
      buffer.image.flush();
      surface.surface.attach(Some(&buffer.handle), 0, 0);
      surface.frame = Some(surface.surface.frame(qh, kind));
      surface.surface.commit();
      buffer.busy = true;
      buffer.damage = Damage::Clean;
      surface.damage = Damage::Clean;
      surface.painted = Some(buffer.image.clone());
      return Ok(());
    }
    let content_height = if kind == Layer::Bar {
      bar_content_height(height)
    } else {
      height
    };
    let visible_height = surface
      .motion
      .as_ref()
      .map_or(content_height, BarMotion::height)
      .min(content_height);
    if let Layer::Corner(_, corner) = kind {
      let size = f64::from(ui::CORNER_SIZE);
      cr.set_operator(cairo::Operator::Source);
      cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
      cr.paint()?;
      cr.set_fill_rule(cairo::FillRule::EvenOdd);
      cr.rectangle(0.0, 0.0, size, size);
      let x = if corner & 1 == 0 { size } else { 0.0 };
      let y = if corner & 2 == 0 { size } else { 0.0 };
      cr.new_sub_path();
      cr.arc(x, y, size, 0.0, std::f64::consts::TAU);
      cr.set_source_rgb(0.0, 0.0, 0.0);
      cr.fill()?;
    } else if kind == Layer::Bar {
      cr.set_operator(cairo::Operator::Clear);
      cr.paint()?;
      cr.set_operator(cairo::Operator::Over);
      cr.rectangle(
        0.0,
        0.0,
        f64::from(width),
        f64::from(bar_buffer_height(visible_height)),
      );
      cr.clip();
      if let Some(image) = surface
        .motion
        .as_ref()
        .and_then(|motion| motion.closing.as_ref())
      {
        cr.save()?;
        cr.scale(1.0 / f64::from(scale), 1.0 / f64::from(scale));
        cr.set_source_surface(image, 0.0, 0.0)?;
        cr.paint()?;
        cr.restore()?;
      } else {
        ui::paint(&cr, model, kind)?;
      }
      surface.painted = Some(buffer.image.clone());
    } else if kind == Layer::Picker {
      // Only cards ever painted into this buffer need clearing, since the rest stays transparent.
      let card = picker_card((width, height), model);
      let (x, y, w, h) = buffer
        .card
        .replace((card, scale))
        .filter(|&(_, painted)| painted == scale)
        .map_or((0, 0, width, height), |(old, _)| union(old, card));
      cr.rectangle(f64::from(x), f64::from(y), f64::from(w), f64::from(h));
      cr.set_operator(cairo::Operator::Clear);
      cr.fill()?;
      cr.set_operator(cairo::Operator::Over);
      cr.save()?;
      cr.translate(f64::from(card.0), f64::from(card.1));
      picker::paint(&cr, &model.picker, model.opacity)?;
      cr.restore()?;
    } else {
      ui::paint(&cr, model, kind)?;
    }
    if kind == Layer::Bar {
      let left = (WIDTH - ui::PANEL_WIDTH) / 2;
      let header = (left, 0, ui::PANEL_WIDTH, visible_height.min(HEIGHT));
      let panel = if visible_height > HEIGHT {
        let left = if model.wide_panel() { ui::WING } else { left };
        (left, HEIGHT, WIDTH - 2 * left, visible_height - HEIGHT)
      } else {
        (0, 0, 0, 0)
      };
      surface.input = [header, panel];
      let region = compositor.create_region(qh, ());
      for (x, y, w, h) in surface.input {
        if w > 0 && h > 0 {
          region.add(x, y, w, h);
        }
      }
      surface.surface.set_input_region(Some(&region));
      region.destroy();
    }
    let (outline_height, wide) = surface
      .motion
      .as_ref()
      .filter(|motion| motion.closing.is_some())
      .map_or((model.bar_height(), model.wide_panel()), |motion| {
        (motion.from.max(HEIGHT), motion.wide)
      });
    let blur_size = if kind == Layer::Bar {
      (visible_height, outline_height, wide)
    } else if kind == Layer::Picker {
      let (_, _, width, height) = picker_card((width, height), model);
      (width, height, false)
    } else {
      (height, height, false)
    };
    if !matches!(kind, Layer::Corner(..)) && surface.blur_size != Some(blur_size) {
      if surface.blur.is_some() || kind == Layer::Popup {
        let region = compositor.create_region(qh, ());
        cr.reset_clip();
        if kind == Layer::Popup {
          for y in model.popup_rows() {
            cr.new_path();
            ui::round(&cr, 0, y, width, POPUP_HEIGHT, ui::POPUP_RADIUS);
            add_blur_rows(
              &cr,
              &region,
              (0, y, width, POPUP_HEIGHT),
              ui::POPUP_RADIUS as i32,
            )?;
          }
          surface.surface.set_input_region(Some(&region));
        } else if kind == Layer::Picker {
          let card = picker_card((width, height), model);
          cr.new_path();
          ui::round(&cr, card.0, card.1, card.2, card.3, picker::RADIUS);
          add_blur_rows(&cr, &region, card, picker::RADIUS as i32)?;
        } else if visible_height > ui::REVEAL_HEIGHT {
          ui::bar_outline(&cr, outline_height, wide);
          add_blur_rows(
            &cr,
            &region,
            (0, 0, width, visible_height),
            ui::HEADER_X + ui::WING + 17,
          )?;
        }
        if let Some(blur) = &surface.blur {
          blur.set_blur_region(Some(&region));
        }
        region.destroy();
      }
      surface.blur_size = Some(blur_size);
    }
    drop(cr);
    buffer.image.flush();
    surface.surface.set_buffer_scale(scale);
    surface.surface.attach(Some(&buffer.handle), 0, 0);
    let (x, y, w, h) = if kind == Layer::Picker {
      // Everything around the card stays transparent, so only the old and new cards change.
      let card = picker_card((width, height), model);
      match surface.card.replace(card) {
        Some(old) => {
          let (x, y, w, h) = union(old, card);
          (x * scale, y * scale, w * scale, h * scale)
        }
        None => (0, 0, pixel_w, pixel_h),
      }
    } else {
      (0, 0, pixel_w, pixel_h)
    };
    surface.surface.damage_buffer(x, y, w, h);
    // Every paint waits for its frame callback, which paints what changed and continues animations.
    if !matches!(kind, Layer::Corner(..)) {
      surface.frame = Some(surface.surface.frame(qh, kind));
    }
    surface.surface.commit();
    buffer.busy = true;
    surface.dirty = false;
    surface.damage = Damage::Clean;
    buffer.damage = Damage::Clean;
    Ok(())
  }

  fn surface(&mut self, kind: Layer) -> Option<&mut Surface> {
    match kind {
      Layer::Bar => self.bar.as_mut(),
      Layer::Popup => self.popup.as_mut(),
      Layer::Picker => self.picker.as_mut(),
      Layer::Corner(name, corner) => self.corners.get_mut(&(name, corner)),
      Layer::Backdrop => None,
    }
  }
}

/// The smallest rectangle containing both.
fn union(a: Rect, b: Rect) -> Rect {
  let (left, top) = (a.0.min(b.0), a.1.min(b.1));
  let right = (a.0 + a.2).max(b.0 + b.2);
  let bottom = (a.1 + a.3).max(b.1 + b.3);
  (left, top, right - left, bottom - top)
}

fn invalidate(surface: &mut Option<Surface>) {
  if let Some(surface) = surface {
    surface.dirty = true;
  }
}

/// Where the picker card sits, centered in a picker surface of `size`.
fn picker_card(size: (i32, i32), model: &Model) -> (i32, i32, i32, i32) {
  let (width, height) = picker::size(&model.picker);
  (
    ((size.0 - width) / 2).max(0),
    ((size.1 - height) / 2).max(0),
    width,
    height,
  )
}

fn add_blur_rows(
  cr: &Context,
  region: &wl_region::WlRegion,
  (left, top, width, height): (i32, i32, i32, i32),
  max_inset: i32,
) -> Result<()> {
  // Both outlines are horizontally symmetric. Merge consecutive rows with the same inset.
  let mut start = top;
  let mut previous = 0;
  for y in top..top + height {
    let mut inset = 0;
    let mut end = max_inset;
    while inset < end {
      let middle = (inset + end) / 2;
      if cr.in_fill(f64::from(left + middle) + 0.5, f64::from(y) + 0.5)? {
        end = middle;
      } else {
        inset = middle + 1;
      }
    }
    if inset != previous {
      if y > start {
        region.add(left + previous, start, width - 2 * previous, y - start);
      }
      start = y;
      previous = inset;
    }
  }
  region.add(
    left + previous,
    start,
    width - 2 * previous,
    top + height - start,
  );
  Ok(())
}

delegate_noop!(Desktop: ignore wl_output::WlOutput);
delegate_noop!(Desktop: ignore wl_compositor::WlCompositor);
delegate_noop!(Desktop: ignore wl_shm::WlShm);
delegate_noop!(Desktop: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Desktop: ignore wl_region::WlRegion);
delegate_noop!(Desktop: ignore zwlr_layer_shell_v1::ZwlrLayerShellV1);
delegate_noop!(Desktop: ignore ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1);
delegate_noop!(Desktop: ignore ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1);
delegate_noop!(Desktop: ignore wp_viewporter::WpViewporter);
delegate_noop!(Desktop: ignore wp_viewport::WpViewport);
delegate_noop!(Desktop: ignore wp_cursor_shape_manager_v1::WpCursorShapeManagerV1);
delegate_noop!(Desktop: ignore wp_cursor_shape_device_v1::WpCursorShapeDeviceV1);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Desktop {
  fn event(
    desktop: &mut Self,
    registry: &wl_registry::WlRegistry,
    event: wl_registry::Event,
    _: &GlobalListContents,
    _: &Connection,
    _: &QueueHandle<Self>,
  ) {
    match event {
      wl_registry::Event::Global {
        name,
        interface,
        version,
      } if interface == "wl_output" => {
        desktop.add_output(registry, name, version);
      }
      wl_registry::Event::GlobalRemove { name } => {
        if let Some(output) = desktop.outputs.remove(&name) {
          desktop.corners.retain(|(id, _), _| *id != name);
          if desktop.bar_output.as_ref() == Some(&output) {
            desktop.bar_output = None;
          }
          if output.version() >= 3 {
            output.release();
          }
        }
      }
      _ => {}
    }
  }
}

impl Dispatch<wl_surface::WlSurface, Layer> for Desktop {
  fn event(
    state: &mut Self,
    proxy: &wl_surface::WlSurface,
    event: wl_surface::Event,
    kind: &Layer,
    _: &Connection,
    _: &QueueHandle<Self>,
  ) {
    if let wl_surface::Event::Enter { output } = &event
      && *kind == Layer::Bar
      && state.current(proxy) == Some(Layer::Bar)
    {
      state.bar_output = Some(output.clone());
    }
    if let wl_surface::Event::PreferredBufferScale { factor } = event
      && let Some(surface) = state
        .surface(*kind)
        .filter(|surface| surface.surface == *proxy)
    {
      let scale = factor.clamp(1, 4);
      surface.scale = scale;
      surface.card = None;
      surface.dirty = true;
      // The bar scale only predicts the next picker, whose own surface scale always wins.
      let tracked = match kind {
        Layer::Picker => true,
        Layer::Bar => state.picker.is_none(),
        _ => false,
      };
      let mut model = state.model.borrow_mut();
      if *kind == Layer::Bar {
        model.bar_scale.set(scale);
      }
      if tracked && model.picker.scale != scale {
        model.picker.scale = scale;
        state.actions.push(Action::Picker(picker::Command::Scale));
      }
    }
  }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, Layer> for Desktop {
  fn event(
    state: &mut Self,
    proxy: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    event: zwlr_layer_surface_v1::Event,
    kind: &Layer,
    _: &Connection,
    _: &QueueHandle<Self>,
  ) {
    if *kind == Layer::Backdrop {
      let Some(backdrop) = state
        .backdrop
        .as_mut()
        .filter(|backdrop| backdrop.layer == *proxy)
      else {
        return;
      };
      match event {
        zwlr_layer_surface_v1::Event::Configure {
          serial,
          width,
          height,
        } => {
          proxy.ack_configure(serial);
          backdrop.configure = i32::try_from(width)
            .ok()
            .zip(i32::try_from(height).ok())
            .filter(|&(w, h)| w > 0 && h > 0);
        }
        zwlr_layer_surface_v1::Event::Closed => {
          state.close_backdrop();
          state.model.borrow_mut().dismiss_bar();
          invalidate(&mut state.bar);
        }
        _ => {}
      }
      return;
    }
    let Some(surface) = state
      .surface(*kind)
      .filter(|surface| surface.layer == *proxy)
    else {
      return;
    };
    match event {
      zwlr_layer_surface_v1::Event::Configure {
        serial,
        width,
        height,
      } => {
        proxy.ack_configure(serial);
        let (w, h) = surface.requested;
        let (Ok(width), Ok(height)) = (i32::try_from(width), i32::try_from(height)) else {
          surface.configure = None;
          return;
        };
        let size = (
          if width == 0 { w } else { width },
          if height == 0 { h } else { height },
        );
        if *kind == Layer::Picker {
          // The picker fills the output and centers its card, so its blur moves with the size.
          surface.requested = size;
          surface.blur_size = None;
          surface.card = None;
        }
        surface.configure = Some(size);
        surface.dirty = true;
      }
      zwlr_layer_surface_v1::Event::Closed => match *kind {
        Layer::Bar => state.close_bar(),
        Layer::Popup => state.close_popup(),
        Layer::Picker => {
          state.close_picker();
          state.model.borrow_mut().picker.close();
        }
        Layer::Corner(name, corner) => {
          state.corners.remove(&(name, corner));
        }
        Layer::Backdrop => {}
      },
      _ => {}
    }
  }
}

impl Dispatch<wl_callback::WlCallback, Layer> for Desktop {
  fn event(
    state: &mut Self,
    callback: &wl_callback::WlCallback,
    _: wl_callback::Event,
    kind: &Layer,
    _: &Connection,
    _: &QueueHandle<Self>,
  ) {
    let shared = state.model.clone();
    let mut model = shared.borrow_mut();
    let Some(surface) = state
      .surface(*kind)
      .filter(|surface| surface.frame.as_ref() == Some(callback))
    else {
      return;
    };
    surface.frame = None;
    // Animations advance by wall-clock time, one step per frame of the display.
    let now = Instant::now();
    match kind {
      Layer::Bar => {
        if surface.motion.is_some() || model.panel_hover_animating() {
          surface.dirty = true;
        }
        if model.wide_music() && !model.lyrics_view() && model.list_started.is_some() {
          surface.damage.add(ui::BarRegion::MusicList);
          if model.list_progress() >= 1. {
            model.list_started = None;
          }
        }
        if model.step_scroll(now) {
          match model.scroll_region() {
            Some(region) => surface.damage.add(region),
            None => surface.dirty = true,
          }
        }
        for (active, region) in [
          (model.header_hover_animating(), ui::BarRegion::Header),
          (model.lyric_scroll_animating(), ui::BarRegion::Lyrics),
          (
            model.music_marquee(ui::BarRegion::MusicTitle),
            ui::BarRegion::MusicTitle,
          ),
          (
            model.music_marquee(ui::BarRegion::MusicRow),
            ui::BarRegion::MusicRow,
          ),
        ] {
          if active {
            surface.damage.add(region);
          }
        }
      }
      Layer::Popup if model.timed_popups() => surface.damage.add(ui::BarRegion::Countdown),
      Layer::Picker if model.picker.animate(now) => {
        surface.dirty = true;
        drop(model);
        state.hover_picker();
      }
      _ => {}
    }
  }
}

struct Unmapped(u64);

impl Dispatch<wl_callback::WlCallback, Unmapped> for Desktop {
  fn event(
    state: &mut Self,
    _: &wl_callback::WlCallback,
    _: wl_callback::Event,
    unmapped: &Unmapped,
    _: &Connection,
    _: &QueueHandle<Self>,
  ) {
    state.model.borrow_mut().picker.unmapped(unmapped.0);
  }
}

impl Dispatch<wl_buffer::WlBuffer, Layer> for Desktop {
  fn event(
    state: &mut Self,
    proxy: &wl_buffer::WlBuffer,
    _: wl_buffer::Event,
    kind: &Layer,
    _: &Connection,
    _: &QueueHandle<Self>,
  ) {
    if let Some(surface) = state.surface(*kind)
      && let Some(buffer) = surface
        .backing
        .iter_mut()
        .find(|buffer| &buffer.handle == proxy)
    {
      buffer.busy = false;
    }
  }
}

impl Dispatch<wl_seat::WlSeat, ()> for Desktop {
  fn event(
    state: &mut Self,
    seat: &wl_seat::WlSeat,
    event: wl_seat::Event,
    _: &(),
    _: &Connection,
    qh: &QueueHandle<Self>,
  ) {
    if let wl_seat::Event::Capabilities {
      capabilities: WEnum::Value(caps),
    } = event
    {
      if caps.contains(wl_seat::Capability::Keyboard) {
        if state.keyboard.is_none() {
          state.keyboard = Some(seat.get_keyboard(qh, ()));
        }
      } else if let Some(keyboard) = state.keyboard.take() {
        keyboard.release();
        state.keyboard_state = None;
        state.keyboard_repeat = None;
        state.repeated_key = None;
        state.bar_keyboard_focus = false;
        state.backdrop_keyboard_focus = false;
        state.picker_keyboard_focus = false;
      }
      if caps.contains(wl_seat::Capability::Pointer) {
        if state.pointer.is_none() {
          let pointer = seat.get_pointer(qh, ());
          state.cursor = state
            .cursor_shapes
            .as_ref()
            .map(|shapes| shapes.get_pointer(&pointer, qh, ()));
          state.pointer = Some(pointer);
        }
      } else if let Some(pointer) = state.pointer.take() {
        if let Some(cursor) = state.cursor.take() {
          cursor.destroy();
        }
        pointer.release();
        state.leave_pointer();
        state.model.borrow_mut().cancel_pointer_drag();
        invalidate(&mut state.bar);
      }
    }
  }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Desktop {
  fn event(
    state: &mut Self,
    proxy: &wl_keyboard::WlKeyboard,
    event: wl_keyboard::Event,
    _: &(),
    _: &Connection,
    _: &QueueHandle<Self>,
  ) {
    use wl_keyboard::Event;
    if state.keyboard.as_ref() != Some(proxy) {
      return;
    }
    use xkbcommon::xkb;
    match event {
      Event::Keymap {
        format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
        fd,
        size,
      } => {
        let mut bytes = vec![0; size as usize];
        if std::fs::File::from(fd).read_exact_at(&mut bytes, 0).is_ok()
          && let Ok(mut keymap) = String::from_utf8(bytes)
        {
          keymap.truncate(keymap.trim_end_matches('\0').len());
          let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
          if let Some(map) = xkb::Keymap::new_from_string(
            &context,
            keymap,
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
          ) {
            state.repeated_key = None;
            state.keyboard_state = Some(xkb::State::new(&map));
          }
        }
      }
      Event::Enter { surface, .. } if state.current(&surface) == Some(Layer::Bar) => {
        state.bar_keyboard_focus = true;
      }
      // The grabbed bar cannot take focus above the exclusive backdrop, which handles its keys.
      Event::Enter { surface, .. } if state.current(&surface) == Some(Layer::Backdrop) => {
        state.bar_keyboard_focus = true;
        state.backdrop_keyboard_focus = true;
      }
      Event::Enter { surface, .. } if state.current(&surface) == Some(Layer::Picker) => {
        state.picker_keyboard_focus = true;
      }
      Event::Leave { surface, .. }
        if matches!(state.current(&surface), Some(Layer::Bar | Layer::Backdrop)) =>
      {
        state.backdrop_keyboard_focus = false;
        state.bar_keyboard_focus = false;
        state.repeated_key = None;
        state.actions.push(Action::BarFocusLost);
      }
      Event::Leave { surface, .. } if state.current(&surface) == Some(Layer::Picker) => {
        state.picker_keyboard_focus = false;
        state.repeated_key = None;
        state.model.borrow_mut().picker.close();
      }
      Event::RepeatInfo { rate, delay } => {
        state.keyboard_repeat = (rate > 0).then(|| {
          (
            Duration::from_millis(delay.max(0) as u64),
            Duration::from_millis((1000 / rate as u64).max(1)),
          )
        });
        state.repeated_key = None;
      }
      Event::Modifiers {
        mods_depressed,
        mods_latched,
        mods_locked,
        group,
        ..
      } => {
        // A held shortcut must not become text when its modifiers are released.
        state.repeated_key = None;
        if let Some(keyboard) = &mut state.keyboard_state {
          keyboard.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
        }
      }
      Event::Key {
        key,
        state: WEnum::Value(wl_keyboard::KeyState::Pressed),
        ..
      } if state.picker_keyboard_focus => {
        state.repeated_key = None;
        if state.picker_key(key) {
          state.repeated_key = state
            .keyboard_repeat
            .map(|(delay, _)| (key, Instant::now() + delay));
        }
      }
      Event::Key {
        key,
        state: WEnum::Value(wl_keyboard::KeyState::Pressed),
        ..
      } if state.bar_keyboard_focus => {
        state.repeated_key = None;
        let Some(keyboard) = &state.keyboard_state else {
          return;
        };
        let code = xkb::Keycode::new(key.saturating_add(8));
        let symbol = keyboard.key_get_one_sym(code);
        let repeatable = keyboard.get_keymap().key_repeats(code);
        let ctrl = keyboard.mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE);
        let shift = keyboard.mod_name_is_active(xkb::MOD_NAME_SHIFT, xkb::STATE_MODS_EFFECTIVE);
        let raw = symbol.raw();
        if raw == xkb::keysyms::KEY_Escape {
          state.actions.push(Action::DismissBar);
        } else if ctrl && (xkb::keysyms::KEY_1..=xkb::keysyms::KEY_5).contains(&raw) {
          if let Some(action) = state
            .model
            .borrow_mut()
            .music_tab_shortcut((raw - xkb::keysyms::KEY_1) as usize)
          {
            state.actions.push(action);
            invalidate(&mut state.bar);
          }
        } else if matches!(raw, xkb::keysyms::KEY_Up | xkb::keysyms::KEY_Down) {
          if state
            .model
            .borrow_mut()
            .scroll_focused_panel(raw == xkb::keysyms::KEY_Down)
          {
            state.actions.push(Action::SmallCovers);
            invalidate(&mut state.bar);
          }
        } else if let Some(forward) = match raw {
          xkb::keysyms::KEY_Left | xkb::keysyms::KEY_h | xkb::keysyms::KEY_ISO_Left_Tab => {
            Some(false)
          }
          xkb::keysyms::KEY_Right | xkb::keysyms::KEY_l | xkb::keysyms::KEY_Tab => Some(true),
          _ => None,
        } && state.model.borrow_mut().cycle_history_tab(forward)
        {
          invalidate(&mut state.bar);
        } else if raw == xkb::keysyms::KEY_Home && state.model.borrow_mut().follow_lyrics() {
          invalidate(&mut state.bar);
        } else if raw == xkb::keysyms::KEY_space && !state.model.borrow().search_keyboard() {
          if let Some(action) = state.model.borrow().toggle_from_lyrics() {
            state.actions.push(action);
          }
        } else if matches!(raw, xkb::keysyms::KEY_Return | xkb::keysyms::KEY_KP_Enter) {
          state.repeated_key = None;
          let mut model = state.model.borrow_mut();
          if let Some(action) = model.activate_search_focus(ctrl) {
            state.actions.push(action);
            invalidate(&mut state.bar);
          } else if model.search_keyboard()
            && !model.search_has_focus_row()
            && !model.search_query.trim().is_empty()
          {
            state
              .actions
              .push(Action::Search(model.search_query.trim().to_owned()));
          }
        } else if ((matches!(raw, xkb::keysyms::KEY_v | xkb::keysyms::KEY_V) && ctrl)
          || (raw == xkb::keysyms::KEY_Insert && shift))
          && state.model.borrow().search_keyboard()
        {
          state.actions.push(Action::PasteSearch);
        } else if state.edit_search_key(key) {
          state.repeated_key = state
            .keyboard_repeat
            .filter(|_| repeatable)
            .map(|(delay, _)| (key, Instant::now() + delay));
        }
      }
      Event::Key {
        key,
        state: WEnum::Value(wl_keyboard::KeyState::Released),
        ..
      } if state.repeated_key.is_some_and(|(held, _)| held == key) => {
        state.repeated_key = None;
      }
      _ => {}
    }
  }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Desktop {
  fn event(
    state: &mut Self,
    proxy: &wl_pointer::WlPointer,
    event: wl_pointer::Event,
    _: &(),
    _: &Connection,
    _: &QueueHandle<Self>,
  ) {
    use wl_pointer::Event;
    if state.pointer.as_ref() != Some(proxy) {
      return;
    }
    match event {
      Event::Enter {
        serial,
        surface,
        surface_x,
        surface_y,
      } => {
        // Windows such as games can leave the cursor hidden.
        if let Some(cursor) = &state.cursor {
          cursor.set_shape(serial, wp_cursor_shape_device_v1::Shape::Default);
        }
        let Some(target) = state.current(&surface) else {
          return;
        };
        state.target = Some(target);
        state.move_pointer(surface_x, surface_y);
        if state.target == Some(Layer::Bar) {
          let mut model = state.model.borrow_mut();
          model.pointer_generation = model.pointer_generation.wrapping_add(1);
          model.bar_visible = true;
          model.hover_bar(Some(state.xy));
          invalidate(&mut state.bar);
        }
      }
      // Leaving a closed surface must not end hover on its replacement.
      Event::Leave { surface, .. } if state.current(&surface) == state.target => {
        state.leave_pointer();
      }
      Event::Motion {
        surface_x,
        surface_y,
        ..
      } => {
        state.move_pointer(surface_x, surface_y);
        if state.target == Some(Layer::Bar) {
          let mut model = state.model.borrow_mut();
          let mut changed = model.hover_bar(Some(state.xy));
          changed |= model.drag_music(surface_x as i32, surface_y as i32);
          if let Some((slider, value)) = &mut model.slider_preview {
            let next = slider.position(surface_x as i32);
            if *value != next {
              changed = true;
              *value = next;
              state.actions.push(Action::Volume(*slider, Some(next)));
            }
          }
          if changed && let Some(bar) = &mut state.bar {
            bar.dirty = true;
          }
        }
      }
      Event::Button {
        button,
        state: WEnum::Value(wl_pointer::ButtonState::Pressed),
        ..
      } if state.target == Some(Layer::Picker) => {
        match state.picker_pointer() {
          Some((x, y)) => {
            if button == 0x110
              && let Some(command) = state.model.borrow_mut().picker.click(x, y)
            {
              state.actions.push(Action::Picker(command));
            }
          }
          None => state.model.borrow_mut().picker.close(),
        }
        invalidate(&mut state.picker);
      }
      Event::Button { .. } if state.target == Some(Layer::Backdrop) => {}
      Event::Button {
        button,
        state: WEnum::Value(wl_pointer::ButtonState::Pressed),
        ..
      } if matches!(button, 0x110 | 0x111) => {
        let Some(target) = state.target else { return };
        let (x, y) = state.xy;
        let model = &mut *state.model.borrow_mut();
        match model.hit(target, x as i32, y as i32, button == 0x111) {
          Some(Action::Volume(slider, Some(value))) => {
            model.slider_preview = Some((slider, value));
            state.actions.push(Action::Volume(slider, Some(value)));
          }
          Some(action) => state.actions.push(action),
          None => {}
        }
        invalidate(&mut state.bar);
      }
      Event::Button {
        button: 0x110,
        state: WEnum::Value(wl_pointer::ButtonState::Released),
        ..
      } => {
        let mut model = state.model.borrow_mut();
        let slider = model.slider_preview.take().is_some();
        if let Some(action) = model.finish_music_drag() {
          state.actions.push(action);
        }
        if slider || state.target == Some(Layer::Bar) {
          invalidate(&mut state.bar);
        }
      }
      Event::AxisSource {
        axis_source: WEnum::Value(source),
      } => state.axis.source = Some(source),
      Event::Axis {
        axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
        value,
        ..
      } => state.axis.value += value,
      Event::AxisDiscrete {
        axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
        discrete,
      } => state.axis.discrete += discrete,
      Event::AxisValue120 {
        axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
        value120,
      } => state.axis.value120 += value120,
      // Scrolling is applied once per frame, which groups a notch with its axis value.
      Event::Frame => {
        let Some(delta) = std::mem::take(&mut state.axis).delta() else {
          return;
        };
        match state.target {
          Some(Layer::Picker) => {
            if state.picker_pointer().is_some() && state.model.borrow_mut().picker.scroll(delta) {
              state
                .actions
                .push(Action::Picker(picker::Command::Previews));
              state.hover_picker();
              invalidate(&mut state.picker);
            }
          }
          Some(Layer::Bar) => {
            let mut model = state.model.borrow_mut();
            if model.scroll(delta, state.xy.0 as i32, state.xy.1 as i32) {
              if model.panel == ui::Panel::Music {
                state.actions.push(Action::SmallCovers);
              }
              invalidate(&mut state.bar);
            }
          }
          _ => {}
        }
      }
      _ => {}
    }
  }
}

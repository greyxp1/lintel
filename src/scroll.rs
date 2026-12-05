use std::time::Instant;

/// How far one input event scrolls.
#[derive(Clone, Copy, Debug)]
pub enum Delta {
  /// Wheel notches or key presses, eased over a few frames.
  Steps(f64),
  /// Touchpad and other continuous motion in pixels, followed exactly.
  Pixels(f64),
}

impl Delta {
  /// The signed amount, whose sign is the direction.
  pub fn amount(self) -> f64 {
    match self {
      Self::Steps(amount) | Self::Pixels(amount) => amount,
    }
  }
}

/// The easing rate per second, which settles a wheel notch in roughly 150 ms.
const DECAY: f64 = 22.0;
/// The distance under which an easing scroll lands on its target.
const SETTLE: f64 = 0.25;

/// Rounds a scroll offset to whole device pixels.
pub fn snap(offset: f64, scale: f64) -> f64 {
  let scale = scale.max(1.0);
  (offset * scale).round() / scale
}

/// A pixel scroll position that eases toward its target while a step animates.
#[derive(Clone, Copy, Default)]
pub struct Scroll {
  offset: f64,
  target: f64,
  unbounded: bool,
  /// When the offset was last advanced, while it is still easing toward the target.
  moved: Option<Instant>,
}

impl Scroll {
  pub fn at(offset: f64) -> Self {
    Self {
      offset,
      target: offset,
      unbounded: false,
      moved: None,
    }
  }

  /// Eases from `from`, which may lie outside the content, to `to`.
  pub fn easing(from: f64, to: f64) -> Self {
    let mut scroll = Self {
      offset: from,
      target: to,
      unbounded: true,
      moved: None,
    };
    scroll.settle();
    scroll
  }

  /// The shown offset, bounded unless explicitly easing back from outside the content.
  pub fn offset(&self, max: f64) -> f64 {
    if self.unbounded && self.animating() {
      self.offset
    } else {
      self.offset.clamp(0.0, max.max(0.0))
    }
  }

  /// Where the offset is heading.
  pub fn target(&self, max: f64) -> f64 {
    self.target.clamp(0.0, max.max(0.0))
  }

  pub fn animating(&self) -> bool {
    self.moved.is_some()
  }

  /// Applies an input event where steps are `step` pixels apart, returning whether it moved.
  pub fn scroll(&mut self, delta: Delta, step: f64, max: f64) -> bool {
    let max = max.max(0.0);
    self.offset = self.offset(max);
    let previous = (self.offset, self.target);
    match delta {
      Delta::Steps(steps) => self.target = (self.target(max) + steps * step).clamp(0.0, max),
      Delta::Pixels(pixels) => {
        // An easing offset outside the content may only move back toward it.
        self.offset = (self.offset + pixels).clamp(self.offset.min(0.0), self.offset.max(max));
        self.target = (self.target(max) + pixels).clamp(0.0, max);
      }
    }
    self.settle();
    previous != (self.offset, self.target)
  }

  /// Eases toward `target`, returning whether that changes where the offset is heading.
  pub fn ease_to(&mut self, target: f64, max: f64) -> bool {
    self.offset = self.offset(max);
    let previous = self.target;
    self.target = target.clamp(0.0, max.max(0.0));
    self.settle();
    previous != self.target
  }

  fn settle(&mut self) {
    if (self.offset - self.target).abs() < SETTLE {
      self.offset = self.target;
      self.moved = None;
      self.unbounded = false;
    } else if self.moved.is_none() {
      self.moved = Some(Instant::now());
    }
  }

  /// Advances the easing to `now`, returning whether the offset changed.
  pub fn step(&mut self, now: Instant, max: f64) -> bool {
    let previous = self.offset;
    self.offset = self.offset(max);
    self.target = self.target(max);
    let Some(moved) = self.moved else {
      return self.offset != previous;
    };
    let elapsed = now.saturating_duration_since(moved).as_secs_f64();
    self.offset = self.target + (self.offset - self.target) * (-elapsed * DECAY).exp();
    self.moved = Some(now);
    self.settle();
    self.offset != previous
  }
}

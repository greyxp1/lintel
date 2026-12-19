use crate::github::{Icon, Info};

use super::*;

pub(super) fn row(
  cr: &Context,
  notice: &Notice,
  info: Info,
  left: i32,
  right: i32,
  y: i32,
) -> cairo::Result<()> {
  cr.save()?;
  cr.translate(f64::from(left), f64::from(y + 1));
  status(cr, info.icon)?;
  cr.restore()?;

  let x = left + 22;
  let mut end = right;
  if let Some(avatar) = &notice.image {
    end -= 22;
    picture(cr, Some(avatar), end, y + 5, 22, "")?;
    end -= 6;
  }
  color(cr, DIM, 1.0);
  let seconds = gio::glib::real_time() / 1_000_000 - info.updated;
  let age = match seconds {
    ..60 => "now".to_owned(),
    60..3600 => format!("{}m", seconds / 60),
    3600..86400 => format!("{}h", seconds / 3600),
    _ => format!("{}d", seconds / 86400),
  };
  label(cr, &age, (end - 38, y, 38), 11, Normal, Right);
  label(cr, &notice.body, (x, y, end - x - 40), 11, Normal, Left);
  color(cr, if notice.seen { DIM } else { TEXT }, 1.0);
  label(cr, &notice.summary, (x, y + 14, end - x), 13, Normal, Left);
  Ok(())
}

fn status(cr: &Context, icon: Icon) -> cairo::Result<()> {
  use Icon::*;
  let ink = match icon {
    Pull | Issue | Passed => 0xa6e3a1,
    Closed | Failed => ERROR,
    Merged | Completed => ACCENT,
    Draft | Unplanned | Unknown => DIM,
  };
  color(cr, ink, 1.0);
  cr.new_path();
  cr.set_line_width(1.6);
  cr.set_line_cap(cairo::LineCap::Round);
  cr.set_line_join(cairo::LineJoin::Round);
  let node = |x, y| {
    cr.new_sub_path();
    cr.arc(x, y, 1.8, 0.0, TAU);
  };
  match icon {
    Pull | Closed | Merged | Draft => {
      node(3., 3.);
      node(3., 13.);
      cr.move_to(3., 5.);
      cr.line_to(3., 11.);
      if matches!(icon, Merged) {
        node(13., 10.);
        cr.move_to(3., 5.);
        cr.curve_to(4., 9., 7., 10., 11., 10.);
      } else {
        node(13., 13.);
        if matches!(icon, Closed) {
          cr.move_to(10., 1.);
          cr.line_to(15., 6.);
          cr.move_to(15., 1.);
          cr.line_to(10., 6.);
          cr.move_to(13., 9.);
          cr.line_to(13., 11.);
        } else if matches!(icon, Draft) {
          node(13., 3.);
          cr.move_to(13., 7.);
          cr.line_to(13., 8.);
        } else {
          cr.move_to(10., 1.);
          cr.line_to(8., 3.);
          cr.line_to(10., 5.);
          cr.move_to(8., 3.);
          cr.line_to(11., 3.);
          cr.curve_to(12., 3., 13., 4., 13., 5.);
          cr.line_to(13., 11.);
        }
      }
    }
    Failed => {
      cr.move_to(4., 4.);
      cr.line_to(12., 12.);
      cr.move_to(12., 4.);
      cr.line_to(4., 12.);
    }
    _ => {
      cr.arc(8., 8., 7., 0., TAU);
      cr.stroke()?;
      match icon {
        Completed | Passed => {
          cr.move_to(5., 8.);
          cr.line_to(7., 10.);
          cr.line_to(11., 6.);
        }
        Unplanned => {
          cr.move_to(3., 13.);
          cr.line_to(13., 3.);
        }
        Issue => {
          cr.arc(8., 8., 2., 0., TAU);
          cr.fill()?;
        }
        _ => {}
      }
    }
  }
  cr.stroke()
}

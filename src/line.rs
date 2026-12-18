//! Single-line text editing with a byte cursor, shared by the music search and the picker.

use xkbcommon::xkb::keysyms;

const MAX_LEN: usize = 256;

fn previous(text: &str, cursor: usize) -> usize {
  text[..cursor]
    .char_indices()
    .next_back()
    .map_or(0, |(index, _)| index)
}

fn next(text: &str, cursor: usize) -> usize {
  cursor + text[cursor..].chars().next().map_or(0, char::len_utf8)
}

fn word_start(text: &str, cursor: usize) -> usize {
  text[..cursor]
    .trim_end()
    .trim_end_matches(|c: char| !c.is_whitespace())
    .len()
}

fn word_end(text: &str, cursor: usize) -> usize {
  let rest = text[cursor..]
    .trim_start()
    .trim_start_matches(|c: char| !c.is_whitespace());
  text.len() - rest.len()
}

/// Inserts `input` at the cursor, cut short to keep the text within the length limit.
pub fn insert(text: &mut String, cursor: &mut usize, input: &str) {
  let mut end = input.len().min(MAX_LEN.saturating_sub(text.len()));
  while !input.is_char_boundary(end) {
    end -= 1;
  }
  text.insert_str(*cursor, &input[..end]);
  *cursor += end;
}

/// Applies a cursor movement, deletion or typed `input`, returning whether the key was handled.
pub fn key(text: &mut String, cursor: &mut usize, sym: u32, ctrl: bool, input: &str) -> bool {
  let at = *cursor;
  let (target, delete) = match sym {
    keysyms::KEY_Left if ctrl => (word_start(text, at), false),
    keysyms::KEY_Left => (previous(text, at), false),
    keysyms::KEY_Right if ctrl => (word_end(text, at), false),
    keysyms::KEY_Right => (next(text, at), false),
    keysyms::KEY_Home => (0, false),
    keysyms::KEY_a | keysyms::KEY_A if ctrl => (0, false),
    keysyms::KEY_End => (text.len(), false),
    keysyms::KEY_e | keysyms::KEY_E if ctrl => (text.len(), false),
    keysyms::KEY_BackSpace if ctrl => (word_start(text, at), true),
    keysyms::KEY_BackSpace => (previous(text, at), true),
    keysyms::KEY_Delete if ctrl => (word_end(text, at), true),
    keysyms::KEY_Delete => (next(text, at), true),
    keysyms::KEY_w | keysyms::KEY_W if ctrl => (word_start(text, at), true),
    keysyms::KEY_u | keysyms::KEY_U if ctrl => (0, true),
    keysyms::KEY_k | keysyms::KEY_K if ctrl => (text.len(), true),
    _ if !ctrl && !input.is_empty() && !input.chars().any(char::is_control) => {
      insert(text, cursor, input);
      return true;
    }
    _ => return false,
  };
  if delete {
    let start = at.min(target);
    text.replace_range(start..at.max(target), "");
    *cursor = start;
  } else {
    *cursor = target;
  }
  true
}

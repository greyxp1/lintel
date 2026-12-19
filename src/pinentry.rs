//! An Assuan pinentry that answers the `rbw` master password prompt from a file and asks on the
//! terminal for anything else.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{Ordering, compiler_fence};

use rustix::termios::{LocalModes, OptionalActions, SpecialCodeIndex, tcgetattr, tcsetattr};

/// Bytes accepted for one secret, so its buffer never reallocates and leaves copies behind.
const LIMIT: usize = 256;
/// Capacity of a secret, which fits its Assuan-escaped form.
const CAPACITY: usize = LIMIT * 3 + 2;
const CANCELLED: &str = "ERR 83886179 Operation cancelled";
/// The prompt `rbw` sets for every master password request.
const MASTER: &str = "Master Password";

/// Bytes that are overwritten when dropped.
struct Secret(Vec<u8>);

impl Secret {
  fn new() -> Self {
    Self(Vec::with_capacity(CAPACITY))
  }

  fn pop(&mut self) {
    while let Some(byte) = self.0.last_mut() {
      let continuation = *byte & 0xc0 == 0x80;
      unsafe { std::ptr::write_volatile(byte, 0) };
      self.0.pop();
      if !continuation {
        break;
      }
    }
    compiler_fence(Ordering::SeqCst);
  }

  fn clear(&mut self) {
    for byte in &mut self.0 {
      unsafe { std::ptr::write_volatile(byte, 0) };
    }
    compiler_fence(Ordering::SeqCst);
    self.0.clear();
  }

  /// Escapes the bytes Assuan lines cannot carry.
  fn encode(&self) -> Self {
    let mut encoded = Self::new();
    for &byte in &self.0 {
      match byte {
        b'%' | b'\r' | b'\n' => {
          let hex = b"0123456789ABCDEF";
          encoded.0.extend([
            b'%',
            hex[usize::from(byte >> 4)],
            hex[usize::from(byte & 15)],
          ]);
        }
        _ => encoded.0.push(byte),
      }
    }
    encoded
  }
}

impl Drop for Secret {
  fn drop(&mut self) {
    self.clear();
  }
}

fn encode(text: &str) -> String {
  text
    .replace('%', "%25")
    .replace('\r', "%0D")
    .replace('\n', "%0A")
}

fn decode(text: &str) -> String {
  let bytes = text.as_bytes();
  let mut decoded = Vec::with_capacity(bytes.len());
  let mut index = 0;
  while index < bytes.len() {
    let escape = bytes
      .get(index + 1..index + 3)
      .filter(|hex| bytes[index] == b'%' && hex.iter().all(u8::is_ascii_hexdigit))
      .and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
    if let Some(byte) = escape {
      decoded.push(byte);
      index += 3;
    } else {
      decoded.push(bytes[index]);
      index += 1;
    }
  }
  String::from_utf8_lossy(&decoded).into_owned()
}

#[derive(Default)]
struct Request {
  prompt: String,
  desc: String,
  error: String,
}

/// Serves the Assuan pinentry protocol on standard input and output.
pub fn run() -> crate::Result<()> {
  let mut args = std::env::args().skip(1);
  let mut tty = None;
  while let Some(arg) = args.next() {
    if arg == "--ttyname" || arg == "-T" {
      tty = args.next();
    }
  }
  let mut out = io::stdout().lock();
  writeln!(out, "OK Lintel pinentry")?;
  let mut request = Request::default();
  for line in io::stdin().lock().lines() {
    let line = line?;
    let (command, value) = line.split_once(' ').unwrap_or((&line, ""));
    match command.to_ascii_uppercase().as_str() {
      "SETPROMPT" => request.prompt = decode(value),
      "SETDESC" => request.desc = decode(value),
      "SETERROR" => request.error = decode(value),
      "OPTION" => {
        if let Some(name) = value.strip_prefix("ttyname=") {
          tty = Some(decode(name));
        }
      }
      "RESET" => request = Request::default(),
      "GETPIN" => {
        let pin = if request.prompt == MASTER {
          master(&request.error)
        } else {
          ask_tty(tty.as_deref().unwrap_or("/dev/tty"), &request)
        };
        // Like other pinentries, an error only applies to the next prompt.
        request.error.clear();
        match pin {
          Ok(Some(pin)) => {
            out.write_all(b"D ")?;
            out.write_all(&pin.0)?;
            out.write_all(b"\n")?;
          }
          Ok(None) => {
            writeln!(out, "{CANCELLED}")?;
            continue;
          }
          Err(error) => {
            writeln!(out, "ERR 83886081 {}", encode(&error.to_string()))?;
            continue;
          }
        }
      }
      "BYE" => {
        writeln!(out, "OK closing connection")?;
        break;
      }
      "SETTITLE" | "SETOK" | "SETCANCEL" | "SETNOTOK" | "SETTIMEOUT" | "SETKEYINFO"
      | "SETREPEAT" | "SETREPEATERROR" | "SETQUALITYBAR" | "SETQUALITYBAR_TT" | "NOP" => {}
      _ => {
        writeln!(out, "ERR 83886355 Unknown IPC command")?;
        continue;
      }
    }
    writeln!(out, "OK")?;
  }
  Ok(())
}

/// Reads the encoded master password from `$XDG_DATA_HOME/lintel/rbw-password`.
fn master(error: &str) -> io::Result<Option<Secret>> {
  let data = std::env::var_os("XDG_DATA_HOME")
    .map(PathBuf::from)
    .filter(|path| path.is_absolute())
    .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
    .ok_or_else(|| io::Error::other("HOME is required"))?;
  let path = data.join("lintel/rbw-password");
  // `rbw` retries a rejected password, and the file would only give the same answer.
  if !error.is_empty() {
    return Err(io::Error::other(format!(
      "{} was rejected: {error}",
      path.display()
    )));
  }
  let mut password = Secret::new();
  File::open(&path)
    .and_then(|file| file.take(LIMIT as u64).read_to_end(&mut password.0))
    .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?;
  Ok(Some(password.encode()))
}

/// Asks on the terminal and returns the encoded answer, or none on Ctrl-C, Ctrl-D or end of input.
fn ask_tty(path: &str, request: &Request) -> io::Result<Option<Secret>> {
  let mut tty = OpenOptions::new().read(true).write(true).open(path)?;
  for line in [&request.error, &request.desc] {
    if !line.is_empty() {
      writeln!(tty, "{line}")?;
    }
  }
  let prompt = request.prompt.trim_end_matches([':', ' ']);
  write!(tty, "{}: ", if prompt.is_empty() { "PIN" } else { prompt })?;
  let saved = tcgetattr(&tty)?;
  let mut raw = saved.clone();
  // Ctrl-C reaches the prompt as a cancel instead of signalling the terminal's foreground job.
  raw.local_modes &= !(LocalModes::ECHO | LocalModes::ICANON | LocalModes::ISIG);
  raw.special_codes[SpecialCodeIndex::VMIN] = 1;
  raw.special_codes[SpecialCodeIndex::VTIME] = 0;
  tcsetattr(&tty, OptionalActions::Flush, &raw)?;
  let pin = read_pin(&mut tty);
  tcsetattr(&tty, OptionalActions::Flush, &saved)?;
  writeln!(tty)?;
  pin
}

fn read_pin(tty: &mut File) -> io::Result<Option<Secret>> {
  let mut pin = Secret::new();
  let mut byte = [0];
  loop {
    if tty.read(&mut byte)? == 0 {
      return Ok(None);
    }
    match byte[0] {
      b'\r' | b'\n' => return Ok(Some(pin.encode())),
      // Ctrl-C and Ctrl-D.
      3 | 4 => return Ok(None),
      // Backspace and Delete.
      8 | 127 => pin.pop(),
      // Ctrl-U.
      21 => pin.clear(),
      byte if pin.0.len() < LIMIT => pin.0.push(byte),
      _ => {}
    }
  }
}

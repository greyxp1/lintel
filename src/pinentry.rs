//! An Assuan pinentry that asks inside the Lintel picker that started `rbw unlock`, or on the
//! terminal otherwise. An enrolled PIN can stand in for the master password.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering, compiler_fence};
use std::thread;

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{AeadInOut, ChaCha20Poly1305, Key, KeyInit};
use rustix::rand::{GetRandomFlags, getrandom};
use rustix::termios::{LocalModes, OptionalActions, SpecialCodeIndex, tcgetattr, tcsetattr};

/// Bytes accepted for one secret, so its buffer never reallocates and leaves copies behind.
pub const LIMIT: usize = 256;
/// Capacity of a secret, which fits its Assuan-escaped form.
const CAPACITY: usize = LIMIT * 3 + 2;
const CANCELLED: &str = "ERR 83886179 Operation cancelled";
const ROUTE: &str = "lintel:";
/// The prompt `rbw` sets for every master password request.
const MASTER: &str = "Master Password";
/// Versions the PIN file format and is authenticated with its ciphertext.
const HEADER: &[u8] = b"lintel-rbw-pin\x01";
const SALT: usize = 16;
const NONCE: usize = 12;
const TAG: usize = 16;
const ATTEMPTS: usize = 3;

fn wipe(bytes: &mut [u8]) {
  for byte in bytes {
    unsafe { std::ptr::write_volatile(byte, 0) };
  }
  compiler_fence(Ordering::SeqCst);
}

/// Bytes that are overwritten when dropped.
pub struct Secret(Vec<u8>);

impl Secret {
  pub fn new() -> Self {
    Self(Vec::with_capacity(CAPACITY))
  }

  pub fn push(&mut self, text: &str) {
    if self.0.len() + text.len() <= LIMIT {
      self.0.extend_from_slice(text.as_bytes());
    }
  }

  pub fn pop(&mut self) {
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

  pub fn clear(&mut self) {
    wipe(&mut self.0);
    self.0.clear();
  }

  pub fn chars(&self) -> usize {
    self.0.iter().filter(|&&byte| byte & 0xc0 != 0x80).count()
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

#[derive(Clone, Default)]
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
  let route = std::env::var("PINENTRY_USER_DATA")
    .ok()
    .and_then(|data| data.strip_prefix(ROUTE).map(PathBuf::from));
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
        let ask = |request: &Request| match &route {
          Some(path) => ask_lintel(path, request),
          None => ask_tty(tty.as_deref().unwrap_or("/dev/tty"), request),
        };
        // An error means `rbw` rejected the last password, which may be a stale enrolled one.
        let pin = if request.prompt == MASTER && request.error.is_empty() {
          unlock(&request, ask)
        } else {
          ask(&request)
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

/// Asks for the enrolled PIN and returns the master password it decrypts, or asks for the master
/// password itself when no PIN is enrolled.
///
/// Prompts return Assuan-escaped secrets, so the PIN is compared and the password stored in that
/// form and sent as is.
fn unlock(
  request: &Request,
  ask: impl Fn(&Request) -> io::Result<Option<Secret>>,
) -> io::Result<Option<Secret>> {
  let file = match fs::read(store()?) {
    Ok(file) => file,
    Err(error) if error.kind() == io::ErrorKind::NotFound => return ask(request),
    Err(error) => return Err(error),
  };
  let decoded;
  let file = if file.starts_with(HEADER) {
    &file[..]
  } else {
    decoded = decode_pin_file(&file);
    decoded.as_deref().unwrap_or_default()
  };
  let Some(sealed) = Sealed::parse(file) else {
    let error = "Unreadable PIN file, run lintel pinentry enroll again".into();
    return ask(&Request {
      error,
      ..request.clone()
    });
  };
  let mut prompt = Request {
    prompt: "PIN".into(),
    ..request.clone()
  };
  for _ in 0..ATTEMPTS {
    let Some(pin) = ask(&prompt)? else {
      return Ok(None);
    };
    if let Some(password) = sealed.open(&pin)? {
      return Ok(Some(password));
    }
    prompt.error = "Wrong PIN".into();
  }
  ask(&Request {
    error: "PIN failed, enter master password".into(),
    ..request.clone()
  })
}

/// Asks for the master password and a PIN on the terminal and stores the password encrypted with
/// the PIN.
pub fn enroll() -> crate::Result<()> {
  let ask = |prompt: &str| -> crate::Result<Secret> {
    let request = Request {
      prompt: prompt.into(),
      ..Request::default()
    };
    ask_tty("/dev/tty", &request)?
      .filter(|secret| !secret.0.is_empty())
      .ok_or_else(|| "cancelled".into())
  };
  let password = ask(MASTER)?;
  let pin = ask("PIN")?;
  if ask("Confirm PIN")?.0 != pin.0 {
    return Err("PINs do not match".into());
  }
  let sealed = encode_pin_file(&Sealed::seal(&password, &pin)?);
  let path = store()?;
  if let Some(dir) = path.parent() {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
  }
  // Renaming a complete file keeps an interrupted write from replacing the old one.
  let mut random = [0u8; 8];
  let mut filled = 0;
  while filled < random.len() {
    filled += getrandom(&mut random[filled..], GetRandomFlags::empty())?;
  }
  let temp = path.with_file_name(format!(
    "rbw-pin.{}.{:016x}.tmp",
    std::process::id(),
    u64::from_ne_bytes(random)
  ));
  let mut file = OpenOptions::new()
    .write(true)
    .create_new(true)
    .mode(0o600)
    .open(&temp)?;
  let written = file
    .write_all(&sealed)
    .and_then(|()| file.sync_all())
    .and_then(|()| fs::rename(&temp, &path));
  if written.is_err() {
    let _ = fs::remove_file(&temp);
  }
  Ok(written?)
}

/// Removes the enrolled PIN.
pub fn clear() -> crate::Result<()> {
  match fs::remove_file(store()?) {
    Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
    _ => Ok(()),
  }
}

fn store() -> io::Result<PathBuf> {
  let data = std::env::var_os("XDG_DATA_HOME")
    .map(PathBuf::from)
    .filter(|path| path.is_absolute())
    .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
    .ok_or_else(|| io::Error::other("HOME is required"))?;
  Ok(data.join("lintel/rbw-pin"))
}

fn encode_pin_file(bytes: &[u8]) -> Vec<u8> {
  const HEX: &[u8; 16] = b"0123456789abcdef";
  let mut encoded = Vec::with_capacity(bytes.len() * 2 + 1);
  for &byte in bytes {
    encoded.extend_from_slice(&[HEX[(byte >> 4) as usize], HEX[(byte & 15) as usize]]);
  }
  encoded.push(b'\n');
  encoded
}

fn decode_pin_file(bytes: &[u8]) -> Option<Vec<u8>> {
  let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
  let (pairs, []) = bytes.as_chunks::<2>() else {
    return None;
  };
  let digit = |b| match b {
    b'0'..=b'9' => Some(b - b'0'),
    b'a'..=b'f' => Some(b - b'a' + 10),
    _ => None,
  };
  pairs
    .iter()
    .map(|&[hi, lo]| Some(digit(hi)? << 4 | digit(lo)?))
    .collect()
}

/// The PIN file, holding the header, salt, nonce, tag and encrypted master password.
struct Sealed<'a> {
  salt: &'a [u8],
  nonce: &'a [u8],
  tag: &'a [u8],
  text: &'a [u8],
}

impl<'a> Sealed<'a> {
  fn parse(file: &'a [u8]) -> Option<Self> {
    let file = file.strip_prefix(HEADER)?;
    let (salt, file) = file.split_at_checked(SALT)?;
    let (nonce, file) = file.split_at_checked(NONCE)?;
    let (tag, text) = file.split_at_checked(TAG)?;
    (text.len() <= CAPACITY).then_some(Self {
      salt,
      nonce,
      tag,
      text,
    })
  }

  fn seal(password: &Secret, pin: &Secret) -> io::Result<Vec<u8>> {
    let mut random = [0; SALT + NONCE];
    let mut filled = 0;
    while filled < random.len() {
      filled += getrandom(&mut random[filled..], GetRandomFlags::empty())?;
    }
    let (salt, nonce) = random.split_at(SALT);
    let mut text = Secret::new();
    text.0.extend_from_slice(&password.0);
    let tag = cipher(pin, salt)?
      .encrypt_inout_detached(
        nonce.try_into().unwrap(),
        HEADER,
        text.0.as_mut_slice().into(),
      )
      .map_err(|_| io::Error::other("encryption failed"))?;
    Ok([HEADER, &random, &tag, &text.0].concat())
  }

  /// Decrypts the master password, or returns none for a wrong PIN.
  fn open(&self, pin: &Secret) -> io::Result<Option<Secret>> {
    let mut text = Secret::new();
    text.0.extend_from_slice(self.text);
    let opened = cipher(pin, self.salt)?.decrypt_inout_detached(
      self.nonce.try_into().unwrap(),
      HEADER,
      text.0.as_mut_slice().into(),
      self.tag.try_into().unwrap(),
    );
    Ok(opened.is_ok().then_some(text))
  }
}

/// Derives the file key from the PIN with interactive Argon2id parameters.
fn cipher(pin: &Secret, salt: &[u8]) -> io::Result<ChaCha20Poly1305> {
  struct Wiped(Key);
  impl Drop for Wiped {
    fn drop(&mut self) {
      wipe(&mut self.0);
    }
  }
  let mut key = Wiped(Key::default());
  let params = Params::new(64 * 1024, 3, 1, Some(key.0.len())).map_err(io::Error::other)?;
  Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
    .hash_password_into(&pin.0, salt, &mut key.0)
    .map_err(io::Error::other)?;
  Ok(ChaCha20Poly1305::new(&key.0))
}

/// Sends the request to the picker socket and returns its encoded answer, or none once the picker
/// closes.
fn ask_lintel(path: &PathBuf, request: &Request) -> io::Result<Option<Secret>> {
  let mut stream = UnixStream::connect(path)?;
  for field in [&request.prompt, &request.desc, &request.error] {
    writeln!(stream, "{}", encode(field))?;
  }
  stream.shutdown(std::net::Shutdown::Write)?;
  let mut answer = Secret::new();
  stream.take(CAPACITY as u64).read_to_end(&mut answer.0)?;
  if answer.0.is_empty() {
    return Ok(None);
  }
  if answer.0.len() == CAPACITY || !answer.0.ends_with(b"\n") {
    return Err(io::Error::new(
      io::ErrorKind::InvalidData,
      "Incomplete pinentry response",
    ));
  }
  answer.0.pop();
  if answer.0.contains(&b'\n') || answer.0.contains(&b'\r') {
    return Err(io::Error::new(
      io::ErrorKind::InvalidData,
      "Multiline pinentry response",
    ));
  }
  Ok(Some(answer))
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

/// A picker prompt waiting for the vault password.
pub struct Prompt {
  pub prompt: String,
  pub desc: String,
  pub error: String,
  pub input: Secret,
  answer: std::sync::mpsc::Sender<Secret>,
}

impl Prompt {
  pub fn submit(mut self) {
    let input = std::mem::replace(&mut self.input, Secret::new());
    let _ = self.answer.send(input);
  }
}

/// A private socket that routes pinentry requests to the picker until dropped.
pub struct Socket {
  listener: UnixListener,
  path: PathBuf,
}

impl Socket {
  pub fn bind() -> io::Result<Self> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
      .ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR is required"))?;
    let path = PathBuf::from(runtime).join(format!(
      "lintel-pinentry-{}-{}.sock",
      std::process::id(),
      COUNT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    let socket = Self { listener, path };
    fs::set_permissions(&socket.path, fs::Permissions::from_mode(0o600))?;
    Ok(socket)
  }

  /// The `PINENTRY_USER_DATA` value routing to this socket.
  pub fn route(&self) -> String {
    format!("{ROUTE}{}", self.path.display())
  }

  /// Runs `work` on another thread while forwarding pinentry requests to `prompts`.
  pub fn serve<T: Send>(
    &self,
    prompts: &async_channel::Sender<Prompt>,
    work: impl FnOnce() -> T + Send,
  ) -> T {
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
      let worker = scope.spawn(|| {
        struct WakeOnDrop<'a> {
          done: &'a AtomicBool,
          path: &'a std::path::Path,
        }
        impl Drop for WakeOnDrop<'_> {
          fn drop(&mut self) {
            self.done.store(true, Ordering::Release);
            drop(UnixStream::connect(self.path));
          }
        }
        let _wake = WakeOnDrop {
          done: &done,
          path: &self.path,
        };
        work()
      });
      for stream in self.listener.incoming() {
        if done.load(Ordering::Acquire) {
          break;
        }
        if let Ok(stream) = stream {
          forward(&stream, prompts);
        }
      }
      worker
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
  }
}

fn forward(stream: &UnixStream, prompts: &async_channel::Sender<Prompt>) {
  let mut reader = BufReader::new(stream);
  let mut field = || {
    let mut line = String::new();
    reader.read_line(&mut line).ok().filter(|read| *read > 0)?;
    Some(decode(line.trim_end_matches('\n')))
  };
  let (Some(prompt), Some(desc), Some(error)) = (field(), field(), field()) else {
    return;
  };
  let (answer, receive) = std::sync::mpsc::channel();
  let prompt = Prompt {
    prompt,
    desc,
    error,
    input: Secret::new(),
    answer,
  };
  // The picker drops the prompt without answering when it cancels.
  if prompts.send_blocking(prompt).is_ok()
    && let Ok(pin) = receive.recv()
  {
    let mut line = pin.encode();
    line.0.push(b'\n');
    let mut stream = stream;
    let _ = stream.write_all(&line.0);
  }
}

impl Drop for Socket {
  fn drop(&mut self) {
    let _ = fs::remove_file(&self.path);
  }
}

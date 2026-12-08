//! Song recognition through Shazam, fingerprinting desktop playback the same way as SongRec.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use serde::Deserialize;

use crate::services::{DEFAULT_TIMEOUT, Services};
use crate::ui::{MusicTab, Notice, Panel};
use crate::{Display, media};

const RATE: usize = 16000;
const WINDOW: usize = 2048;
const BINS: usize = WINDOW / 2 + 1;
const HOP: usize = 128;
const HISTORY: usize = 256;
/// Signatures are sent after each of these many seconds until Shazam finds a match.
const ATTEMPTS: [usize; 3] = [4, 8, 12];
const KEY: &str = "recognition";
const USER_AGENT: &str = "Shazam/3685 CFNetwork/1197 Darwin/20.0.0";

struct Match {
  title: String,
  artist: String,
  art: Option<String>,
}

/// Listens to the default output and searches for the recognized song, ignoring repeated requests.
pub fn identify(display: &Rc<Display>, services: &Rc<Services>) {
  if std::mem::replace(&mut display.model.borrow_mut().identifying, true) {
    return;
  }
  display.refresh();
  let (display, services) = (display.clone(), services.clone());
  crate::background(
    || {
      let found = listen()?;
      let art = found
        .as_ref()
        .and_then(|found| media::artwork(found.art.as_deref()?, 96));
      Ok((found, art))
    },
    move |result: Result<_, String>| {
      let mut state = display.model.borrow_mut();
      state.identifying = false;
      let open = state.wide_music();
      drop(state);
      display.refresh();
      let notice = match result {
        Ok((Some(found), _)) if open => return search(&display, &found),
        // The panel was closed while listening, so the result offers to reopen it.
        Ok((Some(found), art)) => {
          let notice = Notice {
            image: art.and_then(crate::ui::image),
            actions: vec![
              ("default".into(), "Search".into()),
              ("open".into(), "Search".into()),
            ],
            ..notice(&found.title, &found.artist)
          };
          let display = display.clone();
          services.notify_local(KEY.into(), notice, Some(DEFAULT_TIMEOUT * 2), move |_| {
            search(&display, &found);
          });
          return;
        }
        Ok((None, _)) => notice("No song recognized", ""),
        Err(error) => notice("Song recognition failed", &error),
      };
      services.notify_local(KEY.into(), notice, Some(DEFAULT_TIMEOUT), |_| {});
    },
  );
}

/// Opens the music panel's search for the song.
fn search(display: &Rc<Display>, found: &Match) {
  let mut state = display.model.borrow_mut();
  let opening = state.panel != Panel::Music;
  if opening {
    state.select(Panel::Music);
  }
  state.bar_visible = true;
  state.pointer_generation = state.pointer_generation.wrapping_add(1);
  state.music_tab = MusicTab::Search;
  state.search_query = format!("{} {}", found.title, found.artist);
  state.search_cursor = state.search_query.len();
  state.search_edited();
  state.search_pending = None;
  let query = state.search_query.clone();
  drop(state);
  if opening {
    crate::watch_music_clock(display);
    crate::fetch_art(display);
  }
  crate::search_music(query, display);
}

fn notice(summary: &str, body: &str) -> Notice {
  Notice {
    summary: summary.into(),
    body: body.into(),
    ..Notice::default()
  }
}

/// Kills the capture process when recognition ends.
struct Capture(Child);

impl Drop for Capture {
  fn drop(&mut self) {
    let _ = self.0.kill();
    let _ = self.0.wait();
  }
}

fn listen() -> Result<Option<Match>, String> {
  // A short latency makes parec deliver audio as it plays instead of in large blocks.
  let mut capture = Capture(
    Command::new("parec")
      .args([
        "--device=@DEFAULT_MONITOR@",
        "--raw",
        "--format=s16le",
        "--rate=16000",
        "--channels=1",
        "--latency-msec=100",
      ])
      .stdin(Stdio::null())
      .stdout(Stdio::piped())
      .stderr(Stdio::null())
      .spawn()
      .map_err(|error| format!("Could not run parec: {error}"))?,
  );
  let mut stdout = capture.0.stdout.take().ok_or("Could not capture audio")?;
  let (send, receive) = mpsc::channel();
  // Reading continues while a signature is looked up, so the capture never stalls.
  thread::spawn(move || {
    let mut buffer = [0; 8192];
    while let Ok(read @ 1..) = stdout.read(&mut buffer) {
      if send.send(buffer[..read].to_vec()).is_err() {
        break;
      }
    }
  });
  let started = Instant::now();
  let mut signature = Signature::default();
  let mut pending = Vec::new();
  for seconds in ATTEMPTS {
    let deadline = started + Duration::from_secs(seconds as u64 + 3);
    while signature.samples < seconds * RATE {
      let bytes = receive
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| "Could not capture desktop audio")?;
      pending.extend(bytes);
      let usable = pending.len() / (2 * HOP) * 2 * HOP;
      let samples: Vec<i16> = pending[..usable]
        .as_chunks()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .collect();
      pending.drain(..usable);
      signature.push(&samples);
    }
    if signature.peaks.iter().all(Vec::is_empty) {
      return Err("Nothing is playing".into());
    }
    if let Some(found) = lookup(&signature)? {
      return Ok(Some(found));
    }
  }
  Ok(None)
}

#[derive(Deserialize)]
struct Response {
  track: Option<Track>,
}

#[derive(Deserialize)]
struct Track {
  title: String,
  subtitle: String,
  #[serde(default)]
  images: Images,
}

#[derive(Default, Deserialize)]
struct Images {
  coverart: Option<String>,
}

fn lookup(signature: &Signature) -> Result<Option<Match>, String> {
  let timestamp = SystemTime::now()
    .duration_since(SystemTime::UNIX_EPOCH)
    .unwrap_or_default()
    .as_millis() as u64;
  let body = serde_json::json!({
    "geolocation": {"altitude": 300, "latitude": 45, "longitude": 2},
    "signature": {
      "samplems": signature.samples * 1000 / RATE,
      "timestamp": timestamp,
      "uri": format!(
        "data:audio/vnd.shazam.sig;base64,{}",
        gio::glib::base64_encode(&signature.encode())
      ),
    },
    "timestamp": timestamp,
    "timezone": "Europe/Paris",
  });
  let url = format!(
    "https://amp.shazam.com/discovery/v5/en-US/US/iphone/-/tag/{}/{}?sync=true&webv3=true\
     &sampling=true&connected=&shazamapiversion=v3&sharehub=true&hubv5minorversion=v5.1\
     &hidelb=true&video=v3",
    gio::glib::uuid_string_random().to_uppercase(),
    gio::glib::uuid_string_random().to_uppercase(),
  );
  let mut command = Command::new("curl");
  command.args([
    "--fail",
    "--silent",
    "--show-error",
    "--max-time",
    "10",
    "--header",
    "Content-Type: application/json",
    "--header",
    "Content-Language: en_US",
    "--user-agent",
    USER_AGENT,
    "--data-binary",
    "@-",
    "--",
    &url,
  ]);
  let output = crate::process::output(command, Some(body.to_string().as_bytes()))
    .map_err(|error| format!("Could not run curl: {error}"))?;
  let response = crate::process::stdout("curl", output)?;
  let response: Response =
    serde_json::from_slice(&response).map_err(|_| "Shazam sent an unexpected response")?;
  Ok(response.track.map(|track| Match {
    title: track.title,
    artist: track.subtitle,
    art: track.images.coverart,
  }))
}

/// Shazam's spectral peak fingerprint of 16 kHz mono audio.
struct Signature {
  window: Vec<f32>,
  twiddles: Vec<(f32, f32)>,
  ring: [i16; WINDOW],
  position: usize,
  /// The last spectra, and the same spectra with each peak spread over nearby bins and frames.
  spectra: Vec<[f32; BINS]>,
  spread: Vec<[f32; BINS]>,
  frames: usize,
  samples: usize,
  /// Each band's peaks as frame, magnitude and frequency bin in 1/64ths.
  peaks: [Vec<(u32, u16, u16)>; 4],
}

impl Default for Signature {
  fn default() -> Self {
    use std::f64::consts::TAU;
    Self {
      window: (1..=WINDOW)
        .map(|index| (0.5 - 0.5 * (TAU * index as f64 / (WINDOW + 1) as f64).cos()) as f32)
        .collect(),
      twiddles: (0..WINDOW / 2)
        .map(|index| {
          let (sin, cos) = (-TAU * index as f64 / WINDOW as f64).sin_cos();
          (cos as f32, sin as f32)
        })
        .collect(),
      ring: [0; WINDOW],
      position: 0,
      spectra: vec![[0.0; BINS]; HISTORY],
      spread: vec![[0.0; BINS]; HISTORY],
      frames: 0,
      samples: 0,
      peaks: Default::default(),
    }
  }
}

impl Signature {
  /// Adds samples whose count is a multiple of the hop size.
  fn push(&mut self, samples: &[i16]) {
    for hop in samples.as_chunks::<HOP>().0 {
      self.samples += HOP;
      self.ring[self.position..self.position + HOP].copy_from_slice(hop);
      self.position = (self.position + HOP) % WINDOW;
      self.transform();
      self.spread_peaks();
      self.frames += 1;
      if self.frames >= 46 {
        self.find_peaks();
      }
    }
  }

  fn slot(&self, offset: isize) -> usize {
    (self.frames as isize + offset).rem_euclid(HISTORY as isize) as usize
  }

  fn transform(&mut self) {
    let mut buffer: Vec<(f32, f32)> = (0..WINDOW)
      .map(|index| {
        let sample = self.ring[(index + self.position) % WINDOW];
        (f32::from(sample) * self.window[index], 0.0)
      })
      .collect();
    fft(&mut buffer, &self.twiddles);
    let slot = self.slot(0);
    for (power, (re, im)) in self.spectra[slot].iter_mut().zip(buffer) {
      *power = ((re * re + im * im) / (1 << 17) as f32).max(1e-10);
    }
  }

  fn spread_peaks(&mut self) {
    let slot = self.slot(0);
    let mut spread = self.spectra[slot];
    for bin in 0..BINS - 2 {
      spread[bin] = spread[bin].max(spread[bin + 1]).max(spread[bin + 2]);
    }
    for former in [-1, -3, -6] {
      let slot = self.slot(former);
      for (old, new) in self.spread[slot].iter_mut().zip(&spread) {
        *old = old.max(*new);
      }
    }
    self.spread[slot] = spread;
  }

  /// Records the local maxima of the spectrum 46 frames back, now that its neighbors are known.
  fn find_peaks(&mut self) {
    let spectrum = &self.spectra[self.slot(-46)];
    let spread = &self.spread[self.slot(-49)];
    let magnitude = |power: f32| power.ln().max(1.0 / 64.0) * 1477.3 + 6144.0;
    for bin in 10..=1014 {
      let power = spectrum[bin];
      if power < 1.0 / 64.0 || power < spread[bin - 1] {
        continue;
      }
      let nearby = [-10, -7, -4, -3, 1, 4, 7]
        .into_iter()
        .map(|offset| spread[bin.wrapping_add_signed(offset)])
        .fold(0.0, f32::max);
      if power <= nearby {
        continue;
      }
      let around = [
        -53, -45, 165, 172, 179, 186, 193, 200, 214, 221, 228, 235, 242, 249,
      ]
      .into_iter()
      .map(|offset| self.spread[self.slot(offset)][bin - 1])
      .fold(nearby, f32::max);
      if power <= around {
        continue;
      }
      let peak = magnitude(power);
      let (before, after) = (magnitude(spectrum[bin - 1]), magnitude(spectrum[bin + 1]));
      let curvature = peak * 2.0 - before - after;
      if curvature <= 0.0 {
        continue;
      }
      let corrected = bin as i32 * 64 + ((after - before) * 32.0 / curvature) as i32;
      let hz = corrected as f32 * (RATE as f32 / 2.0 / 1024.0 / 64.0);
      let band = match hz as i32 {
        250..=519 => 0,
        520..=1449 => 1,
        1450..=3499 => 2,
        3500..=5500 => 3,
        _ => continue,
      };
      self.peaks[band].push(((self.frames - 46) as u32, peak as u16, corrected as u16));
    }
  }

  fn encode(&self) -> Vec<u8> {
    let mut out = Vec::new();
    let put = |out: &mut Vec<u8>, value: u32| out.extend(value.to_le_bytes());
    // The 48-byte header holds magic numbers, a checksum, the sample rate and sample count.
    for value in [0xcafe2580, 0, 0, 0x94119c00, 0, 0, 0, 3 << 27, 0, 0] {
      put(&mut out, value);
    }
    put(&mut out, (self.samples + RATE * 24 / 100) as u32);
    put(&mut out, (15 << 19) + 0x40000);
    put(&mut out, 0x40000000);
    put(&mut out, 0);
    for (band, peaks) in self.peaks.iter().enumerate() {
      if peaks.is_empty() {
        continue;
      }
      let mut data = Vec::new();
      let mut frame = 0;
      for &(peak_frame, magnitude, bin) in peaks {
        if peak_frame - frame >= 255 {
          data.push(0xff);
          data.extend(peak_frame.to_le_bytes());
          frame = peak_frame;
        }
        data.push((peak_frame - frame) as u8);
        data.extend(magnitude.to_le_bytes());
        data.extend(bin.to_le_bytes());
        frame = peak_frame;
      }
      put(&mut out, 0x60030040 + band as u32);
      put(&mut out, data.len() as u32);
      out.extend(&data);
      out.resize(out.len().next_multiple_of(4), 0);
    }
    let size = (out.len() - 48) as u32;
    out[8..12].copy_from_slice(&size.to_le_bytes());
    out[52..56].copy_from_slice(&size.to_le_bytes());
    let checksum = crc32(&out[8..]);
    out[4..8].copy_from_slice(&checksum.to_le_bytes());
    out
  }
}

/// An in-place radix-2 FFT whose twiddle factors cover half its length.
fn fft(buffer: &mut [(f32, f32)], twiddles: &[(f32, f32)]) {
  let size = buffer.len();
  let bits = size.trailing_zeros();
  for index in 0..size {
    let swapped = index.reverse_bits() >> (usize::BITS - bits);
    if index < swapped {
      buffer.swap(index, swapped);
    }
  }
  let mut half = 1;
  while half < size {
    let stride = size / (half * 2);
    for start in (0..size).step_by(half * 2) {
      for offset in 0..half {
        let (cos, sin) = twiddles[offset * stride];
        let (re, im) = buffer[start + offset + half];
        let product = (re * cos - im * sin, re * sin + im * cos);
        let even = buffer[start + offset];
        buffer[start + offset] = (even.0 + product.0, even.1 + product.1);
        buffer[start + offset + half] = (even.0 - product.0, even.1 - product.1);
      }
    }
    half *= 2;
  }
}

fn crc32(data: &[u8]) -> u32 {
  !data.iter().fold(!0, |crc, &byte| {
    (0..8).fold(crc ^ u32::from(byte), |crc, _| {
      (crc >> 1) ^ (0xedb88320 & (crc & 1).wrapping_neg())
    })
  })
}

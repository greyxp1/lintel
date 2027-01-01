use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use alsa::pcm::{Access, Format, HwParams, PCM};
use alsa::{Direction, ValueOr};
use curl::easy::Easy;
use opus_pure::OpusDecoder;
use serde_json::{Value, json};
use symphonia::core::{
  errors::Error,
  formats::{SeekMode, SeekTo},
  io::{MediaSource, MediaSourceStream},
  probe::Hint,
};

use super::youtube::{items, request, string};
use crate::{Result, audio};

// Same direct WebM client and loudness target as yt-music-player v0.3.0.
const AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

/// A refusal specific to one track, which retrying cannot fix.
#[derive(Debug)]
pub struct Unavailable(String);

impl std::fmt::Display for Unavailable {
  fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
    write!(f, "Cannot play track: {}", self.0)
  }
}

impl std::error::Error for Unavailable {}

struct Source {
  url: String,
  size: u64,
  duration: f64,
  gain: f32,
}

pub struct Stream {
  pub duration: f64,
  gain: f32,
  size: u64,
  file: std::fs::File,
  data: Mutex<Buffer>,
  ready: Condvar,
}

#[derive(Default)]
struct Buffer {
  length: u64,
  error: Option<String>,
}

impl Source {
  fn resolve(id: &str) -> Result<Self> {
    let mut client = json!({
      "clientName": "VISIONOS", "clientVersion": "1.02", "hl": "en", "userAgent": AGENT,
      "deviceMake": "Apple", "deviceModel": "RealityDevice17,1",
      "osName": "visionOS", "osVersion": "26.5.23O471"
    });
    let mut headers = vec![
      "Content-Type: application/json".into(),
      "Origin: https://www.youtube.com".into(),
      "X-YouTube-Client-Name: 101".into(),
      "X-YouTube-Client-Version: 1.02".into(),
      format!("User-Agent: {AGENT}"),
    ];
    let mut reply;
    loop {
      let body = json!({
        "context": {"client": client}, "videoId": id, "contentCheckOk": true, "racyCheckOk": true,
        "playbackContext": {"contentPlaybackContext": {"html5Preference": "HTML5_PREF_WANTS"}}
      });
      reply = request(
        "https://www.youtube.com/youtubei/v1/player?prettyPrint=false",
        &headers,
        Some(&serde_json::to_vec(&body)?),
        10,
      )?;
      let status = &reply["playabilityStatus"];
      if status["status"] == "OK" {
        break;
      }
      if client["visitorData"].is_null()
        && let Some(visitor) = reply["responseContext"]["visitorData"].as_str()
      {
        client["visitorData"] = json!(visitor);
        headers.push(format!("X-Goog-Visitor-Id: {visitor}"));
        continue;
      }
      let reason = string(&status["reason"]);
      // YouTube asks for a sign-in on every track from an address it takes for a bot.
      if status["status"] == "LOGIN_REQUIRED" && !reason.contains("your age") {
        return Err(format!("Cannot play music: {reason}").into());
      }
      return Err(Unavailable(reason.into()).into());
    }
    let format = items(&reply["streamingData"]["adaptiveFormats"])
      .filter(|f| {
        string(&f["mimeType"]).starts_with("audio/webm")
          && string(&f["mimeType"]).contains("opus")
          && string(&f["url"]).starts_with("https://")
          && items(&f["drmFamilies"]).next().is_none()
          && f["type"] != "FORMAT_STREAM_TYPE_OTF"
          && f["targetDurationSec"].is_null()
      })
      .max_by_key(|f| {
        (
          f["audioTrack"]["audioIsDefault"] != false,
          f["isDrc"] != true,
          f["bitrate"].as_u64().max(f["averageBitrate"].as_u64()),
        )
      })
      .ok_or_else(|| Unavailable("No direct Opus audio available".into()))?;
    let config = &reply["playerConfig"]["audioConfig"];
    let db = |v: &Value| v.as_f64().filter(|d| *d != 0.);
    let loudness = db(&format["loudnessDb"])
      .or_else(|| db(&config["loudnessDb"]))
      .or_else(|| {
        Some(
          db(&config["perceptualLoudnessDb"])? - db(&config["loudnessTargetLkfs"]).unwrap_or(-14.),
        )
      })
      .unwrap_or_default();
    Ok(Self {
      url: string(&format["url"]).into(),
      duration: string(&format["approxDurationMs"]).parse::<u64>()? as f64 / 1000.,
      size: string(&format["contentLength"]).parse()?,
      gain: 10f32.powf(-(loudness as f32 + 6.) / 20.).clamp(0.1, 1.42),
    })
  }
}

impl Stream {
  pub fn open(id: &str) -> Result<Arc<Self>> {
    let source = Source::resolve(id)?;
    let stream = Arc::new(Self {
      duration: source.duration,
      size: source.size,
      gain: source.gain,
      file: tempfile::tempfile()?,
      data: Mutex::default(),
      ready: Condvar::new(),
    });
    let download = stream.clone();
    let id = id.to_owned();
    thread::spawn(move || {
      if let Err(e) = download.download(&id, source.url) {
        download.data.lock().unwrap().error = Some(e.to_string());
        download.ready.notify_all();
      }
    });
    Ok(stream)
  }

  fn download(self: &Arc<Self>, id: &str, mut url: String) -> Result<()> {
    let mut tries = 1;
    // Some URLs are refused after the first chunk, which a newly resolved one fixes.
    while let Err(e) = self.fetch(&url) {
      if tries == 6 || Arc::strong_count(self) == 1 {
        return Err(e);
      }
      eprintln!("Music download attempt {tries} for {id}: {e}");
      tries += 1;
      let source = Source::resolve(id)?;
      if source.size != self.size {
        return Err(e);
      }
      url = source.url;
    }
    Ok(())
  }

  /// Downloads what is still missing.
  fn fetch(self: &Arc<Self>, url: &str) -> Result<()> {
    let mut http = Easy::new();
    http.url(url)?;
    http.useragent(AGENT)?;
    http.fail_on_error(true)?;
    http.connect_timeout(Duration::from_secs(8))?;
    http.low_speed_limit(1000)?;
    http.low_speed_time(Duration::from_secs(10))?;
    let mut pos = self.data.lock().unwrap().length;
    while pos < self.size {
      let end = (pos + 4 * 1024 * 1024).min(self.size);
      http.range(&format!("{pos}-{}", end - 1))?;
      let mut transfer = http.transfer();
      transfer.write_function(|bytes| {
        if Arc::strong_count(self) == 1 {
          return Ok(0);
        }
        let mut data = self.data.lock().unwrap();
        if data.length + bytes.len() as u64 > end {
          return Ok(0);
        }
        if let Err(e) = self.file.write_all_at(bytes, data.length) {
          data.error = Some(e.to_string());
          return Ok(0);
        }
        data.length += bytes.len() as u64;
        self.ready.notify_all();
        Ok(bytes.len())
      })?;
      transfer.perform()?;
      if self.data.lock().unwrap().length != end {
        return Err("Incomplete music download".into());
      }
      pos = end;
    }
    Ok(())
  }
}

struct Reader {
  stream: Arc<Stream>,
  offset: u64,
}

impl Read for Reader {
  fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
    if self.offset >= self.stream.size || out.is_empty() {
      return Ok(0);
    }
    let mut data = self.stream.data.lock().unwrap();
    while self.offset >= data.length {
      if let Some(e) = &data.error {
        return Err(io::Error::other(e.clone()));
      }
      data = self.stream.ready.wait(data).unwrap();
    }
    drop(data);
    let n = self.stream.file.read_at(out, self.offset)?;
    self.offset += n as u64;
    Ok(n)
  }
}

impl Seek for Reader {
  fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
    self.offset = match to {
      SeekFrom::Start(n) => Some(n),
      SeekFrom::Current(n) => self.offset.checked_add_signed(n),
      SeekFrom::End(n) => self.stream.size.checked_add_signed(n),
    }
    .ok_or(io::ErrorKind::InvalidInput)?;
    Ok(self.offset)
  }
}

impl MediaSource for Reader {
  fn is_seekable(&self) -> bool {
    true
  }

  fn byte_len(&self) -> Option<u64> {
    Some(self.stream.size)
  }
}

fn output() -> Result<PCM> {
  let device = if audio::music_mix_enabled() {
    format!("pipewire:NODE={},ROLE=Music", audio::MUSIC_SINK)
  } else {
    "default".into()
  };
  let pcm = PCM::new(&device, Direction::Playback, false)?;
  let params = HwParams::any(&pcm)?;
  params.set_channels(2)?;
  params.set_rate(48000, ValueOr::Nearest)?;
  params.set_format(Format::float())?;
  params.set_access(Access::RWInterleaved)?;
  params.set_buffer_time_near(100_000, ValueOr::Nearest)?;
  params.set_period_time_near(20_000, ValueOr::Nearest)?;
  pcm.hw_params(&params)?;
  drop(params);
  Ok(pcm)
}

pub fn play(
  stream: Arc<Stream>,
  position: f64,
  mut volume: impl FnMut(f64) -> Option<f32>,
) -> Result<()> {
  let gain = stream.gain;
  let reader = Reader {
    stream: stream.clone(),
    offset: 0,
  };
  let input = MediaSourceStream::new(Box::new(reader), Default::default());
  let mut format = symphonia::default::get_probe()
    .format(
      Hint::new().with_extension("webm"),
      input,
      &Default::default(),
      &Default::default(),
    )
    .map_err(|e| {
      stream
        .data
        .lock()
        .unwrap()
        .error
        .clone()
        .unwrap_or_else(|| e.to_string())
    })?
    .format;
  let track = format.default_track().ok_or("Missing audio track")?;
  let time = track
    .codec_params
    .time_base
    .ok_or("Missing audio time base")?;
  if position > 0.1 {
    format.seek(
      SeekMode::Accurate,
      SeekTo::Time {
        time: (position - 0.1).into(),
        track_id: None,
      },
    )?;
  }
  let mut decoder = OpusDecoder::new(48000, 2)?;
  let mut samples = [0f32; 11520];
  let mut output_device: Option<PCM> = None;
  loop {
    let packet = match format.next_packet() {
      Ok(packet) => packet,
      Err(Error::IoError(e)) if e.kind() == io::ErrorKind::UnexpectedEof => break,
      Err(e) => return Err(e.into()),
    };
    let ts = time.calc_time(packet.ts());
    let at = ts.seconds as f64 + ts.frac;
    let frames = decoder.decode(&packet.data, 5760, &mut samples)?;
    let skip = ((position - at) * 48000.).round() as usize;
    if skip >= frames {
      continue;
    }
    let buffered = output_device
      .as_ref()
      .and_then(|pcm| pcm.delay().ok())
      .unwrap_or_default()
      .max(0);
    let Some(level) = volume((at + (skip as f64 - buffered as f64) / 48000.).max(0.)) else {
      return Ok(());
    };
    let scale = (level * gain).min(1.);
    let data = &mut samples[2 * skip..2 * frames];
    for sample in data.iter_mut() {
      *sample = (*sample * scale).clamp(-1., 1.)
    }
    if output_device.is_none() {
      output_device = Some(output()?);
    }
    let pcm = output_device.as_ref().unwrap();
    let io = pcm.io_f32()?;
    let mut offset = 0;
    while offset < data.len() {
      match io.writei(&data[offset..]) {
        Ok(0) => return Err("Music output stalled".into()),
        Ok(n) => offset += 2 * n,
        Err(e) => pcm.try_recover(e, true)?,
      }
    }
  }
  if let Some(pcm) = output_device {
    pcm.drain()?;
  }
  Ok(())
}

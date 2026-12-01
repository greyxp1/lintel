//! Read-only mirror of the calendars on a phone running Sunlith.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use gio::glib::{self, DateTime, MainContext};
use gio::prelude::*;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::inbox;
use crate::ui::Model;

const INTERVAL: Duration = Duration::from_secs(5 * 60);
const MAX_BACKOFF: Duration = Duration::from_secs(15 * 60);
const COOLDOWN: Duration = Duration::from_secs(30);
const TIMEOUT_SECONDS: u32 = 10;
/// The phone's Sunlith address, resolved through Tailscale MagicDNS.
const HOST: &str = "pixel-9:39393";
const RESPONSE_LIMIT: u64 = 2 * 1024 * 1024;
const PAGE_LIMIT: usize = 50;
pub const GRID_DAYS: i32 = 42;
/// Days fetched on each side of the browsed grid's middle, well within Sunlith's 366 day limit.
const PADDING: i32 = 60;
const DAY_SECONDS: i64 = 86_400;
const DAY_MINUTES: i32 = 24 * 60;
/// Sunlith's dark theme event fills, which stay readable under `#121212` text.
const COLORS: [u32; 10] = [
  0x8ec5ff, 0x9bd7a0, 0xd7a6e8, 0xffb870, 0xf4a3a3, 0x7fd3c8, 0xaeb8f5, 0xf7a6c8, 0xd2bbae,
  0xcfd97a,
];

/// An event as shown in the calendar, spanning local days `first` through `last`.
pub struct Entry {
  pub color: u32,
  pub title: String,
  pub first: i32,
  pub last: i32,
  times: Option<(String, String)>,
  /// The start minute on `first` and the exclusive end minute on `last`.
  minutes: (i32, i32),
  order: i64,
}

impl Entry {
  pub fn covers(&self, day: i32) -> bool {
    (self.first..=self.last).contains(&day)
  }

  pub fn all_day(&self) -> bool {
    self.times.is_none()
  }

  /// Returns the minutes of `day` the event covers.
  pub fn minutes(&self, day: i32) -> (i32, i32) {
    let start = if day == self.first { self.minutes.0 } else { 0 };
    let end = if day == self.last {
      self.minutes.1
    } else {
      DAY_MINUTES
    };
    (start, end.max(start))
  }

  pub fn time(&self, day: i32) -> String {
    let Some((start, end)) = &self.times else {
      return "All day".to_owned();
    };
    match (day == self.first, day == self.last) {
      (true, true) => format!("{start} - {end}"),
      (true, false) => format!("From {start}"),
      (false, true) => format!("Until {end}"),
      (false, false) => "All day".to_owned(),
    }
  }
}

#[derive(Default)]
pub struct Update {
  /// The fetched days, from inclusive to exclusive.
  pub range: (i32, i32),
  pub entries: Vec<Entry>,
}

#[derive(Default, Deserialize, Serialize)]
struct Snapshot {
  from: i32,
  to: i32,
  events: Vec<Event>,
}

#[derive(Deserialize, Serialize)]
struct Event {
  title: String,
  span: Span,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
enum Span {
  /// All-day events from a day to an exclusive end day.
  Days(i32, i32),
  /// Timed events between Unix timestamps.
  Time(i64, i64),
}

pub struct Watcher(mpsc::Sender<i32>);

impl Watcher {
  /// Asks for the grid starting at `start` to be fetched, skipping fresh covered ranges.
  pub fn fetch(&self, start: i32) {
    let _ = self.0.send(start);
  }
}

pub fn watch(model: Rc<RefCell<Model>>, refresh: Rc<dyn Fn()>) -> Watcher {
  let (request, requests) = mpsc::channel();
  let (send, receive) = async_channel::bounded::<Update>(4);
  inbox::spawn("calendar", move || poll(&requests, &send));
  MainContext::default().spawn_local(async move {
    while let Ok(update) = receive.recv().await {
      model.borrow_mut().calendar = update;
      refresh();
    }
  });
  Watcher(request)
}

/// Numbers days since the Unix epoch.
pub fn day_number(year: i32, month: i32, day: i32) -> Option<i32> {
  let date = DateTime::from_utc(year, month, day, 0, 0, 0.0).ok()?;
  i32::try_from(date.to_unix().div_euclid(DAY_SECONDS)).ok()
}

pub fn local_day(time: &DateTime) -> Option<i32> {
  let (year, month, day) = time.ymd();
  day_number(year, month, day)
}

pub fn date(day: i32) -> Option<DateTime> {
  DateTime::from_unix_utc(i64::from(day) * DAY_SECONDS).ok()
}

pub fn today() -> i32 {
  DateTime::now_local()
    .ok()
    .and_then(|now| local_day(&now))
    .unwrap_or_default()
}

/// Returns the Sunday that starts the week of `day`, since day 0 was a Thursday.
pub fn week_start(day: i32) -> i32 {
  day - (day + 4).rem_euclid(7)
}

fn cache_path() -> PathBuf {
  glib::user_state_dir().join("lintel/calendar.json")
}

fn poll(requests: &mpsc::Receiver<i32>, send: &async_channel::Sender<Update>) {
  let mut focus = today() - GRID_DAYS / 2;
  let mut snapshot = None::<Snapshot>;
  let mut next = Instant::now();
  let mut fetched = None::<Instant>;
  let mut backoff = INTERVAL;
  let mut last_error = String::new();
  loop {
    let request = match requests.recv_timeout(next.saturating_duration_since(Instant::now())) {
      Ok(mut start) => {
        while let Ok(later) = requests.try_recv() {
          start = later;
        }
        focus = start;
        Some(start)
      }
      Err(RecvTimeoutError::Timeout) => None,
      Err(RecvTimeoutError::Disconnected) => return,
    };
    let current = match snapshot {
      Some(ref current) => current,
      None => {
        let cached = std::fs::read(cache_path())
          .ok()
          .and_then(|bytes| serde_json::from_slice(&bytes).ok())
          .unwrap_or_default();
        if send.send_blocking(update(&cached)).is_err() {
          return;
        }
        snapshot.insert(cached)
      }
    };
    if let Some(start) = request
      && current.from <= start
      && start + GRID_DAYS <= current.to
      && fetched.is_some_and(|time| time.elapsed() < COOLDOWN)
    {
      continue;
    }
    let middle = focus + GRID_DAYS / 2;
    let delay = match fetch(middle - PADDING, middle + PADDING) {
      Ok(fresh) => {
        inbox::save(&cache_path(), &fresh);
        if send.send_blocking(update(&fresh)).is_err() {
          return;
        }
        snapshot = Some(fresh);
        last_error.clear();
        backoff = INTERVAL;
        INTERVAL
      }
      Err(error) => {
        // The phone is often away, so failures keep the cached events and are logged once.
        if error != last_error {
          eprintln!("Sunlith calendar: {error}");
          last_error = error;
        }
        let delay = backoff;
        backoff = (backoff * 2).min(MAX_BACKOFF);
        delay
      }
    };
    fetched = Some(Instant::now());
    next = Instant::now() + delay;
  }
}

fn update(snapshot: &Snapshot) -> Update {
  let mut entries: Vec<_> = snapshot.events.iter().filter_map(entry).collect();
  entries.sort_by(|a, b| {
    (a.times.is_some(), a.order, &a.title).cmp(&(b.times.is_some(), b.order, &b.title))
  });
  Update {
    range: (snapshot.from, snapshot.to),
    entries,
  }
}

fn entry(event: &Event) -> Option<Entry> {
  // Java's string hash gives each title the color Sunlith shows for it.
  let key = format!("event:{}", event.title.trim().to_lowercase());
  let hash = (key.encode_utf16()).fold(0_i32, |hash, unit| {
    hash.wrapping_mul(31).wrapping_add(i32::from(unit))
  });
  let (first, last, times, minutes, order) = match event.span {
    Span::Days(start, end) => (
      start,
      (end - 1).max(start),
      None,
      (0, DAY_MINUTES),
      i64::from(start),
    ),
    Span::Time(start, end) => {
      let local = |time: i64| DateTime::from_unix_local(time).ok();
      let clock = |time: &DateTime| time.format("%-I:%M %p").ok().map(String::from);
      let minute = |time: &DateTime| time.hour() * 60 + time.minute();
      let (begin, finish) = (local(start)?, local(end.max(start))?);
      // The end is exclusive, so an event ending at midnight stays on the previous day.
      let last = local_day(&local((end - 1).max(start))?)?;
      let end_minute = if local_day(&finish)? > last {
        DAY_MINUTES
      } else {
        minute(&finish)
      };
      (
        local_day(&begin)?,
        last,
        Some((clock(&begin)?, clock(&finish)?)),
        (minute(&begin), end_minute),
        start,
      )
    }
  };
  Some(Entry {
    color: COLORS[hash.rem_euclid(COLORS.len() as i32) as usize],
    title: if event.title.trim().is_empty() {
      "Untitled".to_owned()
    } else {
      event.title.clone()
    },
    first,
    last,
    times,
    minutes,
    order,
  })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page<T> {
  #[serde(alias = "calendars", alias = "events")]
  items: Vec<T>,
  next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct Calendar {
  id: String,
  selected: bool,
}

#[derive(Deserialize)]
struct RemoteEvent {
  title: String,
  start: Time,
  end: Time,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Time {
  date: Option<String>,
  date_time: Option<String>,
}

fn fetch(from: i32, to: i32) -> Result<Snapshot, String> {
  let bound = |day| {
    let (year, month, day) = date(day)?.ymd();
    let midnight = DateTime::from_local(year, month, day, 0, 0, 0.0).ok()?;
    midnight
      .to_utc()
      .ok()?
      .format("%Y-%m-%dT%H:%M:%SZ")
      .ok()
      .map(String::from)
  };
  let (time_min, time_max) = bound(from).zip(bound(to)).ok_or("invalid date range")?;
  let mut events = Vec::new();
  for calendar in list::<Calendar>("list_calendars", json!({ "limit": 100 }))? {
    if !calendar.selected {
      continue;
    }
    let arguments = json!({
      "calendarId": calendar.id,
      "timeMin": time_min,
      "timeMax": time_max,
      "limit": 100,
    });
    for event in list::<RemoteEvent>("list_events", arguments)? {
      if let Some(span) = span(&event.start, &event.end) {
        events.push(Event {
          title: event.title,
          span,
        });
      }
    }
  }
  Ok(Snapshot { from, to, events })
}

fn span(start: &Time, end: &Time) -> Option<Span> {
  let day = |text: &str| {
    let mut parts = text.splitn(3, '-').map(|part| part.parse().ok());
    day_number(parts.next()??, parts.next()??, parts.next()??)
  };
  let time = |text: &str| {
    DateTime::from_iso8601(text, None)
      .ok()
      .map(|time| time.to_unix())
  };
  if let (Some(start), Some(end)) = (&start.date, &end.date) {
    Some(Span::Days(day(start)?, day(end)?))
  } else {
    Some(Span::Time(
      time(start.date_time.as_deref()?)?,
      time(end.date_time.as_deref()?)?,
    ))
  }
}

fn list<T: DeserializeOwned>(tool: &str, mut arguments: Value) -> Result<Vec<T>, String> {
  let mut items = Vec::new();
  for _ in 0..PAGE_LIMIT {
    let page: Page<T> = call(tool, &arguments)?;
    items.extend(page.items);
    let Some(token) = page.next_page_token else {
      return Ok(items);
    };
    arguments["pageToken"] = token.into();
  }
  Err(format!("{tool} returned too many pages"))
}

/// Sends one tool call to Sunlith over plain HTTP, which Tailscale already encrypts.
fn call<T: DeserializeOwned>(tool: &str, arguments: &Value) -> Result<T, String> {
  #[derive(Deserialize)]
  struct Reply<T> {
    result: T,
  }
  let body = json!({ "tool": tool, "arguments": arguments }).to_string();
  let client = gio::SocketClient::new();
  client.set_timeout(TIMEOUT_SECONDS);
  let connection = client
    .connect_to_host(HOST, 0, None::<&gio::Cancellable>)
    .map_err(|error| error.to_string())?;
  // Sunlith closes after one response, and Content-Length below detects truncation.
  let request = format!(
    "POST /v1/tools HTTP/1.1\r\nHost: {HOST}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
    body.len(),
  );
  connection
    .output_stream()
    .into_write()
    .write_all(request.as_bytes())
    .map_err(|error| error.to_string())?;
  let mut response = Vec::new();
  connection
    .input_stream()
    .into_read()
    .take(RESPONSE_LIMIT + 1)
    .read_to_end(&mut response)
    .map_err(|error| error.to_string())?;
  if response.len() as u64 > RESPONSE_LIMIT {
    return Err("the response is too large".to_owned());
  }
  let split = response
    .windows(4)
    .position(|window| window == b"\r\n\r\n")
    .ok_or("invalid response")?;
  let head = std::str::from_utf8(&response[..split]).map_err(|_| "invalid response")?;
  let body = &response[split + 4..];
  let status = head.split_whitespace().nth(1).unwrap_or_default();
  if status != "200" {
    return Err(format!("{tool} failed with HTTP {status}"));
  }
  let length = head.lines().find_map(|line| {
    let (name, value) = line.split_once(':')?;
    name
      .eq_ignore_ascii_case("content-length")
      .then(|| value.trim().parse::<usize>().ok())
  });
  if length.is_some_and(|length| length != Some(body.len())) {
    return Err("the response was truncated".to_owned());
  }
  serde_json::from_slice::<Reply<T>>(body)
    .map(|reply| reply.result)
    .map_err(|error| format!("invalid {tool} response: {error}"))
}

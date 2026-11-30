use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::rc::Rc;
use std::thread;
use std::time::Duration;

use gio::glib::{self, MainContext};
use serde::{Deserialize, Serialize};

use crate::inbox;
use crate::media::Art;
use crate::services::Services;
use crate::ui::{Notice, NoticeSection, image};

const SEEN_LIMIT: usize = 250;
const MIN_INTERVAL: u64 = 60;
const MAX_BACKOFF: u64 = 15 * 60;
const PREFIX: &str = "github:";

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct State {
  last_modified: Option<String>,
  etag: Option<String>,
  cutoff: Option<String>,
  seen: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Thread {
  id: String,
  unread: bool,
  reason: String,
  updated_at: String,
  subject: Subject,
  repository: Repository,
}

#[derive(Clone, Deserialize)]
struct Subject {
  title: String,
  url: Option<String>,
  latest_comment_url: Option<String>,
}

#[derive(Deserialize)]
struct Repository {
  full_name: String,
  html_url: String,
  owner: Owner,
}

#[derive(Deserialize)]
struct Owner {
  avatar_url: String,
}

struct Update {
  id: String,
  title: String,
  body: String,
  links: Links,
  avatar: Option<Art>,
  unread: bool,
  popup: bool,
}

enum Event {
  Update(Update),
  /// Keys of every mirrored thread still unread on GitHub.
  Inbox(HashSet<String>),
}

#[derive(Clone)]
struct Links {
  subject: Subject,
  repository: String,
}

pub fn watch(services: Rc<Services>) {
  let (send, receive) = async_channel::bounded::<Event>(64);
  inbox::spawn("github", move || poll(&send));
  MainContext::default().spawn_local(async move {
    while let Ok(event) = receive.recv().await {
      let update = match event {
        Event::Update(update) => update,
        Event::Inbox(keys) => {
          services.reconcile_local(PREFIX, &keys);
          continue;
        }
      };
      let notice = Notice {
        summary: update.title,
        body: update.body,
        source: Some("github.com".to_owned()),
        actions: vec![("default".to_owned(), "Open".to_owned())],
        image: update.avatar.and_then(image),
        seen: !update.unread,
        section: NoticeSection::Github,
        // The thread stays until it is read or marked done on GitHub.
        resident: true,
        mirrored: true,
        ..Notice::default()
      };
      let links = update.links;
      services.notify_local(
        format!("{PREFIX}{}", update.id),
        notice,
        update.popup,
        move |_| {
          let links = links.clone();
          inbox::spawn("github-open", move || inbox::open_url(&web_url(&links)));
        },
      );
    }
  });
}

fn state_path() -> PathBuf {
  glib::user_state_dir().join("lintel/github-notifications.json")
}

fn poll(send: &async_channel::Sender<Event>) {
  let mut state = std::fs::read(state_path())
    .ok()
    .and_then(|bytes| serde_json::from_slice::<State>(&bytes).ok());
  let mut avatars = HashMap::<String, Option<Art>>::new();
  // The update time and read state of each thread shown in Lintel, so only changed threads are
  // sent again.
  let mut shown = HashMap::<String, (String, bool)>::new();
  let mut hydrated = false;
  let mut backoff = MIN_INTERVAL;
  let mut last_error = String::new();
  loop {
    // The first request is unconditional so a restart hydrates the inbox.
    let cached = state.as_ref().filter(|_| hydrated);
    let delay = match fetch(
      cached.and_then(|state| state.last_modified.as_deref()),
      cached.and_then(|state| state.etag.as_deref()),
    ) {
      Ok(response) => {
        last_error.clear();
        backoff = MIN_INTERVAL;
        if let Some(threads) = response.threads {
          hydrated = true;
          let seeded = state.is_some();
          let current = state.get_or_insert_default();
          if !seeded {
            current.cutoff = glib::DateTime::now_utc()
              .ok()
              .and_then(|now| now.format("%Y-%m-%dT%H:%M:%SZ").ok())
              .map(|text| text.to_string());
          }
          // Only unread threads that changed since they were last seen pop up, and the very
          // first poll keeps the existing backlog quiet.
          for thread in threads.iter().rev() {
            let unchanged = shown.get(&thread.id).is_some_and(|(updated_at, unread)| {
              *updated_at == thread.updated_at && *unread == thread.unread
            });
            if unchanged {
              continue;
            }
            let after_cutoff = current
              .cutoff
              .as_deref()
              .is_none_or(|cutoff| thread.updated_at.as_str() > cutoff);
            let changed = current
              .seen
              .get(&thread.id)
              .is_none_or(|seen| *seen < thread.updated_at);
            let popup = seeded && thread.unread && after_cutoff && changed;
            if send
              .send_blocking(Event::Update(update(thread, popup, &mut avatars)))
              .is_err()
            {
              return;
            }
          }
          shown = threads
            .iter()
            .map(|thread| (thread.id.clone(), (thread.updated_at.clone(), thread.unread)))
            .collect();
          let inbox = shown.keys().map(|id| format!("{PREFIX}{id}")).collect();
          if send.send_blocking(Event::Inbox(inbox)).is_err() {
            return;
          }
          for thread in &threads {
            current
              .seen
              .insert(thread.id.clone(), thread.updated_at.clone());
          }
          trim(&mut current.seen);
          current.last_modified = response.last_modified;
          current.etag = response.etag;
          inbox::save(&state_path(), current);
        }
        response.interval.max(MIN_INTERVAL)
      }
      Err(error) => {
        if error != last_error {
          eprintln!("GitHub notifications: {error}");
          last_error = error;
        }
        let delay = backoff;
        backoff = (backoff * 2).min(MAX_BACKOFF);
        delay
      }
    };
    thread::sleep(Duration::from_secs(delay));
  }
}

fn trim(seen: &mut BTreeMap<String, String>) {
  if seen.len() <= SEEN_LIMIT {
    return;
  }
  let mut entries: Vec<_> = std::mem::take(seen).into_iter().collect();
  entries.sort_unstable_by(|a, b| b.1.cmp(&a.1));
  entries.truncate(SEEN_LIMIT);
  seen.extend(entries);
}

fn update(thread: &Thread, popup: bool, avatars: &mut HashMap<String, Option<Art>>) -> Update {
  let url = &thread.repository.owner.avatar_url;
  if avatars.len() >= 64 && !avatars.contains_key(url) {
    avatars.clear();
  }
  let avatar = avatars
    .entry(url.clone())
    .or_insert_with(|| {
      let separator = if url.contains('?') { '&' } else { '?' };
      crate::media::artwork(&format!("{url}{separator}s=96"), 48)
    })
    .clone();
  let reason = match thread.reason.as_str() {
    "assign" => "assigned".to_owned(),
    "ci_activity" => "CI activity".to_owned(),
    "manual" => "subscribed".to_owned(),
    "author" => "your thread".to_owned(),
    reason => reason.replace('_', " "),
  };
  Update {
    id: thread.id.clone(),
    title: thread.subject.title.chars().take(256).collect(),
    body: format!("{}: {reason}", thread.repository.full_name),
    links: Links {
      subject: thread.subject.clone(),
      repository: thread.repository.html_url.clone(),
    },
    avatar,
    unread: thread.unread,
    popup,
  }
}

struct Response {
  threads: Option<Vec<Thread>>,
  last_modified: Option<String>,
  etag: Option<String>,
  interval: u64,
}

/// Fetches the newest unread threads, which are `None` when unmodified. Only one page is mirrored
/// so a large inbox cannot flood the history.
fn fetch(since: Option<&str>, etag: Option<&str>) -> Result<Response, String> {
  let mut args = vec!["api", "--include"];
  let since_header;
  if let Some(since) = since {
    since_header = format!("If-Modified-Since: {since}");
    args.extend(["-H", &since_header]);
  }
  let etag_header;
  if let Some(etag) = etag {
    etag_header = format!("If-None-Match: {etag}");
    args.extend(["-H", &etag_header]);
  }
  // Read threads are skipped because the API cannot tell them apart from done ones.
  args.push("/notifications?per_page=50");
  let output = gh(&args)?;
  let text = String::from_utf8_lossy(&output.stdout);
  let mut lines = text.split_inclusive('\n');
  let first = lines.next().unwrap_or_default();
  let status = first
    .split_whitespace()
    .nth(1)
    .and_then(|code| code.parse::<u16>().ok());
  let error = || {
    let stderr = String::from_utf8_lossy(&output.stderr);
    stderr
      .lines()
      .next()
      .unwrap_or("gh api failed")
      .trim()
      .to_owned()
  };
  let mut headers = HashMap::new();
  let mut offset = first.len();
  for line in lines {
    offset += line.len();
    let line = line.trim_end();
    if line.is_empty() {
      break;
    }
    if let Some((name, value)) = line.split_once(':') {
      headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
    }
  }
  let threads = match status {
    Some(304) => None,
    Some(200) => Some(
      serde_json::from_str(&text[offset..])
        .map_err(|error| format!("invalid response: {error}"))?,
    ),
    _ => return Err(error()),
  };
  let interval = headers
    .get("x-poll-interval")
    .and_then(|value| value.parse().ok())
    .unwrap_or(MIN_INTERVAL);
  Ok(Response {
    threads,
    last_modified: headers.remove("last-modified"),
    etag: headers.remove("etag"),
    interval,
  })
}

fn gh(args: &[&str]) -> Result<Output, String> {
  let mut command = Command::new("gh");
  command
    .args(args)
    .env("GH_PROMPT_DISABLED", "1")
    .env("GH_NO_UPDATE_NOTIFIER", "1");
  inbox::run(command, None)
}

fn web_url(links: &Links) -> String {
  let mut api = [&links.subject.latest_comment_url, &links.subject.url]
    .into_iter()
    .flatten()
    .filter(|url| url.starts_with("https://api.github.com/"));
  for url in api.clone() {
    if let Ok(output) = gh(&["api", url, "--jq", ".html_url"])
      && output.status.success()
      && let Some(html) = String::from_utf8_lossy(&output.stdout).lines().next()
      && html.starts_with("https://")
    {
      return html.to_owned();
    }
  }
  // Fall back to the web path that mirrors the API path when the lookup fails.
  api
    .next_back()
    .and_then(|url| url.strip_prefix("https://api.github.com/repos/"))
    .map(|path| {
      let path = path
        .replacen("/pulls/", "/pull/", 1)
        .replacen("/commits/", "/commit/", 1);
      format!("https://github.com/{path}")
    })
    .unwrap_or_else(|| links.repository.clone())
}

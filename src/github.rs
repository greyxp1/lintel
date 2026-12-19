use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::Output;
use std::rc::Rc;
use std::time::{Duration, SystemTime};
use std::{fs, thread};

use gio::glib;
use serde::{Deserialize, Serialize};

use crate::inbox::{self, Event};
use crate::media::Art;
use crate::services::Services;
use crate::state;
use crate::ui::NoticeSection;

const SEEN_LIMIT: usize = 250;
const MIN_INTERVAL: u64 = 60;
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
  r#type: String,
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

#[derive(Clone)]
struct Links {
  subject: Subject,
  repository: String,
}

pub fn watch(services: Rc<Services>) {
  inbox::watch(services, PREFIX, "github.com", NoticeSection::Github, poll);
}

fn poll(send: &async_channel::Sender<Event>) {
  let mut state = state::load::<State>("github-notifications.json");
  let mut avatars = HashMap::<String, Option<Art>>::new();
  // The update time and read state of each thread shown in Lintel, so only changed threads are
  // sent again.
  let mut shown = HashMap::<String, (String, bool)>::new();
  let mut hydrated = false;
  let mut token = None;
  let mut poll_delay = inbox::poll_delay("GitHub notifications", Duration::from_secs(MIN_INTERVAL));
  loop {
    // The first request is unconditional so a restart hydrates the inbox.
    let cached = state.as_ref().filter(|_| hydrated);
    let delay = match fetch(
      &mut token,
      cached.and_then(|state| state.last_modified.as_deref()),
      cached.and_then(|state| state.etag.as_deref()),
    ) {
      Ok(response) => {
        if let Some(threads) = response.threads {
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
          let mut runs = HashMap::new();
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
              .send_blocking(update(thread, popup, &mut avatars, &mut runs))
              .is_err()
            {
              return;
            }
          }
          shown = threads
            .iter()
            .map(|thread| {
              (
                thread.id.clone(),
                (thread.updated_at.clone(), thread.unread),
              )
            })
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
          hydrated = state::save_private("github-notifications.json", current);
        }
        Ok(Duration::from_secs(response.interval.max(MIN_INTERVAL)))
      }
      Err(error) => Err(error),
    };
    thread::sleep(poll_delay(delay));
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

#[derive(Clone, Copy)]
pub enum Icon {
  Pull,
  Draft,
  Merged,
  Closed,
  Issue,
  Completed,
  Unplanned,
  Failed,
  Passed,
  Unknown,
}

#[derive(Clone, Copy)]
pub struct Info {
  pub icon: Icon,
  pub updated: i64,
}

fn timestamp(time: &str) -> i64 {
  glib::DateTime::from_iso8601(time, None).map_or(0, |date| date.to_unix())
}

fn api(path: &str) -> serde_json::Value {
  gh(&["api", path])
    .ok()
    .filter(|output| output.status.success())
    .and_then(|output| serde_json::from_slice(&output.stdout).ok())
    .unwrap_or_default()
}

fn issue_icon(issue: &serde_json::Value) -> Icon {
  let pull = &issue["pull_request"];
  match (pull.is_object(), issue["state"].as_str()) {
    (true, _) if pull["merged_at"].is_string() => Icon::Merged,
    (true, Some("closed")) => Icon::Closed,
    (true, Some("open")) if issue["draft"] == true => Icon::Draft,
    (true, Some("open")) => Icon::Pull,
    (false, Some("closed")) if issue["state_reason"] == "not_planned" => Icon::Unplanned,
    (false, Some("closed")) => Icon::Completed,
    (false, Some("open")) => Icon::Issue,
    _ => Icon::Unknown,
  }
}

fn update(
  thread: &Thread,
  popup: bool,
  avatars: &mut HashMap<String, Option<Art>>,
  runs: &mut HashMap<String, serde_json::Value>,
) -> Event {
  let repo = &thread.repository;
  let subject = &thread.subject;
  let mut repository = repo.html_url.clone();
  let mut context = repo.full_name.clone();
  let updated = timestamp(&thread.updated_at);
  let mut icon = Icon::Unknown;
  let mut avatar_url = None;
  let issue;
  if matches!(subject.r#type.as_str(), "Issue" | "PullRequest")
    && let Some(number) = subject
      .url
      .as_deref()
      .and_then(|url| url.rsplit('/').next()?.parse::<u64>().ok())
  {
    context.push_str(&format!(" #{number}"));
    // The issues endpoint includes merge and draft status for pull requests too.
    issue = api(&format!("repos/{}/issues/{number}", repo.full_name));
    icon = issue_icon(&issue);
    avatar_url = issue["user"]["avatar_url"].as_str();
  } else if subject.r#type == "CheckSuite"
    && let Some((name, result)) = subject.title.split_once(" workflow run ")
  {
    let conclusion = match result.split_whitespace().next() {
      Some("failed") => {
        icon = Icon::Failed;
        "failure"
      }
      Some("succeeded") => {
        icon = Icon::Passed;
        "success"
      }
      _ => "",
    };
    repository.push_str("/actions");
    // CheckSuite notifications have no run ID. Only link an unambiguous nearby run.
    let recent = runs
      .entry(repo.full_name.clone())
      .or_insert_with(|| api(&format!("repos/{}/actions/runs", repo.full_name)));
    let mut matches = recent["workflow_runs"]
      .as_array()
      .into_iter()
      .flatten()
      .filter(|run| {
        run["name"] == name
          && run["conclusion"] == conclusion
          && run["head_branch"]
            .as_str()
            .is_some_and(|branch| result.ends_with(&format!(" for {branch} branch")))
          && run["updated_at"]
            .as_str()
            .is_some_and(|time| timestamp(time).abs_diff(updated) <= 120)
      });
    if let Some(run) = matches.next()
      && matches.next().is_none()
      && let Some(link) = run["html_url"].as_str()
      && let Some(number) = run["run_number"].as_u64()
    {
      context.push_str(&format!(" – {name} #{number}"));
      repository = link.to_owned();
      avatar_url = run["actor"]["avatar_url"].as_str();
    }
  }
  let url = avatar_url.unwrap_or(&repo.owner.avatar_url);
  if avatars.len() >= 64 && !avatars.contains_key(url) {
    avatars.clear();
  }
  let avatar = avatars
    .entry(url.to_owned())
    .or_insert_with(|| {
      let separator = if url.contains('?') { '&' } else { '?' };
      crate::media::artwork(&format!("{url}{separator}s=96"), 48)
    })
    .clone();
  let reason = thread.reason.replace('_', " ");
  let links = Links {
    subject: subject.clone(),
    repository,
  };
  Event::Item {
    key: format!("{PREFIX}{}", thread.id),
    title: thread.subject.title.chars().take(256).collect(),
    body: format!("{context}  {reason}"),
    github: Some(Info { icon, updated }),
    open: Box::new(move || {
      let links = links.clone();
      inbox::spawn("github-open", move || inbox::open_url(&web_url(&links)));
    }),
    image: avatar,
    seen: !thread.unread,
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
fn fetch(
  token: &mut Option<(Option<SystemTime>, String)>,
  since: Option<&str>,
  etag: Option<&str>,
) -> Result<Response, String> {
  // `gh auth` rewrites hosts.yml when it logs in, out or switches accounts.
  let config = std::env::var_os("GH_CONFIG_DIR")
    .map_or_else(|| glib::user_config_dir().join("gh"), PathBuf::from);
  let changed = fs::metadata(config.join("hosts.yml"))
    .and_then(|file| file.modified())
    .ok();
  if token.as_ref().is_none_or(|(at, _)| *at != changed) {
    let output = crate::process::stdout("gh", gh(&["auth", "token"])?)?;
    *token = Some((changed, String::from_utf8_lossy(&output).trim().to_owned()));
  }
  // curl avoids gh's startup cost each poll, and reads the token from stdin to keep it off the
  // command line.
  let mut args = vec![
    "--silent",
    "--show-error",
    "--include",
    "--suppress-connect-headers",
    "-H",
    "@-",
  ];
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
  args.push("https://api.github.com/notifications?per_page=50");
  let input = format!(
    "Authorization: Bearer {}\n",
    token.as_ref().map_or("", |(_, token)| token)
  );
  let output = inbox::run("curl", &args, &[], Some(input.as_bytes()))?;
  let text = String::from_utf8_lossy(&output.stdout);
  let mut lines = text.split_inclusive('\n');
  let first = lines.next().unwrap_or_default();
  let status = first
    .split_whitespace()
    .nth(1)
    .and_then(|code| code.parse::<u16>().ok());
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
  let error = || {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if let Some(line) = stderr.lines().next() {
      return line.trim().to_owned();
    }
    let body: Option<serde_json::Value> = serde_json::from_str(&text[offset..]).ok();
    match body.as_ref().and_then(|body| body["message"].as_str()) {
      Some(message) => format!("{}: {message}", first.trim()),
      None => first.trim().to_owned(),
    }
  };
  let threads = match status {
    Some(304) => None,
    Some(401) => {
      // Another `gh auth login` may have replaced the token.
      *token = None;
      return Err(error());
    }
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
  inbox::run(
    "gh",
    args,
    &[("GH_PROMPT_DISABLED", "1"), ("GH_NO_UPDATE_NOTIFIER", "1")],
    None,
  )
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

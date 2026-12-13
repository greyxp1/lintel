use super::{Client, Result, Song, Value, art, find, items, json, signed_in, song, string, title};

#[derive(Clone, PartialEq)]
pub enum Source {
  Browse(String),
  Search(String),
}

#[derive(Clone)]
pub struct Link {
  pub id: String,
  pub name: String,
  pub subtitle: String,
  pub art: String,
}

#[derive(Default)]
pub struct Section {
  pub name: String,
  pub links: Vec<Link>,
  pub songs: Vec<Song>,
}

#[derive(Default)]
pub struct Page {
  pub header: Option<Link>,
  pub sections: Vec<Section>,
  pub next: Option<String>,
}

impl Section {
  fn add(&mut self, item: &Value) {
    if let Some(rows) = item["itemSectionRenderer"]["contents"].as_array() {
      for row in rows {
        self.add(row);
      }
      return;
    }
    let (row, name, subtitle) = if let Some(r) = item.get("musicResponsiveListItemRenderer") {
      let col =
        |i: usize| &r["flexColumns"][i]["musicResponsiveListItemFlexColumnRenderer"]["text"];
      (r, col(0), col(1))
    } else if let Some(r) = item
      .get("musicTwoRowItemRenderer")
      .or_else(|| item.get("musicCardShelfRenderer"))
    {
      (r, &r["title"], &r["subtitle"])
    } else {
      return;
    };
    let endpoint = row
      .get("navigationEndpoint")
      .or_else(|| row.get("onTap"))
      .unwrap_or(&name["runs"][0]["navigationEndpoint"]);
    let name = title(name);
    if name.is_empty() {
      return;
    }
    let cover = || art(row.get("thumbnailRenderer").unwrap_or(&row["thumbnail"]));
    if let Some(id) = endpoint["browseEndpoint"]["browseId"].as_str() {
      self.links.push(Link {
        id: id.into(),
        name,
        subtitle: title(subtitle).replace(['•', '·'], "–"),
        art: cover(),
      });
    } else if let Some(track) = song(item) {
      self.songs.push(track);
    } else if let Some(id) = endpoint["watchEndpoint"]["videoId"].as_str() {
      self.songs.push(Song {
        id: id.into(),
        title: name,
        artist: items(&subtitle["runs"])
          .find(|r| {
            string(&r["navigationEndpoint"]["browseEndpoint"]["browseId"]).starts_with("UC")
          })
          .or_else(|| {
            items(&subtitle["runs"])
              .step_by(2)
              .find(|r| !matches!(string(&r["text"]), "Song" | "Video"))
          })
          .map(|r| string(&r["text"]).to_owned())
          .unwrap_or_default(),
        art: cover(),
        ..Default::default()
      });
    }
  }
}

impl Page {
  fn rows(&mut self, data: &Value) {
    let mut group = Section::default();
    self.next = find(&data["continuations"], "continuation")
      .and_then(Value::as_str)
      .map(str::to_owned);
    for item in items(
      data
        .get("items")
        .or_else(|| data.get("continuationItems"))
        .unwrap_or(&data["contents"]),
    ) {
      if let Some(token) = find(&item["continuationItemRenderer"], "token").and_then(Value::as_str)
      {
        self.next = Some(token.into());
      } else if let Some(section) = [
        "musicCarouselShelfRenderer",
        "musicShelfRenderer",
        "musicPlaylistShelfRenderer",
        "gridRenderer",
      ]
      .into_iter()
      .find_map(|k| item.get(k))
      {
        let name = title(
          section
            .get("title")
            .unwrap_or(&section["header"]["musicCarouselShelfBasicHeaderRenderer"]["title"]),
        );
        let mut shelf = Page::default();
        shelf.rows(section);
        if self.next.is_none()
          && (item.get("musicPlaylistShelfRenderer").is_some()
            || items(&data["contents"]).count() == 1)
        {
          self.next = shelf.next;
        }
        for mut s in shelf.sections {
          s.name.clone_from(&name);
          self.sections.push(s);
        }
      } else {
        group.add(item);
        if item.get("musicCardShelfRenderer").is_some() {
          let card = &item["musicCardShelfRenderer"];
          let artist = title(&card["title"]);
          for row in items(&card["contents"]) {
            let old = group.songs.len();
            group.add(row);
            if card["onTap"]["browseEndpoint"]["browseId"]
              .as_str()
              .is_some_and(|s| s.starts_with("UC"))
            {
              for s in &mut group.songs[old..] {
                if s.artist.is_empty() {
                  s.artist.clone_from(&artist);
                }
              }
            }
          }
        }
      }
    }
    if !group.links.is_empty() || !group.songs.is_empty() {
      self.sections.push(group);
    }
  }
}

fn client() -> Result<Client> {
  if signed_in() {
    Client::open(false)
  } else {
    Ok(Client {
      auth: Value::Null,
      _lock: None,
    })
  }
}

pub fn load(source: &Source, next: Option<&str>) -> Result<Page> {
  let client = client()?;
  let (api, mut body) = match source {
    Source::Search(query) => ("search", json!({"query":query})),
    Source::Browse(id) => ("browse", json!({"browseId":id})),
  };
  let endpoint = if let Some(token) = next {
    body["continuation"] = json!(token);
    format!("{api}?ctoken={token}&continuation={token}&type=next")
  } else {
    api.into()
  };
  let reply = client.api(&endpoint, body, false)?;
  let mut page = Page::default();
  let data = &reply["contents"];
  let root = data
    .get("twoColumnBrowseResultsRenderer")
    .and_then(|c| c.get("secondaryContents"))
    .unwrap_or(data);
  if let Some(section) = find(root, "musicPlaylistShelfRenderer")
    .filter(|_| matches!(source,Source::Browse(id) if id.starts_with("VL")))
    .or_else(|| find(root, "sectionListRenderer"))
    .or_else(|| reply["continuationContents"].as_object()?.values().next())
    .or_else(|| find(&reply, "appendContinuationItemsAction"))
  {
    page.rows(section);
  } else if let Some(grid) = find(root, "gridRenderer") {
    page.rows(grid);
  }
  if next.is_none()
    && let Source::Browse(id) = source
  {
    let album = id.starts_with("MPRE");
    if let Some(header) = find(data, "musicResponsiveHeaderRenderer")
      .or_else(|| find(&reply["header"], "musicImmersiveHeaderRenderer"))
      .or_else(|| find(&reply["header"], "musicVisualHeaderRenderer"))
    {
      let cover = art(&header["thumbnail"]);
      let artist = title(&header["straplineTextOne"]);
      let subtitle = [
        artist.clone(),
        title(&header["subtitle"]),
        title(&header["monthlyListenerCount"]),
      ]
      .into_iter()
      .filter(|v| !v.is_empty())
      .collect::<Vec<_>>()
      .join(" – ")
      .replace(['•', '·'], "–");
      let name = title(&header["title"]);
      if album && let Some(section) = page.sections.first_mut() {
        for s in &mut section.songs {
          if s.artist.is_empty() {
            s.artist.clone_from(&artist);
          }
          if s.art.is_empty() {
            s.art.clone_from(&cover);
          }
          s.album.clone_from(&name);
          s.album_id.clone_from(id);
        }
      }
      page.header = Some(Link {
        id: id.clone(),
        name,
        art: cover,
        subtitle,
      });
    }
  }
  if page.next.as_deref() == next || page.sections.is_empty() {
    page.next = None;
  }
  Ok(page)
}

pub fn playlist_tracks(id: &str) -> Result<Vec<Song>> {
  let client = client()?;
  Ok(client.playlist(id, false)?.songs)
}

pub fn remove_track(playlist: &str, song: &str) -> Result<()> {
  super::remove(playlist, song).map(drop)
}

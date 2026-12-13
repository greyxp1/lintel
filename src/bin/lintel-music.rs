use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gio::glib;
use gtk::{
  Box as Panel, Button, Label,
  Orientation::{Horizontal, Vertical},
  PolicyType::Never,
  gdk,
  prelude::*,
};
use lintel::{
  Result,
  media::{
    self, Snapshot, Song, WindowCommand as Cmd,
    catalog::{self, Link, Source},
  },
};

fn main() -> glib::ExitCode {
  let app = gtk::Application::builder()
    .application_id("org.lintel.Music")
    .build();
  app.connect_activate(|app| {
    if let Some(window) = app.active_window() {
      window.present();
      return;
    }
    let css = gtk::CssProvider::new();
    css.load_from_string(include_str!("music.css"));
    gtk::style_context_add_provider_for_display(
      &gdk::Display::default().unwrap(),
      &css,
      gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    Ui::open(app);
  });
  app.run()
}

fn label(text: &str, class: &str) -> Label {
  let l = Label::builder()
    .label(text)
    .xalign(0.)
    .ellipsize(pango::EllipsizeMode::End)
    .build();
  l.add_css_class(class);
  l
}

fn button(icon: &str, name: &str) -> Button {
  let b = Button::from_icon_name(icon);
  b.set_tooltip_text(Some(name));
  b
}

fn clear(panel: &Panel) {
  while let Some(w) = panel.first_child() {
    panel.remove(&w);
  }
}

fn time(seconds: f64) -> String {
  let n = seconds as u32;
  format!("{}:{:02}", n / 60, n % 60)
}

fn scale() -> gtk::Scale {
  let slider = gtk::Scale::with_range(Horizontal, 0., 1., 0.001);
  slider.set_valign(gtk::Align::Center);
  slider
}

#[derive(Clone, PartialEq)]
enum View {
  Catalog(Source),
  Queue,
  Lyrics,
}

#[derive(Clone, PartialEq)]
struct Route {
  title: String,
  view: View,
}

impl Route {
  fn browse(title: &str, id: &str) -> Self {
    Self {
      title: title.into(),
      view: View::Catalog(Source::Browse(id.into())),
    }
  }

  fn search(query: &str) -> Self {
    Self {
      title: query.into(),
      view: View::Catalog(Source::Search(query.into())),
    }
  }
}

type ArtRequest = (String, i32, async_channel::Sender<Option<media::Art>>);

struct Ui {
  bus: gio::DBusConnection,
  scroll: gtk::ScrolledWindow,
  body: Panel,
  heading: Label,
  status: Label,
  search: gtk::SearchEntry,
  back: Button,
  forward: Button,
  routes: RefCell<Vec<Route>>,
  cursor: Cell<usize>,
  nav: Vec<(Route, Button)>,
  version: Cell<u64>,
  next: RefCell<Option<String>>,
  loading: Cell<bool>,
  paged_playlist: Cell<bool>,
  player: RefCell<Snapshot>,
  at: Cell<Instant>,
  now: Label,
  artist: Label,
  cover: Panel,
  play: Button,
  repeat: Button,
  progress: gtk::Scale,
  volume: gtk::Scale,
  elapsed: Label,
  total: Label,
  lines: RefCell<Vec<(f64, Button)>>,
  active_line: Cell<Option<usize>>,
  images: RefCell<Vec<(glib::WeakRef<gtk::Image>, String, i32)>>,
  artwork: async_channel::Sender<ArtRequest>,
  account: Button,
}

impl Ui {
  fn open(app: &gtk::Application) {
    let win = gtk::ApplicationWindow::builder()
      .application(app)
      .title("Lintel Music")
      .default_width(1120)
      .default_height(760)
      .build();
    let root = Panel::new(Vertical, 0);
    let main = Panel::new(Horizontal, 0);
    main.set_vexpand(true);
    root.append(&main);
    let side = Panel::new(Vertical, 4);
    side.add_css_class("side");
    side.set_width_request(172);
    main.append(&side);
    let brand = Panel::new(Horizontal, 10);
    brand.add_css_class("brand");
    brand.append(&gtk::Image::from_icon_name("audio-x-generic-symbolic"));
    brand.append(&label("Music", "section"));
    side.append(&brand);
    let mut nav = vec![];
    for (title, icon, id) in [
      ("Home", "go-home-symbolic", "FEmusic_home"),
      ("Explore", "system-search-symbolic", "FEmusic_explore"),
      ("Queue", "view-list-symbolic", ""),
      ("Lyrics", "microphone-sensitivity-high-symbolic", ""),
      ("Playlists", "view-grid-symbolic", "FEmusic_liked_playlists"),
      ("Liked songs", "emblem-favorite-symbolic", "VLLM"),
      ("Albums", "media-optical-symbolic", "FEmusic_liked_albums"),
      (
        "Artists",
        "avatar-default-symbolic",
        "FEmusic_library_corpus_track_artists",
      ),
      (
        "History",
        "document-open-recent-symbolic",
        "FEmusic_history",
      ),
    ] {
      if title == "Playlists" {
        side.append(&label("Library", "kicker"));
      }
      let route = match title {
        "Queue" => Route {
          title: title.into(),
          view: View::Queue,
        },
        "Lyrics" => Route {
          title: title.into(),
          view: View::Lyrics,
        },
        _ => Route::browse(title, id),
      };
      let row = Panel::new(Horizontal, 12);
      row.append(&gtk::Image::from_icon_name(icon));
      row.append(&label(title, "nav"));
      let b = Button::builder().child(&row).build();
      side.append(&b);
      nav.push((route, b));
    }
    let space = Panel::new(Vertical, 0);
    space.set_vexpand(true);
    side.append(&space);
    let account = Button::new();
    side.append(&account);
    let right = Panel::new(Vertical, 0);
    right.set_hexpand(true);
    main.append(&right);
    let top = Panel::new(Horizontal, 6);
    top.add_css_class("top");
    right.append(&top);
    let back = button("go-previous-symbolic", "Back");
    let forward = button("go-next-symbolic", "Forward");
    let reload = button("view-refresh-symbolic", "Refresh");
    let search = gtk::SearchEntry::builder()
      .placeholder_text("Search songs, artists, albums and playlists")
      .hexpand(true)
      .build();
    top.append(&back);
    top.append(&forward);
    top.append(&search);
    top.append(&reload);
    let body = Panel::new(Vertical, 6);
    body.add_css_class("body");
    let heading = label("Home", "heading");
    let scroll = gtk::ScrolledWindow::builder()
      .hscrollbar_policy(Never)
      .vexpand(true)
      .child(&body)
      .build();
    right.append(&scroll);
    let status = label("", "status");
    status.set_visible(false);
    right.append(&status);

    let bar = Panel::new(Horizontal, 7);
    bar.add_css_class("player");
    root.append(&bar);
    let cover = Panel::new(Vertical, 0);
    cover.set_size_request(52, 52);
    bar.append(&cover);
    let info = Panel::new(Vertical, 3);
    info.set_valign(gtk::Align::Center);
    let now = label("Nothing playing", "title");
    let artist = label("", "muted");
    for l in [&now, &artist] {
      l.set_max_width_chars(22);
      info.append(l);
    }
    info.set_width_request(104);
    bar.append(&info);
    let prev = button("media-skip-backward-symbolic", "Previous");
    let play = button("media-playback-start-symbolic", "Play");
    play.add_css_class("accent");
    let next = button("media-skip-forward-symbolic", "Next");
    let repeat = button("media-playlist-repeat-symbolic", "Repeat");
    let progress = scale();
    progress.set_hexpand(true);
    progress.set_width_request(65);
    let elapsed = label("0:00", "clock");
    let total = label("0:00", "clock");
    for l in [&elapsed, &total] {
      l.set_ellipsize(pango::EllipsizeMode::None);
    }
    for b in [&prev, &play, &next, &repeat] {
      b.set_valign(gtk::Align::Center);
      bar.append(b);
    }
    bar.append(&elapsed);
    bar.append(&progress);
    bar.append(&total);
    bar.append(&gtk::Image::from_icon_name("audio-volume-high-symbolic"));
    let volume = scale();
    volume.set_width_request(78);
    bar.append(&volume);
    win.set_child(Some(&root));

    let (artwork, rx) = async_channel::unbounded::<ArtRequest>();
    for _ in 0..4 {
      let rx = rx.clone();
      std::thread::spawn(move || {
        while let Ok((url, size, send)) = rx.recv_blocking() {
          if !send.is_closed() {
            let _ = send.try_send(media::artwork(&url, size as u32));
          }
        }
      });
    }
    let ui = Rc::new(Self {
      bus: gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap(),
      body,
      scroll,
      heading,
      status,
      search,
      back,
      forward,
      routes: RefCell::default(),
      cursor: Cell::new(0),
      nav,
      version: Cell::new(0),
      next: RefCell::default(),
      loading: Cell::new(false),
      paged_playlist: Cell::new(false),
      player: RefCell::default(),
      at: Cell::new(Instant::now()),
      now,
      artist,
      cover,
      play,
      repeat,
      progress,
      volume,
      elapsed,
      total,
      lines: RefCell::default(),
      active_line: Cell::new(None),
      images: RefCell::default(),
      artwork,
      account,
    });
    for (route, b) in &ui.nav {
      let target = route.clone();
      ui.click(b, move |ui| ui.go(target.clone()));
    }
    ui.click(&ui.back, |ui| ui.step(-1));
    ui.click(&ui.forward, |ui| ui.step(1));
    ui.click(&reload, |ui| ui.load());
    ui.click(&ui.account, |ui| ui.account_action());
    for (b, cmd) in [(&prev, "prev"), (&ui.play, "toggle"), (&next, "next")] {
      ui.click(b, move |ui| ui.command(Cmd::Control(cmd.into())));
    }
    ui.click(&ui.repeat, |ui| ui.command(Cmd::Repeat));
    for (slider, seek) in [(&ui.progress, true), (&ui.volume, false)] {
      // A drag should only restart the decoder at the final position.
      let pending = Rc::new(Cell::new(None::<glib::SourceId>));
      slider.connect_change_value(glib::clone!(
        #[weak]
        ui,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, _, value| {
          let cmd = if seek {
            Cmd::Seek(value * ui.player.borrow().duration)
          } else {
            Cmd::Volume(value)
          };
          if let Some(timer) = pending.take() {
            timer.remove();
          }
          let reset = pending.clone();
          let ui = ui.clone();
          pending.set(Some(glib::timeout_add_local_once(
            Duration::from_millis(if seek { 120 } else { 45 }),
            move || {
              reset.take();
              ui.command(cmd);
            },
          )));
          glib::Propagation::Proceed
        }
      ));
    }
    ui.search.connect_activate(glib::clone!(
      #[weak]
      ui,
      move |entry| {
        let text = entry.text();
        if !text.trim().is_empty() {
          ui.go(Route::search(text.trim()));
        }
      }
    ));
    ui.search.connect_stop_search(glib::clone!(
      #[weak]
      ui,
      move |entry| {
        entry.set_text("");
        ui.scroll.grab_focus();
      }
    ));
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
      #[weak]
      ui,
      #[upgrade_or]
      glib::Propagation::Proceed,
      move |_, key, _, mods| {
        if mods.contains(gdk::ModifierType::CONTROL_MASK) && key == gdk::Key::f {
          ui.search.grab_focus();
        } else if mods.contains(gdk::ModifierType::ALT_MASK)
          && matches!(key, gdk::Key::Left | gdk::Key::Right)
        {
          ui.step(if key == gdk::Key::Left { -1 } else { 1 });
        } else {
          return glib::Propagation::Proceed;
        }
        glib::Propagation::Stop
      }
    ));
    win.add_controller(keys);
    ui.scroll.vadjustment().connect_value_changed(glib::clone!(
      #[weak]
      ui,
      move |adj| {
        ui.visible_art();
        if adj.value() > 0.
          && adj.value() + adj.page_size() >= adj.upper() - 180.
          && ui.next.borrow().is_some()
        {
          ui.fetch();
        }
      }
    ));
    let subscription = media::watch_player(
      &ui.bus,
      glib::clone!(
        #[weak]
        ui,
        move || ui.command(Cmd::Get)
      ),
    );
    glib::timeout_add_local(
      Duration::from_millis(250),
      glib::clone!(
        #[weak]
        ui,
        #[upgrade_or]
        glib::ControlFlow::Break,
        move || {
          ui.tick();
          glib::ControlFlow::Continue
        }
      ),
    );
    ui.go(Route::browse("Home", "FEmusic_home"));
    ui.command(Cmd::Get);
    win.connect_destroy(move |_| {
      let _ = (&ui, &subscription);
    });
    win.present();
  }

  fn click(self: &Rc<Self>, b: &Button, action: impl Fn(&Rc<Self>) + 'static) {
    let weak = Rc::downgrade(self);
    b.connect_clicked(move |_| {
      if let Some(ui) = weak.upgrade() {
        action(&ui)
      }
    });
  }

  fn message(&self, text: &str) {
    self.status.set_text(text);
    self.status.set_tooltip_text(Some(text));
    self.status.set_visible(!text.is_empty());
  }

  fn command(self: &Rc<Self>, cmd: Cmd) {
    let ui = self.clone();
    glib::spawn_future_local(async move {
      match media::window_call(&ui.bus, cmd).await {
        Ok(text) if !text.is_empty() => match serde_json::from_str::<Snapshot>(&text) {
          Ok(state) => ui.sync(state),
          Err(error) => ui.message(&error.to_string()),
        },
        Ok(_) => {}
        Err(error) => ui.message(&format!("Cannot reach the Lintel player. {error}")),
      }
    });
  }

  fn work<T: Send + 'static>(
    self: &Rc<Self>,
    task: impl FnOnce() -> Result<T> + Send + 'static,
    done: impl FnOnce(&Rc<Self>, T) + 'static,
  ) {
    let ui = self.clone();
    let version = self.version.get();
    glib::spawn_future_local(async move {
      let result = gio::spawn_blocking(move || task().map_err(|e| e.to_string())).await;
      if version != ui.version.get() {
        return;
      }
      ui.loading.set(false);
      ui.message("");
      match result {
        Ok(Ok(data)) => done(&ui, data),
        Ok(Err(msg)) => ui.message(&msg),
        Err(_) => ui.message("Could not load music"),
      }
    });
  }

  fn route(&self) -> Route {
    self.routes.borrow()[self.cursor.get()].clone()
  }

  fn go(self: &Rc<Self>, route: Route) {
    {
      let mut routes = self.routes.borrow_mut();
      let i = self.cursor.get();
      if routes.get(i) != Some(&route) {
        routes.truncate(i + 1);
        routes.push(route);
        self.cursor.set(routes.len() - 1);
      }
    }
    self.load();
  }

  fn step(self: &Rc<Self>, by: isize) {
    let i = self.cursor.get().saturating_add_signed(by);
    if i < self.routes.borrow().len() {
      self.cursor.set(i);
      self.load();
    }
  }

  fn load(self: &Rc<Self>) {
    self.version.set(self.version.get() + 1);
    self.loading.set(false);
    self.next.take();
    self.paged_playlist.set(false);
    self.lines.borrow_mut().clear();
    self.active_line.set(None);
    self
      .images
      .borrow_mut()
      .retain(|(w, _, _)| w.upgrade().is_some_and(|p| p.is_ancestor(&self.cover)));
    self.message("");
    self.scroll.vadjustment().set_value(0.);
    clear(&self.body);
    let route = self.route();
    self.back.set_sensitive(self.cursor.get() != 0);
    self
      .forward
      .set_sensitive(self.cursor.get() + 1 < self.routes.borrow().len());
    for (target, b) in &self.nav {
      if target == &route {
        b.add_css_class("current")
      } else {
        b.remove_css_class("current")
      }
    }
    self.account.set_label(if media::signed_in() {
      "Sign out"
    } else {
      "Sign in"
    });
    self.heading.set_text(&route.title);
    self.heading.set_visible(true);
    self.body.append(&self.heading);
    match route.view.clone() {
      View::Catalog(source) => {
        self.search.set_text(match &source {
          Source::Search(s) => s,
          _ => "",
        });
        if !media::signed_in() && self.nav[4..].iter().any(|(r, _)| r == &route) {
          self
            .body
            .append(&label("Sign in to see your library", "muted"));
          let sign = Button::with_label("Sign in with Google");
          sign.set_halign(gtk::Align::Start);
          sign.add_css_class("accent");
          self.click(&sign, |ui| ui.account_action());
          self.body.append(&sign);
        } else {
          self.fetch();
        }
      }
      View::Queue => {
        let p = self.player.borrow();
        if p.songs.is_empty() {
          self.body.append(&label("Your queue is empty", "muted"));
        } else {
          self.songs(p.songs.clone(), Some(p.index), false);
        }
      }
      View::Lyrics => self.lyrics(),
    }
  }

  fn account_action(self: &Rc<Self>) {
    if !self.account.is_sensitive() {
      return;
    }
    let signed = media::signed_in();
    self.message(if signed {
      "Signing out…"
    } else {
      "Finish signing in in your browser…"
    });
    self.account.set_sensitive(false);
    let ui = self.clone();
    glib::spawn_future_local(async move {
      let result = gio::spawn_blocking(move || {
        if signed {
          media::logout()
        } else {
          media::sign_in(|| {}).map(drop)
        }
        .map_err(|e| e.to_string())
      })
      .await;
      ui.account.set_sensitive(true);
      match result {
        Ok(Ok(())) => {
          ui.command(Cmd::AccountChanged);
          ui.load();
        }
        Ok(Err(e)) => ui.message(&e),
        Err(_) => ui.message("Could not update the account"),
      }
    });
  }

  fn fetch(self: &Rc<Self>) {
    let View::Catalog(source) = self.route().view else {
      return;
    };
    if self.loading.replace(true) {
      return;
    }
    let token = self.next.take();
    let first = token.is_none();
    self.message("Loading…");
    self.work(
      move || catalog::load(&source, token.as_deref()),
      move |ui, page| {
        if first
          && page.next.is_some()
          && matches!(ui.route().view,View::Catalog(Source::Browse(id)) if id.starts_with("VL"))
        {
          ui.paged_playlist.set(true);
        }
        if first && page.sections.is_empty() {
          ui.message("No music found");
        }
        if let Some(header) = page.header {
          ui.heading.set_visible(false);
          let hero = Panel::new(Horizontal, 20);
          hero.add_css_class("hero");
          if !header.art.is_empty() {
            let art = ui.picture(&header.art, 134);
            if header.id.starts_with("UC") {
              art.add_css_class("artist");
            }
            hero.append(&art);
          }
          let title = Panel::new(Vertical, 5);
          title.set_valign(gtk::Align::Center);
          title.append(&label(&header.name, "heading"));
          title.append(&label(&header.subtitle, "muted"));
          hero.append(&title);
          ui.body.append(&hero);
        }
        for mut section in page.sections {
          let search = matches!(ui.route().view, View::Catalog(Source::Search(_)));
          if search && !section.songs.is_empty() && !section.links.is_empty() {
            ui.cards(section.links.drain(..1).collect(), true);
            ui.body.append(&label("Songs", "section"));
            ui.songs(std::mem::take(&mut section.songs), None, true);
            if !section.links.is_empty() {
              ui.body
                .append(&label("Artists, albums and playlists", "section"));
            }
          }
          if !section.name.is_empty() {
            ui.body.append(&label(&section.name, "section"));
          }
          if !section.links.is_empty() {
            ui.cards(section.links, false);
          }
          if !section.songs.is_empty() {
            ui.songs(section.songs, None, first || !ui.paged_playlist.get());
          }
        }

        ui.next.replace(page.next);
      },
    );
  }

  fn picture(&self, url: &str, size: i32) -> gtk::Image {
    let picture = gtk::Image::builder()
      .pixel_size(size)
      .halign(gtk::Align::Center)
      .valign(gtk::Align::Center)
      .build();
    picture.add_css_class("cover");
    picture.set_overflow(gtk::Overflow::Hidden);
    if !url.is_empty() {
      self
        .images
        .borrow_mut()
        .push((picture.downgrade(), url.to_owned(), size));
    }
    picture
  }

  fn visible_art(&self) {
    let height = self.scroll.height() as f32;
    self.images.borrow_mut().retain(|(weak, url, size)| {
      let Some(pic) = weak.upgrade() else {
        return false;
      };
      let Some(bounds) = pic.compute_bounds(&self.scroll) else {
        return true;
      };
      if bounds.height() == 0.
        || (!pic.is_ancestor(&self.cover)
          && (bounds.y() > height + 160. || bounds.y() + bounds.height() < -160.))
      {
        return true;
      }
      let (tx, rx) = async_channel::bounded(1);
      let _ = self
        .artwork
        .try_send((url.clone(), size * pic.scale_factor(), tx));
      let weak = weak.clone();
      glib::spawn_future_local(async move {
        if let Ok(Some(art)) = rx.recv().await
          && let Some(pic) = weak.upgrade()
        {
          let side = art.width.min(art.height);
          let stride = art.width as usize * 4;
          let start =
            (art.height - side) as usize / 2 * stride + (art.width - side) as usize / 2 * 4;
          let pixels = glib::Bytes::from_owned(art.data);
          let texture = gdk::MemoryTexture::new(
            side,
            side,
            gdk::MemoryFormat::B8g8r8a8Premultiplied,
            &glib::Bytes::from_bytes(&pixels, start..),
            stride,
          );
          pic.set_paintable(Some(&texture));
        }
      });
      false
    });
  }

  fn cards(self: &Rc<Self>, links: Vec<Link>, featured: bool) {
    let grid = gtk::FlowBox::builder()
      .homogeneous(true)
      .min_children_per_line(1)
      .max_children_per_line(8)
      .selection_mode(gtk::SelectionMode::None)
      .column_spacing(6)
      .row_spacing(8)
      .build();
    for item in links {
      let tile = Panel::new(
        if featured { Horizontal } else { Vertical },
        if featured { 18 } else { 5 },
      );
      let image = self.picture(&item.art, if featured { 92 } else { 132 });
      if item.id.starts_with("UC") {
        image.add_css_class("artist");
      }
      tile.append(&image);
      let labels = Panel::new(Vertical, 4);
      labels.set_valign(gtk::Align::Center);
      for (text, class) in [
        (&item.name, if featured { "section" } else { "title" }),
        (&item.subtitle, "muted"),
      ] {
        let l = label(text, class);
        if !featured {
          l.set_max_width_chars(13);
          l.set_xalign(0.5);
        }
        labels.append(&l);
      }
      tile.append(&labels);
      let card = Button::builder()
        .child(&tile)
        .tooltip_text(&item.name)
        .build();
      self.click(&card, move |ui| ui.go(Route::browse(&item.name, &item.id)));
      grid.insert(&card, -1);
    }
    self.body.append(&grid);
  }

  fn play_list(self: &Rc<Self>, songs: &[Song], index: usize, shuffle: bool) {
    if self.paged_playlist.get()
      && let View::Catalog(Source::Browse(id)) = self.route().view
    {
      let selected = songs[index].id.clone();
      self.message("Loading playlist…");
      self.work(
        move || catalog::playlist_tracks(&id),
        move |ui, all| {
          if let Some(i) = all.iter().position(|s| s.id == selected) {
            ui.command(Cmd::Play(all, if shuffle { 0 } else { i }, shuffle));
          } else {
            ui.message("This playlist changed. Refresh and try again.");
          }
        },
      );
    } else {
      self.command(Cmd::Play(songs.to_vec(), index, shuffle));
    }
  }

  fn songs(self: &Rc<Self>, songs: Vec<Song>, queue: Option<usize>, actions: bool) {
    let album =
      matches!(self.route().view,View::Catalog(Source::Browse(id)) if id.starts_with("MPRE"));
    let songs = Rc::new(songs);
    if actions && songs.len() > 1 {
      let actions = Panel::new(Horizontal, 8);
      for (name, shuffle) in [("Play all", false), ("Shuffle", true)] {
        let b = Button::with_label(name);
        b.add_css_class(if shuffle { "secondary" } else { "accent" });
        let list = songs.clone();
        self.click(&b, move |ui| ui.play_list(&list, 0, shuffle));
        actions.append(&b);
      }
      self.body.append(&actions);
    }
    for (i, s) in songs.iter().enumerate() {
      let row = Panel::new(Horizontal, 4);
      let info = Panel::new(Horizontal, 12);
      if album {
        info.append(&label(&format!("{:02}", i + 1), "clock"));
      } else {
        info.append(&self.picture(&s.art, 40));
      }
      let text = Panel::new(Vertical, 2);
      text.set_hexpand(true);
      text.append(&label(&s.title, "title"));
      if !s.artist.is_empty() {
        text.append(&label(&s.artist, "muted"));
      }
      info.append(&text);
      if s.seconds > 0 {
        info.append(&label(&time(s.seconds as f64), "clock"));
      }
      let play = Button::builder().child(&info).hexpand(true).build();
      if queue == Some(i) {
        play.add_css_class("current");
        let scroll = self.scroll.clone();
        play.add_tick_callback(move |row, _| {
          if row.height() == 0 {
            return glib::ControlFlow::Continue;
          }
          if let Some(bounds) = row.compute_bounds(&scroll) {
            let adj = scroll.vadjustment();
            adj.set_value(adj.value() + bounds.y() as f64 - adj.page_size() / 3.);
          }
          glib::ControlFlow::Break
        });
      }
      let list = songs.clone();
      self.click(&play, move |ui| {
        if queue.is_some() {
          ui.command(Cmd::Jump(i, list[i].id.clone()))
        } else {
          ui.play_list(&list, i, false)
        }
      });
      row.append(&play);
      if queue.is_none() {
        let add = button("list-add-symbolic", "Add to queue");
        let track = s.clone();
        self.click(&add, move |ui| ui.command(Cmd::Append(track.clone())));
        row.append(&add);
      }
      let more = button("view-more-symbolic", "Track options");
      let track = s.clone();
      self.click(&more, move |ui| ui.options(&track));
      row.append(&more);
      self.body.append(&row);
    }
  }

  fn options(self: &Rc<Self>, s: &Song) {
    let content = Panel::new(Vertical, 8);
    content.add_css_class("body");
    let parent = self.body.root().and_downcast::<gtk::Window>().unwrap();
    let dialog = gtk::Window::builder()
      .transient_for(&parent)
      .modal(true)
      .title("Track options")
      .default_width(360)
      .child(&content)
      .build();
    content.append(&label(&s.title, "section"));
    type Action = Box<dyn Fn(&Rc<Ui>)>;
    let action = |name: &str, cb: Action| {
      let b = Button::with_label(name);
      let win = dialog.downgrade();
      self.click(&b, move |ui| {
        if let Some(w) = win.upgrade() {
          w.close();
        }
        cb(ui);
      });
      content.append(&b);
    };
    if !s.artist.is_empty() {
      let artist = s.artist.clone();
      action(
        &format!("Search for {artist}"),
        Box::new(move |ui| ui.go(Route::search(&artist))),
      );
    }
    let url = format!("https://music.youtube.com/watch?v={}", s.id);
    action(
      "Copy song link",
      Box::new(move |ui| ui.body.clipboard().set_text(&url)),
    );
    if media::signed_in() {
      if let View::Catalog(Source::Browse(id)) = self.route().view
        && let Some(id) = id.strip_prefix("VL")
      {
        let id = id.to_owned();
        let song = s.id.clone();
        action(
          "Remove from playlist",
          Box::new(move |ui| {
            let (id, song) = (id.clone(), song.clone());
            ui.work(move || catalog::remove_track(&id, &song), |ui, _| ui.load());
          }),
        );
      }
      content.append(&label("Add to playlist", "kicker"));
      let choices = Panel::new(Vertical, 2);
      content.append(
        &gtk::ScrolledWindow::builder()
          .hscrollbar_policy(Never)
          .height_request(220)
          .child(&choices)
          .build(),
      );
      let song = s.id.clone();
      let weak = dialog.downgrade();
      self.work(
        || match media::playlists()? {
          media::Library::Connected(lists) => Ok(lists),
          _ => Err("Sign in to edit playlists".into()),
        },
        move |ui, lists| {
          for list in lists {
            let b = Button::with_label(&list.name);
            let song = song.clone();
            let win = weak.clone();
            ui.click(&b, move |ui| {
              if let Some(w) = win.upgrade() {
                w.close();
              }
              let (id, song) = (list.id.clone(), song.clone());
              ui.work(
                move || media::add_song(&id, &song),
                |ui, _| ui.message("Added to playlist"),
              );
            });
            choices.append(&b);
          }
        },
      );
    }
    action("Cancel", Box::new(|_| {}));
    dialog.present();
  }

  fn sync(self: &Rc<Self>, state: Snapshot) {
    let old = self.player.replace(state);
    self.at.set(Instant::now());
    let p = self.player.borrow();
    let track = p.songs.get(p.index);
    let changed = old.songs.get(old.index) != track;
    self.play.set_icon_name(if p.playing {
      "media-playback-pause-symbolic"
    } else {
      "media-playback-start-symbolic"
    });
    self
      .play
      .set_tooltip_text(Some(if p.playing { "Pause" } else { "Play" }));
    self.volume.set_value(p.volume);
    self.total.set_text(&time(p.duration));
    if p.duration <= 0. {
      self.progress.set_value(0.);
    }
    self.progress.set_sensitive(p.duration > 0.);
    self.repeat.set_icon_name(if p.repeat == "Track" {
      "media-playlist-repeat-song-symbolic"
    } else {
      "media-playlist-repeat-symbolic"
    });
    if p.repeat == "None" {
      self.repeat.remove_css_class("current")
    } else {
      self.repeat.add_css_class("current")
    }
    if changed {
      self.now.set_tooltip_text(track.map(|s| s.title.as_str()));
      self
        .now
        .set_text(track.map_or("Nothing playing", |s| &s.title));
      self.artist.set_text(track.map_or("", |s| &s.artist));
      clear(&self.cover);
      if let Some(s) = track {
        self.cover.append(&self.picture(&s.art, 52));
      }
    }
    if match self.route().view {
      View::Queue => old.songs != p.songs || old.index != p.index,
      View::Lyrics => changed,
      _ => false,
    } {
      self.load();
    }
    self.tick();
  }

  fn lyrics(self: &Rc<Self>) {
    let p = self.player.borrow();
    let Some(s) = p.songs.get(p.index).cloned() else {
      self
        .body
        .append(&label("Play a song to see its lyrics", "muted"));
      return;
    };
    self.body.append(&label(&s.title, "section"));
    self.message("Finding lyrics…");
    let duration = p.duration;
    self.work(
      move || media::lyrics(&s.id, &s.title, &s.artist, duration),
      |ui, result| {
        let Some(lyrics) = result else {
          ui.message("No lyrics available");
          return;
        };
        if lyrics.instrumental {
          ui.message("Instrumental");
        }
        for line in lyrics.lines {
          let l = Label::builder()
            .label(&line.text)
            .wrap(true)
            .xalign(0.)
            .build();
          l.add_css_class("lyric");
          if let Some(t) = line.start {
            let b = Button::builder().child(&l).build();
            ui.click(&b, move |ui| ui.command(Cmd::Seek(t)));
            ui.body.append(&b);
            ui.lines.borrow_mut().push((t, b));
          } else {
            ui.body.append(&l);
          }
        }
      },
    );
  }

  fn tick(&self) {
    self.visible_art();
    let p = self.player.borrow();
    let at = p.position
      + if p.playing {
        self.at.get().elapsed().as_secs_f64()
      } else {
        0.
      };
    if p.duration > 0. {
      self.progress.set_value(at / p.duration);
    }
    self.elapsed.set_text(&time(at));
    let lines = self.lines.borrow();
    let active = lines.partition_point(|(t, _)| *t <= at).checked_sub(1);
    let old = self.active_line.replace(active);
    if active != old {
      if let Some(i) = old {
        lines[i].1.remove_css_class("current");
      }
      if let Some(i) = active {
        let b = &lines[i].1;
        b.add_css_class("current");
        if let Some(bounds) = b.compute_bounds(&self.body) {
          self
            .scroll
            .vadjustment()
            .set_value(bounds.y() as f64 - self.scroll.height() as f64 / 3.);
        }
      }
    }
  }
}

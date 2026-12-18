mod audio;
mod calendar;
mod github;
mod inbox;
mod line;
mod mail;
mod media;
mod picker;
mod pinentry;
mod process;
mod recognition;
mod recording;
mod scroll;
mod services;
mod state;
mod ui;
mod wayland;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use audio::{Device, LevelChange, MusicChannel, Route};
use gio::glib::{self, ControlFlow, IOCondition, MainContext, MainLoop, prelude::ToVariant};
use rustix::process::Signal;
use services::Services;
use ui::{Action, AudioChange, Model, MusicTab, Panel, Slider};
use wayland::Desktop;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const HELP: &str = "Wayland desktop shell

Usage: lintel [OPTIONS]
       lintel player [COMMAND]
       lintel music open
       lintel music [LIBRARY ARGUMENTS]
       lintel toggle-bar
       lintel toggle-audio
       lintel volume up|down
       lintel record toggle|replay
       lintel picker apps|clipboard|passwords [--search QUERY]
       lintel pinentry [enroll|clear]

Options:
  --playlist NAME=ID     Pin a YouTube Music playlist (repeatable)
  --mail ADDRESS         Sync a Gmail inbox using its rbw app password
  --mail-password-file PATH
                         Read the Gmail app password from PATH instead of rbw
  --recording-config PATH
                         Enable screen recording and replay with JSON settings
  -h, --help             Show help";

fn main() -> ExitCode {
  if let Err(error) = run() {
    eprintln!("lintel: {error}");
    ExitCode::FAILURE
  } else {
    ExitCode::SUCCESS
  }
}

fn run() -> Result<()> {
  if std::env::args_os()
    .next()
    .is_some_and(|name| name.as_encoded_bytes().ends_with(b"lintel-pinentry"))
  {
    return pinentry::run();
  }
  let mut args = std::env::args().skip(1).peekable();
  if args.peek().is_some_and(|arg| arg == "music") {
    let args = args.skip(1).collect::<Vec<_>>();
    if args == ["open"] {
      return services::shell_call("OpenMusic", None);
    }
    return media::cli(args);
  }
  if args.peek().is_some_and(|arg| arg == "player") {
    return media::player_cli(args.skip(1).collect());
  }
  if let Some(method) = args.peek().and_then(|arg| match arg.as_str() {
    "toggle-bar" => Some("ToggleBar"),
    "toggle-audio" => Some("ToggleAudio"),
    _ => None,
  }) {
    let command = args.next().unwrap_or_default();
    if args.next().is_some() {
      return Err(format!("{command} takes no arguments").into());
    }
    return services::shell_call(method, None);
  }
  if args.peek().is_some_and(|arg| arg == "volume") {
    let step = match args.nth(1).as_deref() {
      Some("up") => 5,
      Some("down") => -5,
      _ => return Err("expected volume up or down".into()),
    };
    if args.next().is_some() {
      return Err("volume takes one argument".into());
    }
    return services::shell_call("StepVolume", Some(&(step,).to_variant()));
  }
  if args.peek().is_some_and(|arg| arg == "record") {
    let method = match args.nth(1).as_deref() {
      Some("toggle") => "ToggleRecording",
      Some("replay") => "SaveReplay",
      _ => return Err("expected record toggle or replay".into()),
    };
    if args.next().is_some() {
      return Err("record takes one argument".into());
    }
    return services::shell_call(method, None);
  }
  if args.peek().is_some_and(|arg| arg == "pinentry") {
    let command = args.nth(1);
    return match command.as_deref() {
      Some("enroll" | "clear") if args.next().is_some() => {
        Err("pinentry takes one subcommand".into())
      }
      Some("enroll") => pinentry::enroll(),
      Some("clear") => pinentry::clear(),
      None => pinentry::run(),
      Some(option) if option.starts_with('-') => pinentry::run(),
      Some(_) => Err("unknown pinentry subcommand".into()),
    };
  }
  if args.peek().is_some_and(|arg| arg == "picker") {
    let mode = args.nth(1).ok_or("expected apps, clipboard or passwords")?;
    picker::Mode::parse(&mode).ok_or("expected apps, clipboard or passwords")?;
    let search = match (args.next().as_deref(), args.next()) {
      (None, _) => String::new(),
      (Some("--search"), Some(search)) if args.next().is_none() => search,
      _ => return Err("picker takes only --search QUERY".into()),
    };
    return services::shell_call("TogglePicker", Some(&(mode, search).to_variant()));
  }
  let mut pinned = Vec::new();
  let mut mail = None;
  let mut mail_password_file = None;
  let mut recording = recording::Config::default();
  while let Some(arg) = args.next() {
    match arg.as_str() {
      "--help" | "-h" => {
        println!("{HELP}");
        return Ok(());
      }
      "--playlist" => pinned.push(media::Playlist::pin(
        &args.next().ok_or("missing playlist")?,
      )?),
      "--mail" => mail = Some(args.next().ok_or("missing mail address")?),
      "--mail-password-file" => {
        mail_password_file = Some(PathBuf::from(
          args.next().ok_or("missing mail password file")?,
        ));
      }
      "--recording-config" => {
        let path = args.next().ok_or("missing recording config")?;
        recording = serde_json::from_slice(&std::fs::read(&path)?)
          .map_err(|error| format!("{path}: {error}"))?;
      }
      _ => return Err(format!("unknown argument {arg}. See lintel --help.").into()),
    }
  }

  let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is required")?;
  let main_loop = MainLoop::new(None, false);
  let model = Rc::new(RefCell::new(Model::default()));
  model.borrow_mut().playlists = pinned.clone();
  model.borrow_mut().music_mix = audio::music_mix_enabled();
  model.borrow_mut().opacity = std::env::var("LINTEL_OPACITY")
    .ok()
    .and_then(|value| value.parse::<f64>().ok())
    .filter(|value| (0.0..=1.0).contains(value))
    .unwrap_or(0.8);
  let display = Rc::new(Display {
    desktop: RefCell::new(Desktop::connect(model.clone())?),
    main_loop: main_loop.clone(),
    failed: RefCell::new(None),
    wants_write: Cell::new(false),
    search_timer: RefCell::new(None),
    model: model.clone(),
    pinned,
  });

  let target = display.clone();
  let refresh: Rc<dyn Fn()> = Rc::new(move || target.draw(true));
  let services = Services::connect(model.clone(), refresh.clone())?;
  github::watch(services.clone());
  let calendar = calendar::watch(model.clone(), refresh.clone());
  if let Some(email) = mail {
    mail::watch(services.clone(), email, mail_password_file);
  }

  let (router, route_updates, route_worker) = audio::route_worker();
  let route_display = display.clone();
  MainContext::default().spawn_local(async move {
    while let Ok(update) = route_updates.recv().await {
      if route_display.model.borrow().mic_revision == update.revision {
        route_display.update(|model| {
          model.mic_route = update.enabled;
          model.mic_pending = false;
          model.mic_error = update.error;
        });
      }
    }
  });

  let tracks = media::subscribe_tracks();
  media::register()?;
  MainContext::default().spawn_local(watch_tracks(tracks, display.clone(), router.clone()));

  let bar_display = display.clone();
  let audio_display = display.clone();
  let step_display = display.clone();
  let pickers = picker::Controller::new(model.clone(), refresh.clone(), services.clone());
  let toggle_picker = pickers.clone();
  let recorder = recording::Recorder::new(
    recording,
    Path::new(&runtime),
    display.clone(),
    services.clone(),
  );
  let toggle_recording = recorder.clone();
  let save_replay = recorder.clone();
  let stop_recording = recorder.clone();
  services.bind_shell(
    move |music| {
      bar_display.update(|state| {
        if music {
          state.open_music_panel(false);
          state.bar_visible = true;
          state.bar_grabbed = true;
        } else if state.bar_grabbed {
          state.dismiss_bar();
        } else {
          // A panel opened by pointer stays open and takes the keyboard.
          state.bar_visible = true;
          state.bar_grabbed = true;
        }
        state.pointer_generation = state.pointer_generation.wrapping_add(1);
      });
      if music {
        open_music(&bar_display, false);
      }
    },
    move || {
      let open = audio_display.update(|state| {
        let open = !state.sound_open();
        if open {
          state.open_music_panel(true);
          state.bar_visible = true;
        } else {
          state.dismiss_bar();
        }
        state.pointer_generation = state.pointer_generation.wrapping_add(1);
        open
      });
      if open {
        open_music(&audio_display, false);
      }
    },
    move |step| queue_volume(&step_display, AudioChange::OutputStep(step)),
    move |mode, search| toggle_picker.toggle(mode, search),
    move || toggle_recording.toggle(),
    move || save_replay.save_replay(),
  )?;

  let fd = display.desktop.borrow().fd();
  let events = display.clone();
  let actions_router = router.clone();
  let monitor = Rc::new(RefCell::new(None::<(audio::AudioHelper, glib::SourceId)>));
  glib::unix_fd_add_local(
    fd,
    IOCondition::IN | IOCondition::HUP | IOCondition::ERR,
    move |_, _| {
      let display = &events;
      let dispatched = display.desktop.borrow_mut().dispatch();
      let actions = match dispatched {
        Ok(actions) => actions,
        Err(error) => {
          display.fail(error);
          return ControlFlow::Break;
        }
      };
      for action in actions {
        match action {
          Action::Media { command, rewind } => media::control(command, rewind),
          Action::Seek(seconds) => {
            let mut state = display.model.borrow_mut();
            let target = (state.track.id.clone(), seconds);
            let position = state.track.position;
            let progressing = state.track.progressing_since;
            state.pending_seek = Some(target.clone());
            state.playlist_error = None;
            drop(state);
            display.refresh();
            background(
              display,
              move || media::seek(seconds),
              move |display, succeeded| {
                let mut state = display.model.borrow_mut();
                if state.pending_seek.as_ref() != Some(&target) {
                  return;
                }
                state.pending_seek = None;
                if !succeeded {
                  state.playlist_error = Some("Could not seek in this track".into());
                } else if state.track.position == position
                  && state.track.progressing_since == progressing
                {
                  state.track.position = seconds;
                  state.track.progressing_since = progressing.map(|_| Instant::now());
                }
                drop(state);
                display.refresh();
              },
            );
          }
          Action::DismissBar => {
            let mut state = display.model.borrow_mut();
            if state.dismiss_confirmation() {
              drop(state);
              fetch_small_covers(display);
              display.refresh();
            } else if state.panel != Panel::None || state.bar_grabbed {
              state.dismiss_bar();
              drop(state);
              display.refresh();
            }
          }
          Action::BarFocusLost => {
            let generation = {
              let state = display.model.borrow();
              if state.bar_grabbed || state.bar_hovered() {
                continue;
              }
              state.pointer_generation
            };
            let display = display.clone();
            glib::timeout_add_local_once(Duration::from_millis(90), move || {
              let mut state = display.model.borrow_mut();
              if !state.bar_grabbed
                && state.panel != Panel::None
                && state.pointer_generation == generation
                && !state.bar_hovered()
              {
                state.dismiss_bar();
                drop(state);
                display.refresh();
              }
            });
          }
          Action::MusicTab(MusicTab::Lyrics) => fetch_lyrics(display),
          Action::MusicTab(MusicTab::Sound) => watch_audio(display),
          Action::MusicTab(_) => fetch_small_covers(display),
          Action::Search(query) => search_music(query, display),
          Action::PasteSearch => {
            background(
              display,
              || process::run("wl-paste", &["--no-newline", "--type", "text"], None),
              |display, result| {
                let Ok(text) = result else { return };
                let text = String::from_utf8_lossy(&text).replace(char::is_control, " ");
                let mut state = display.model.borrow_mut();
                if !state.search_keyboard() {
                  return;
                }
                let previous = state.search_query.len();
                let search = &mut *state;
                line::insert(&mut search.search_query, &mut search.search_cursor, &text);
                if state.search_query.len() != previous {
                  state.search_edited();
                  state.search_cursor_visible = true;
                  drop(state);
                  display.refresh();
                }
              },
            );
          }
          Action::Catalog => {
            fetch_small_covers(display);
            display.refresh();
          }
          Action::CopySong(id) => {
            display.request(
              move || {
                process::copy(
                  format!("https://music.youtube.com/watch?v={id}").as_bytes(),
                  &[],
                )
                .map_err(Into::into)
              },
              |display, result| {
                display.update(|s| {
                  s.add_feedback = Some(result.err().unwrap_or_else(|| "Copied song link".into()))
                })
              },
            );
          }
          Action::RemoveTrack(id, song) => {
            let revision = display.model.borrow().search_revision;
            display.request(
              move || media::catalog::remove_track(&id, &song),
              move |display, result| {
                let mut state = display.model.borrow_mut();
                if state.search_revision != revision {
                  return;
                }
                if let Err(e) = result {
                  state.playlist_error = Some(e);
                } else {
                  state.browser.invalidate();
                  state.reload_catalog();
                }
                drop(state);
                fetch_small_covers(&display);
                display.refresh();
              },
            );
          }
          Action::AddSong(playlist, song) => {
            let mut state = display.model.borrow_mut();
            if state.adding_song || !state.signed_in {
              continue;
            }
            state.adding_song = true;
            state.add_feedback = Some(format!("Adding to {}…", playlist.name));
            drop(state);
            let id = playlist.id.clone();
            display.request(
              move || media::add_song(&id, &song.id),
              move |display, result| {
                let mut state = display.model.borrow_mut();
                state.adding_song = false;
                if result.is_ok() {
                  state.browser.invalidate();
                }
                if !state.signed_in {
                  return;
                }
                let sync = result.is_ok()
                  && state
                    .selected_playlist
                    .as_ref()
                    .is_some_and(|active| active.id == playlist.id);
                state.add_feedback = Some(match result {
                  Ok(()) => format!("Added to {}", playlist.name),
                  Err(error) => error,
                });
                drop(state);
                if sync {
                  refresh_active(&display);
                }
                fetch_small_covers(&display);
                display.refresh();
              },
            );
          }
          Action::Playback(cmd) => {
            if !matches!(cmd, media::Playback::Play(..) | media::Playback::Append(_)) {
              if let Err(error) = media::apply(cmd) {
                display.update(|state| state.playlist_error = Some(error.to_string()));
              }
              continue;
            }
            let mut state = display.model.borrow_mut();
            if state.playlist_busy {
              continue;
            }
            state.remember_playlist();
            state.playlist_busy = true;
            state.playlist_error = None;
            drop(state);
            display.request(
              move || media::apply(cmd),
              |display, result| {
                display.update(|state| {
                  state.playlist_busy = false;
                  match result {
                    Ok(()) => {
                      state.set_playlist(None);
                      state.invalidate_playlist_sync();
                    }
                    Err(error) => state.playlist_error = Some(error),
                  }
                });
              },
            );
          }
          Action::Reorder { expected, from, to } => {
            display.request(
              move || media::move_queue(&expected, from, to),
              |display, result| {
                if let Err(error) = result {
                  display.update(|state| {
                    state.cancel_queue_drag();
                    state.playlist_error = Some(error);
                  });
                }
              },
            );
          }

          Action::ToggleMonitor => {
            if let Some((_, watch)) = monitor.borrow_mut().take() {
              // The watch would otherwise report the helper reaped by its drop.
              watch.remove();
              display.model.borrow_mut().monitoring = false;
            } else {
              match audio::AudioHelper::monitoring() {
                Ok(helper) => {
                  let pid = glib::Pid(helper.pid() as i32);
                  let exited = monitor.clone();
                  let exit_display = display.clone();
                  let watch = glib::child_watch_add_local(pid, move |_, _| {
                    exited.borrow_mut().take();
                    exit_display.update(|state| {
                      state.monitoring = false;
                      state.audio_error = Some("Mic monitoring stopped".into());
                    });
                  });
                  monitor.replace(Some((helper, watch)));
                  let mut state = display.model.borrow_mut();
                  state.monitoring = true;
                  state.audio_error = None;
                }
                Err(error) => display.model.borrow_mut().audio_error = Some(error.to_string()),
              }
            }
            display.refresh();
          }
          Action::SmallCovers => fetch_small_covers(display),
          Action::Volume(target, value) => {
            queue_volume(display, AudioChange::Slider(target, value));
          }
          Action::ToggleMic => {
            let send = display.update(|state| {
              state.mic_route = !state.mic_route;
              state.mic_pending = state.mic_route;
              state.mic_revision = state.mic_revision.wrapping_add(1);
              state.mic_error = None;
              let _ = actions_router.send(Route::Update {
                enabled: state.mic_route,
                revision: state.mic_revision,
              });
              state.music_levels[MusicChannel::Send as usize].filter(|_| state.mic_route)
            });
            if let Some((node, _)) = send {
              queue_volume(display, AudioChange::UnmuteSend(node));
            }
          }
          Action::OpenMusic | Action::SignIn => {
            open_music(display, matches!(action, Action::SignIn))
          }
          Action::SignOut => {
            let mut state = display.model.borrow_mut();
            state.playlist_busy = true;
            state.library_revision = state.library_revision.wrapping_add(1);
            state.library_refreshing = false;
            drop(state);
            display.request(media::logout, move |display, result| {
              display.update(|state| {
                state.playlist_busy = false;
                state.playlist_error = result.err();
                if state.playlist_error.is_none() {
                  display.signed_out(state);
                }
              });
            });
          }
          Action::Play(playlist) => {
            let mut state = display.model.borrow_mut();
            if state.playlist_busy
              || state
                .selected_playlist
                .as_ref()
                .is_some_and(|active| active.id == playlist.id)
            {
              continue;
            }
            state.remember_playlist();
            let bookmark = state.playlist_bookmarks.get(&playlist.id).cloned();
            let epoch = state.invalidate_playlist_sync();
            state.playlist_busy = true;
            state.loading_playlist = Some(playlist.id.clone());
            state.playlist_error = None;
            drop(state);
            display.refresh();

            display.request(
              move || media::prepare_playlist(playlist, bookmark),
              move |display, prepared| {
                let finish =
                  move |display: Rc<Display>,
                        result: std::result::Result<media::Playlist, String>| {
                    let mut state = display.model.borrow_mut();
                    state.playlist_busy = false;
                    state.loading_playlist = None;
                    match result {
                      Ok(playlist) => {
                        if let Some(entry) = state
                          .playlists
                          .iter_mut()
                          .find(|entry| entry.id == playlist.id)
                          && entry.art.is_empty()
                        {
                          entry.art.clone_from(&playlist.art);
                        }
                        if state
                          .starting_song
                          .as_ref()
                          .is_some_and(|(song, _)| song.id == state.track.id)
                        {
                          state.starting_song = None;
                        }
                        state.set_playlist(Some(playlist));
                      }
                      Err(error) => {
                        state.starting_song = None;
                        state.playlist_error = Some(error);
                      }
                    }
                    let delay = state
                      .selected_playlist
                      .as_ref()
                      .map(|active| if active.partial { 1 } else { 15 });
                    drop(state);
                    fetch_art(&display);
                    fetch_small_covers(&display);
                    display.refresh();
                    if let Some(delay) = delay {
                      watch_playlist(display, epoch, delay);
                    }
                  };
                let prepared = match prepared {
                  Ok(prepared) => prepared,
                  Err(error) => return finish(display, Err(error)),
                };
                display.model.borrow_mut().starting_song = prepared
                  .first_song()
                  .map(|(song, position)| (song.clone(), position));
                display.refresh();
                fetch_art(&display);
                display.request(move || prepared.play(), finish);
              },
            );
          }
          Action::RemoveSong(removal) => {
            let mut state = display.model.borrow_mut();
            let Some(previous) = state
              .selected_playlist
              .clone()
              .filter(|list| list.id == removal.playlist)
            else {
              continue;
            };
            if state.playlist_busy || !state.signed_in {
              continue;
            }
            let song = removal.song;
            let queue = state.track.queue.clone();
            let epoch = state.invalidate_playlist_sync();
            state.playlist_busy = true;
            state.playlist_error = None;
            drop(state);
            display.refresh();
            display.request(
              move || media::remove_song(previous, queue, &song),
              move |display, result| {
                let mut state = display.model.borrow_mut();
                if state.playlist_epoch != epoch {
                  return;
                }
                state.playlist_busy = false;
                match result {
                  Ok(playlist) => state.set_playlist(Some(playlist)),
                  Err(error) => state.playlist_error = Some(error),
                }
                drop(state);
                display.refresh();
                watch_playlist(display, epoch, 15);
              },
            );
          }
          Action::HideBar(generation) => {
            let display = display.clone();
            glib::timeout_add_local_once(Duration::from_millis(90), move || {
              let mut state = display.model.borrow_mut();
              if state.pointer_generation == generation
                && state.panel == Panel::None
                && !state.bar_grabbed
              {
                state.bar_visible = false;
                drop(state);
                display.refresh();
              }
            });
          }
          Action::Close(id) => services.close(id, 2),
          Action::PopupHover => services.hover_popup(),
          Action::ToggleDoNotDisturb => services.toggle_do_not_disturb(),
          Action::ClearNotifications(section) => services.clear_notifications(section),
          Action::Invoke(id, action) => {
            services.invoke(id, &action);
            let mut state = display.model.borrow_mut();
            if state.panel == Panel::History {
              state.dismiss_bar();
            }
          }
          Action::Tray(address, method) => services.tray_action(&address, method),
          Action::Picker(command) => pickers.run(command),
          Action::Calendar(start) => calendar.fetch(start),
          Action::StopRecording => stop_recording.stop(),
          Action::Identify => recognition::identify(display, &services),
        }
      }
      display.draw(false);
      ControlFlow::Continue
    },
  );

  fn schedule_clock(refresh: Rc<dyn Fn()>) {
    let delta = SystemTime::now()
      .duration_since(SystemTime::UNIX_EPOCH)
      .unwrap_or_default();
    let wait = Duration::from_millis((60_000 - delta.as_millis() % 60_000) as u64);
    glib::timeout_add_local_once(wait, move || {
      refresh();
      schedule_clock(refresh);
    });
  }
  schedule_clock(refresh);
  for signal in [Signal::INT, Signal::TERM] {
    let shutdown = main_loop.clone();
    glib::unix_signal_add_local(signal.as_raw(), move || {
      shutdown.quit();
      ControlFlow::Break
    });
  }
  main_loop.run();
  media::shutdown();
  recorder.shutdown();
  let _ = router.send(Route::Stop);
  let _ = route_worker.join();
  display.failed.borrow_mut().take().map_or(Ok(()), Err)
}

async fn watch_tracks(
  updates: async_channel::Receiver<media::Track>,
  display: Rc<Display>,
  router: std::sync::mpsc::Sender<Route>,
) {
  let mut restore_attempted = false;
  let mut prefetched_song = String::new();
  while let Ok(next) = updates.recv().await {
    let mut state = display.model.borrow_mut();
    media::notify(&state.track, &next);
    if state.track == next {
      continue;
    }
    let previous_art = state.cover_url().to_owned();
    let queue_changed = state.track.queue_index != next.queue_index
      || !std::sync::Arc::ptr_eq(&state.track.queue_songs, &next.queue_songs);
    let track_changed = state.track.id != next.id;
    let resumed = !state.track.playing && next.playing;
    let lyric_metadata_loaded = !state.track.has_lyric_metadata() && next.has_lyric_metadata();
    if !restore_attempted && next.has_track() && !next.queue.is_empty() {
      restore_attempted = true;
      if state.playlist_epoch == 0 {
        let queue = next.queue.clone();
        let expected = queue.clone();
        let current = next.id.clone();
        background(
          &display,
          move || media::restore_playlist(&queue, &current),
          move |display, playlist| {
            let Some(playlist) = playlist else { return };
            let mut state = display.model.borrow_mut();
            if state.playlist_epoch == 0 && state.track.has_track() && state.track.queue == expected
            {
              let delay = if playlist.partial { 1 } else { 15 };
              state.set_playlist(Some(playlist));
              drop(state);
              display.refresh();
              watch_playlist(display, 0, delay);
            }
          },
        );
      }
    }
    if state.mic_route
      && (state.track.player_pid != next.player_pid
        || state.track.playing != next.playing
        || state.track.id != next.id)
    {
      let _ = router.send(Route::Update {
        enabled: true,
        revision: state.mic_revision,
      });
    }
    state.update_track(next);
    let expanded = state.panel == Panel::Music;
    let art_changed = previous_art != state.cover_url();
    let lyrics = (state.signed_in || state.wide_music())
      && (track_changed || lyric_metadata_loaded)
      && (state.track.has_lyric_metadata() || (expanded && state.music_tab == MusicTab::Lyrics));
    let upcoming = state.track.queue_index.saturating_add(1);
    if state.signed_in
      && state.track.playing
      && let Some(id) = state.track.queue.get(upcoming)
      && id != &prefetched_song
      && id != &state.track.id
      && let Some(song) = state.track.queue_songs.get(upcoming)
      && !song.artist.is_empty()
      && song.seconds > 0
    {
      prefetched_song.clone_from(id);
      let (id, title, artist, duration) = (
        id.clone(),
        song.title.clone(),
        song.artist.clone(),
        song.seconds,
      );
      thread::spawn(move || {
        let _ = media::lyrics(&id, &title, &artist, f64::from(duration));
      });
    }
    drop(state);
    if resumed {
      refresh_active(&display);
    }
    if lyrics {
      fetch_lyrics(&display);
    }
    if art_changed {
      fetch_art(&display);
    }
    if expanded && queue_changed {
      fetch_small_covers(&display);
    }
    display.refresh();
  }
}

fn watch_music_clock(display: &Rc<Display>) {
  if std::mem::replace(&mut display.model.borrow_mut().music_clock, true) {
    return;
  }
  music_clock_tick(display.clone(), None, None);
}

fn music_clock_tick(
  display: Rc<Display>,
  last_position: Option<u64>,
  last_lyric: Option<ui::LyricMarker>,
) {
  let mut state = display.model.borrow_mut();
  if state.panel != Panel::Music {
    state.music_clock = false;
    return;
  }
  let position = (state.track.elapsed() * 4.0) as u64;
  let playing = state.timeline_animating();
  let timeline_changed = playing && last_position != Some(position);
  let lyric = state.animated_lyric_marker();
  let lyrics_changed = state.lyrics_view() && last_lyric != lyric;
  drop(state);
  if timeline_changed || lyrics_changed {
    let mut desktop = display.desktop.borrow_mut();
    if timeline_changed {
      desktop.repaint_bar(ui::BarRegion::Timeline);
    }
    if lyrics_changed {
      desktop.repaint_bar(ui::LyricMarker::region(lyric, last_lyric));
    }
    drop(desktop);
    display.draw(false);
  }
  let delay = if playing && lyric.is_some() { 33 } else { 250 };
  glib::timeout_add_local_once(Duration::from_millis(delay), move || {
    music_clock_tick(display, Some(position), lyric);
  });
}

const AUDIO_SETTLE: Duration = Duration::from_millis(150);

/// Refreshes the sound tab now and after mixer events until it closes.
fn watch_audio(display: &Rc<Display>) {
  use gio::prelude::DataInputStreamExtManual;
  refresh_audio(display);
  if display.model.borrow().audio_events.is_some() {
    return;
  }
  // Retries repeat each second, so a failure is logged again only after a subscriber started.
  static FAILING: AtomicBool = AtomicBool::new(false);
  let (helper, lines) = match audio::AudioHelper::subscribe() {
    Ok(subscription) => {
      FAILING.store(false, Ordering::Relaxed);
      subscription
    }
    Err(error) => {
      if !FAILING.swap(true, Ordering::Relaxed) {
        eprintln!("Audio: pactl subscribe: {error}");
      }
      return rewatch_audio(display.clone());
    }
  };
  let pid = helper.pid();
  display.model.borrow_mut().audio_events = Some(helper);
  let display = display.clone();
  MainContext::default().spawn_local(async move {
    let last_event = Rc::new(Cell::new(None));
    while let Ok(Some(line)) = lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
      if audio::mixer_event(&line) && last_event.replace(Some(Instant::now())).is_none() {
        settle_audio(display.clone(), last_event.clone(), AUDIO_SETTLE);
      }
    }
    let mut state = display.model.borrow_mut();
    if state.audio_events.as_ref().map(audio::AudioHelper::pid) == Some(pid) {
      state.audio_events = None;
      drop(state);
      rewatch_audio(display);
    }
  });
}

/// Restarts a failed subscriber, refreshing each second meanwhile.
fn rewatch_audio(display: Rc<Display>) {
  glib::timeout_add_local_once(Duration::from_secs(1), move || {
    if display.model.borrow().sound_open() {
      watch_audio(&display);
    }
  });
}

/// Refreshes once mixer events and volume writes have been quiet for `AUDIO_SETTLE`, so a burst
/// such as a slider drag or a device appearing costs one refresh.
fn settle_audio(display: Rc<Display>, last_event: Rc<Cell<Option<Instant>>>, wait: Duration) {
  glib::timeout_add_local_once(wait, move || {
    let wait = if display.model.borrow().audio_setting {
      AUDIO_SETTLE
    } else {
      AUDIO_SETTLE.saturating_sub(last_event.get().map_or(AUDIO_SETTLE, |last| last.elapsed()))
    };
    if !wait.is_zero() {
      return settle_audio(display, last_event, wait);
    }
    last_event.set(None);
    if display.model.borrow().sound_open() {
      refresh_audio(&display);
    }
  });
}

fn queue_volume(display: &Rc<Display>, change: AudioChange) {
  let mut state = display.model.borrow_mut();
  state.audio_revision = state.audio_revision.wrapping_add(1);
  if let AudioChange::Slider(target, Some(value)) = change {
    state.apply_volume(target, Some(value), None);
  }
  match (state.audio_requests.back_mut(), change) {
    (Some(AudioChange::Slider(previous, Some(last))), AudioChange::Slider(target, Some(value)))
      if *previous == target =>
    {
      *last = value
    }
    (Some(AudioChange::OutputStep(last)), AudioChange::OutputStep(step))
      if last.signum() == step.signum() =>
    {
      *last = (*last + step).clamp(-100, 100)
    }
    _ => state.audio_requests.push_back(change),
  }
  drop(state);
  write_volume(display);
}

fn show_volume(display: &Rc<Display>, volume: audio::Volume) {
  let active = display
    .model
    .borrow_mut()
    .volume_feedback
    .replace((Instant::now(), volume));
  if active.is_some() {
    return;
  }
  let display = display.clone();
  glib::timeout_add_local(Duration::from_millis(100), move || {
    let mut state = display.model.borrow_mut();
    if state
      .volume_feedback
      .is_some_and(|(started, _)| started.elapsed() < Duration::from_millis(1100))
    {
      return ControlFlow::Continue;
    }
    state.volume_feedback = None;
    drop(state);
    display.refresh();
    ControlFlow::Break
  });
}

fn write_volume(display: &Rc<Display>) {
  let mut state = display.model.borrow_mut();
  if state.audio_setting {
    return;
  }
  let Some(change) = state.audio_requests.pop_front() else {
    return;
  };
  let target = change.target();
  let value = match change {
    AudioChange::Slider(_, value) => value,
    AudioChange::OutputStep(_) | AudioChange::UnmuteSend(_) => None,
  };
  let group = match target {
    Slider::Stream(id) | Slider::Music(id) => state
      .streams
      .iter()
      .find(|stream| stream.id == id)
      .map(|stream| (stream.members.clone(), !stream.volume.muted)),
    Slider::Device(_) | Slider::MusicLevel(..) => None,
  };
  state.audio_setting = true;
  drop(state);
  background(
    display,
    move || match (target, change) {
      (_, AudioChange::OutputStep(step)) => audio::step_output(step).map(Some),
      (Slider::Device(device), _) => audio::set(device, value).map(Some),
      (_, AudioChange::UnmuteSend(node)) => {
        audio::set_music(MusicChannel::Send, node, LevelChange::Unmute).map(Some)
      }
      (Slider::MusicLevel(channel, node), _) => {
        audio::set_music(channel, node, LevelChange::Slider(value)).map(Some)
      }
      (Slider::Stream(_) | Slider::Music(_), _) => {
        let Some((members, muted)) = group else {
          return Ok(None);
        };
        let mut result = Ok(());
        for member in members {
          let updated = audio::set_stream(member, value, muted);
          result = result.and(updated);
        }
        result.map(|()| None)
      }
    },
    move |display, result| {
      if let (AudioChange::OutputStep(_), Ok(Some(volume))) = (change, &result) {
        show_volume(&display, *volume);
      }
      let mut state = display.model.borrow_mut();
      state.audio_setting = false;
      match result {
        Ok(confirmed) => {
          state.audio_error = None;
          if !state
            .audio_requests
            .iter()
            .any(|request| request.target() == target)
            && (confirmed.is_some() || value.is_none())
          {
            state.apply_volume(target, value, confirmed);
          }
        }
        Err(error) => state.audio_error = Some(error.to_string()),
      }
      let pending = !state.audio_requests.is_empty();
      let failed = state.audio_error.is_some();
      drop(state);
      if pending {
        write_volume(&display);
      } else if failed {
        refresh_audio(&display);
      }
      display.refresh();
    },
  );
}

fn refresh_audio(display: &Rc<Display>) {
  let state = display.model.borrow();
  let music_mix = state.music_mix;
  let player = state.track.player_pid;
  if state.audio_setting {
    return;
  }
  let revision = state.audio_revision;
  drop(state);
  background(
    display,
    move || {
      let graph = music_mix.then(audio::graph).and_then(|graph| graph.ok());
      (
        audio::get(Device::Output).ok(),
        audio::get(Device::Input).ok(),
        audio::streams(player, graph.as_deref()),
        music_mix.then(|| graph.as_deref().map_or([None; 2], audio::music_levels)),
      )
    },
    move |display, (output, input, streams, music)| {
      let mut state = display.model.borrow_mut();
      if state.audio_revision != revision || state.track.player_pid != player {
        return;
      }
      let changed = state.output != output || state.input != input;
      state.output = output;
      state.input = input;
      let streams_changed = state.set_streams(streams);
      let music_changed = music.is_some_and(|levels| {
        let changed = state.music_levels != levels;
        state.music_levels = levels;
        changed
      });
      drop(state);
      if changed || streams_changed || music_changed {
        display.refresh();
      }
    },
  );
}

/// Runs `work` on a thread, then passes `owner` and its result to `done` on the main loop.
pub(crate) fn background<S: 'static, T: Send + 'static>(
  owner: &Rc<S>,
  work: impl FnOnce() -> T + Send + 'static,
  done: impl FnOnce(Rc<S>, T) + 'static,
) {
  let owner = owner.clone();
  let job = gio::spawn_blocking(work);
  MainContext::default().spawn_local(async move {
    if let Ok(value) = job.await {
      done(owner, value);
    }
  });
}

struct Display {
  desktop: RefCell<Desktop>,
  main_loop: MainLoop,
  failed: RefCell<Option<Box<dyn std::error::Error>>>,
  wants_write: Cell<bool>,
  search_timer: RefCell<Option<(Instant, glib::SourceId)>>,
  model: Rc<RefCell<Model>>,
  pinned: Vec<media::Playlist>,
}

impl Display {
  fn signed_out(&self, state: &mut Model) {
    state.signed_in = false;
    state.reconnect = false;
    state.library_loaded = None;
    state.set_playlist(None);
    state.playlist_bookmarks.clear();
    state.playlists = self.pinned.clone();
    state.small_covers.clear();
    state.large_cover = None;
    state.starting_song = None;
    state.search_query.clear();
    state.search_cursor = 0;
    state.search_edited();
    state.browser.invalidate();
    state.lyrics_id.clear();
    state.set_lyrics(Default::default());
    state.lyrics_status = None;
    state.invalidate_playlist_sync();
    media::control("pause", false);
  }

  fn refresh(self: &Rc<Self>) {
    self.draw(true);
  }

  fn update<T>(self: &Rc<Self>, change: impl FnOnce(&mut Model) -> T) -> T {
    let value = change(&mut self.model.borrow_mut());
    self.refresh();
    value
  }

  fn request<T: Send + 'static>(
    self: &Rc<Self>,
    work: impl FnOnce() -> Result<T> + Send + 'static,
    done: impl FnOnce(Rc<Self>, std::result::Result<T, String>) + 'static,
  ) {
    background(
      self,
      move || work().map_err(|error| error.to_string()),
      done,
    );
  }

  fn draw(self: &Rc<Self>, changed: bool) {
    let result = {
      let mut desktop = self.desktop.borrow_mut();
      if changed {
        desktop.redraw()
      } else {
        desktop.draw_pending()
      }
    };
    self.update_search_timer();
    match result {
      Ok(false) if !self.wants_write.replace(true) => {
        let display = self.clone();
        let fd = display.desktop.borrow().fd();
        glib::unix_fd_add_local(fd, IOCondition::OUT, move |_, _| {
          match display.desktop.borrow().flush() {
            Ok(false) => ControlFlow::Continue,
            result => {
              display.wants_write.set(false);
              if let Err(error) = result {
                display.fail(error);
              }
              ControlFlow::Break
            }
          }
        });
      }
      Err(error) => self.fail(error),
      _ => {}
    }
  }

  fn update_search_timer(self: &Rc<Self>) {
    let deadline = self.desktop.borrow().search_deadline();
    let mut timer = self.search_timer.borrow_mut();
    if timer.as_ref().map(|(scheduled, _)| *scheduled) == deadline {
      return;
    }
    if let Some((_, source)) = timer.take() {
      source.remove();
    }
    if let Some(deadline) = deadline {
      let display = self.clone();
      let delay = deadline.saturating_duration_since(Instant::now());
      let source = glib::timeout_add_local_once(delay.max(Duration::from_millis(1)), move || {
        display.search_timer.borrow_mut().take();
        display.desktop.borrow_mut().tick_search();
        let query = {
          let mut state = display.model.borrow_mut();
          state
            .search_pending
            .filter(|due| *due <= Instant::now())
            .map(|_| {
              state.search_pending = None;
              state.search_query.trim().to_owned()
            })
        };
        if let Some(query) = query {
          search_music(query, &display);
        }
        display.draw(false);
      });
      *timer = Some((deadline, source));
    }
  }

  fn fail(&self, error: Box<dyn std::error::Error>) {
    self.failed.borrow_mut().get_or_insert(error);
    self.main_loop.quit();
  }
}

fn fetch_lyrics(display: &Rc<Display>) {
  let mut state = display.model.borrow_mut();
  let song = state.track.id.clone();
  if song.is_empty() {
    state.lyrics_id.clear();
    state.set_lyrics(Default::default());
    state.lyrics_status = Some("Play a song to see lyrics".into());
    drop(state);
    display.refresh();
    return;
  }
  let with_metadata = state.track.has_lyric_metadata();
  if state.lyrics_id == song && (state.lyrics_metadata || !with_metadata) {
    return;
  }
  state.lyrics_id.clone_from(&song);
  state.lyrics_metadata = with_metadata;
  state.set_lyrics(Default::default());
  state.lyrics_status = Some("Loading lyrics…".into());
  if state.music_tab == MusicTab::Lyrics {
    state.reset_music_scroll();
  }
  let title = state.track.title.clone();
  let artist = state.track.artist.clone();
  let duration = state.track.duration;
  drop(state);
  let request = song.clone();
  display.request(
    move || media::lyrics(&request, &title, &artist, duration),
    move |display, result| {
      let mut state = display.model.borrow_mut();
      if state.lyrics_id != song || state.lyrics_metadata != with_metadata {
        return;
      }
      match result {
        Ok(Some(lyrics)) if !lyrics.lines.is_empty() => {
          state.lyrics_status = None;
          state.set_lyrics(lyrics);
        }
        Ok(Some(lyrics)) if lyrics.instrumental => {
          state.set_lyrics(lyrics);
          state.lyrics_status = Some("Instrumental".into());
        }
        Ok(_) => state.lyrics_status = Some("No lyrics available".into()),
        Err(_) => {
          state.lyrics_id.clear();
          state.lyrics_status = Some("Could not load lyrics".into());
        }
      }
      drop(state);
      display.refresh();
    },
  );
}

fn open_music(display: &Rc<Display>, sign_in: bool) {
  if display.model.borrow().sound_open() {
    watch_audio(display);
  }
  let use_cache = !sign_in && !display.model.borrow().library_checked;
  if use_cache && let Some(playlists) = media::cached_library() {
    display.update(|state| state.set_library(&display.pinned, playlists));
  }
  watch_music_clock(display);
  let load_gains = {
    let state = display.model.borrow();
    state.music_mix && state.music_levels.iter().any(Option::is_none)
  };
  if load_gains {
    refresh_audio(display);
  }
  fetch_art(display);
  fetch_small_covers(display);
  if display.model.borrow().signed_in {
    fetch_lyrics(display);
  }
  if !display.model.borrow().track.playing {
    refresh_active(display);
  }

  let mut state = display.model.borrow_mut();
  if state.library_refreshing
    || state.playlist_busy
    || (!sign_in
      && state
        .library_loaded
        .is_some_and(|loaded| loaded.elapsed() < Duration::from_secs(60)))
  {
    return;
  }
  state.library_refreshing = true;
  state.signing_in = sign_in.then_some(ui::SignInStage::Browser);
  if sign_in || !state.signed_in {
    state.playlist_error = None;
  }
  let revision = state.library_revision;
  drop(state);
  let progress = sign_in.then(|| {
    let (send, receive) = async_channel::bounded(1);
    let display = display.clone();
    MainContext::default().spawn_local(async move {
      if receive.recv().await.is_ok() {
        let mut state = display.model.borrow_mut();
        if state.library_revision == revision && state.signing_in.is_some() {
          state.signing_in = Some(ui::SignInStage::Library);
          drop(state);
          display.refresh();
        }
      }
    });
    send
  });
  display.request(
    move || {
      if let Some(progress) = progress {
        media::sign_in(|| {
          let _ = progress.try_send(());
        })
      } else {
        media::playlists()
      }
    },
    move |display, result| {
      let mut state = display.model.borrow_mut();
      if state.library_revision != revision {
        return;
      }
      state.library_refreshing = false;
      state.signing_in = None;
      state.library_checked |= result.is_ok();
      match result {
        Ok(media::Library::Connected(lists)) => {
          state.set_library(&display.pinned, lists);
          state.library_loaded = Some(Instant::now());
        }
        Ok(status) => {
          state.signed_in = false;
          state.reconnect = matches!(status, media::Library::Expired);
          state.library_loaded = None;
        }
        Err(error) if sign_in || !state.signed_in => state.playlist_error = Some(error),
        Err(_) => {}
      }
      drop(state);
      fetch_art(&display);
      fetch_small_covers(&display);
      if display.model.borrow().signed_in {
        fetch_lyrics(&display);
      }
      display.refresh();
    },
  );
}

fn search_music(query: String, display: &Rc<Display>) {
  let mut state = display.model.borrow_mut();
  if query.is_empty() || !state.wide_music() {
    return;
  }
  state.navigate(query.clone(), media::catalog::Source::Search(query));
  drop(state);
  fetch_small_covers(display);
  display.refresh();
}

fn fetch_art(display: &Rc<Display>) {
  let mut state = display.model.borrow_mut();
  let url = state.cover_url();
  if (!state.signed_in && !state.wide_music())
    || url.is_empty()
    || state
      .large_cover
      .as_ref()
      .is_some_and(|(cached, _)| cached == url)
  {
    return;
  }
  let url = url.to_owned();
  state.large_cover = Some((url.clone(), None));
  state.cover_accent = None;
  drop(state);
  background(
    display,
    move || (media::artwork(&url, 256), url),
    |display, (art, url)| {
      let mut state = display.model.borrow_mut();
      if let Some((cached, cover)) = &mut state.large_cover
        && *cached == url
        && cover.is_none()
      {
        let accent = art.as_ref().and_then(media::artwork_accent);
        *cover = art.and_then(ui::image);
        state.cover_accent = accent;
        drop(state);
        display.refresh();
      }
    },
  );
}

fn fetch_small_covers(display: &Rc<Display>) {
  let mut state = display.model.borrow_mut();
  if !state.wide_music() {
    return;
  }
  if let Some((source, token)) = state.catalog_request() {
    let revision = state.search_revision;
    display.request(
      move || media::catalog::load(&source, token.as_deref()),
      move |display, result| {
        let mut state = display.model.borrow_mut();
        if revision != state.search_revision {
          return;
        }
        state.browser.finish_load();
        match result {
          Ok(page) => {
            if state.browser.rows.is_empty() && state.browsing() {
              state.list_started = Some(Instant::now());
            }
            state.browser.append(page);
            if state.browser.rows.is_empty() {
              state.search_status = Some("No music found".into());
            }
          }
          Err(error) => state.search_status = Some(error),
        }
        drop(state);
        fetch_small_covers(&display);
        display.refresh();
      },
    );
  }
  let covers: Vec<_> = state
    .visible_cover_urls()
    .into_iter()
    .filter(|url| !url.is_empty())
    .map(str::to_owned)
    .collect();
  if state.small_covers.len() + covers.len() > 128 {
    state.small_covers.retain(|url, _| covers.contains(url));
  }
  for url in covers {
    if state.small_covers.contains_key(&url) {
      continue;
    }
    state.small_covers.insert(url.clone(), None);
    background(
      display,
      move || (media::artwork(&url, 64), url),
      |display, (art, url)| {
        let mut state = display.model.borrow_mut();
        if let Some(cover) = state.small_covers.get_mut(&url)
          && cover.is_none()
        {
          *cover = art.and_then(ui::image);
          if state.wide_music()
            && !state.lyrics_view()
            && state.visible_cover_urls().contains(&url.as_str())
          {
            drop(state);
            display
              .desktop
              .borrow_mut()
              .repaint_bar(ui::BarRegion::MusicList);
            display.draw(false);
          }
        }
      },
    );
  }
}

fn watch_playlist(display: Rc<Display>, epoch: u64, delay: u32) {
  glib::timeout_add_seconds_local_once(delay, move || {
    let state = display.model.borrow();
    if state.playlist_epoch != epoch {
      return;
    }
    // A paused queue that no panel shows catches up when playback resumes or the panel opens.
    let unseen = !state.track.playing
      && state.panel != Panel::Music
      && state
        .selected_playlist
        .as_ref()
        .is_some_and(|active| !active.partial);
    drop(state);
    if !unseen {
      refresh_active(&display);
    }
    watch_playlist(display, epoch, 15);
  });
}

fn refresh_active(display: &Rc<Display>) {
  let mut state = display.model.borrow_mut();
  if !state.signed_in || state.playlist_busy || state.playlist_syncing || !state.track.has_track() {
    return;
  }
  let Some(playlist) = state.selected_playlist.clone() else {
    return;
  };
  let queue = state.track.queue.clone();
  if playlist.partial && (queue.is_empty() || !playlist.songs.contains(&state.track.id)) {
    return;
  }
  let epoch = state.playlist_epoch;
  state.playlist_syncing = true;
  drop(state);
  display.request(
    move || media::refresh_playlist(playlist, queue),
    move |display, result| {
      let mut state = display.model.borrow_mut();
      if state.playlist_epoch != epoch {
        return;
      }
      state.playlist_syncing = false;
      if let Ok(playlist) = result {
        let changed = state.selected_playlist.as_ref().is_none_or(|old| {
          old.name != playlist.name
            || old.songs != playlist.songs
            || old.partial != playlist.partial
        });
        if changed {
          state.set_playlist(Some(playlist));
          drop(state);
          display.refresh();
        }
      }
    },
  );
}

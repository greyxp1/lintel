use std::collections::HashMap;

use gio::{
  Cancellable, DBusCallFlags, DBusNodeInfo,
  glib::{Variant, prelude::ToVariant, variant::ObjectPath},
};

use super::{
  Track,
  player::{Player, player},
};
use crate::Result;

const NAME: &str = "org.mpris.MediaPlayer2.ytmusicplayer";
const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const CLI: &str = "org.lintel.Player";
const XML: &str = r#"<node>
<interface name="org.mpris.MediaPlayer2">
<property name="Identity" type="s" access="read"/>
<property name="CanQuit" type="b" access="read"/>
<property name="CanRaise" type="b" access="read"/>
<property name="HasTrackList" type="b" access="read"/>
<property name="SupportedUriSchemes" type="as" access="read"/>
<property name="SupportedMimeTypes" type="as" access="read"/>
</interface>
<interface name="org.mpris.MediaPlayer2.Player">
<method name="Play"/><method name="Pause"/><method name="PlayPause"/>
<method name="Previous"/><method name="Next"/><method name="Stop"/>
<method name="Seek"><arg type="x" direction="in"/></method>
<method name="SetPosition"><arg type="o" direction="in"/><arg type="x" direction="in"/></method>
<signal name="Seeked"><arg type="x"/></signal>
<property name="PlaybackStatus" type="s" access="read"/>
<property name="Metadata" type="a{sv}" access="read"/>
<property name="Position" type="x" access="read"/>
<property name="Volume" type="d" access="readwrite"/>
<property name="LoopStatus" type="s" access="readwrite"/>
<property name="Shuffle" type="b" access="read"/>
<property name="Rate" type="d" access="read"/>
<property name="MinimumRate" type="d" access="read"/>
<property name="MaximumRate" type="d" access="read"/>
<property name="CanControl" type="b" access="read"/>
<property name="CanPlay" type="b" access="read"/>
<property name="CanPause" type="b" access="read"/>
<property name="CanGoNext" type="b" access="read"/>
<property name="CanGoPrevious" type="b" access="read"/>
<property name="CanSeek" type="b" access="read"/>
</interface>
<interface name="org.lintel.Player">
<method name="Window"><arg type="s" direction="in"/><arg type="s" direction="out"/></method>
<method name="Command"><arg type="as" direction="in"/><arg type="s" direction="out"/></method>
</interface></node>"#;

fn micros(seconds: f64) -> i64 {
  (seconds * 1e6) as i64
}

fn track_path(t: &Track) -> ObjectPath {
  if t.has_track() {
    ObjectPath::try_from(format!(
      "{PATH}/track/{}",
      t.id.replace('_', "_u").replace('-', "_h")
    ))
    .unwrap_or_else(|_| no_track())
  } else {
    no_track()
  }
}

fn no_track() -> ObjectPath {
  ObjectPath::try_from("/org/mpris/MediaPlayer2/TrackList/NoTrack").unwrap()
}

fn property(p: &Player, key: &str) -> Variant {
  let t = &p.track;
  match key {
    "Identity" => "Lintel".to_variant(),
    "CanQuit" | "CanRaise" | "HasTrackList" => false.to_variant(),
    "SupportedUriSchemes" | "SupportedMimeTypes" => Vec::<String>::new().to_variant(),
    "PlaybackStatus" => if t.playing {
      "Playing"
    } else if t.has_track() {
      "Paused"
    } else {
      "Stopped"
    }
    .to_variant(),
    "Metadata" => {
      let mut data = HashMap::from([("mpris:trackid", track_path(t).to_variant())]);
      if t.has_track() {
        data.extend([
          ("mpris:length", micros(t.duration).to_variant()),
          ("mpris:artUrl", t.art.to_variant()),
          ("xesam:title", t.title.to_variant()),
          ("xesam:artist", vec![&t.artist].to_variant()),
          (
            "xesam:url",
            format!("https://music.youtube.com/watch?v={}", t.id).to_variant(),
          ),
        ]);
      }
      data.to_variant()
    }
    "Position" => micros(t.elapsed()).to_variant(),
    "Rate" | "MaximumRate" | "MinimumRate" => 1f64.to_variant(),
    "Volume" => p.volume().to_variant(),
    "LoopStatus" => p.repeat().to_variant(),
    "Shuffle" => p.shuffled().to_variant(),
    "CanControl" => true.to_variant(),
    _ => t.has_track().to_variant(),
  }
}

pub fn register(changed: impl Fn(bool) + Clone + 'static) -> Result<()> {
  let bus = gio::bus_get_sync(gio::BusType::Session, None::<&Cancellable>)?;
  let node = DBusNodeInfo::for_xml(XML)?;
  for name in [ROOT, PLAYER, CLI] {
    let interface = node.lookup_interface(name).unwrap();
    let changed = changed.clone();
    bus
      .register_object(PATH, &interface)
      .method_call(move |_, _, _, _, method, args, invocation| {
        if method == "Window" {
          use super::WindowCommand::*;
          let reply = serde_json::from_str(&args.child_get::<String>(0))
            .map_err(Into::into)
            .and_then(|request| {
              let account = matches!(request, AccountChanged);
              let reset = matches!(request, Play(..) | Append(_));
              let response = player().window(request)?;
              if account || reset {
                changed(account);
              }
              Ok(response)
            });
          return respond(invocation, reply);
        }
        let mut p = player();
        match method {
          "Command" => {
            return respond(
              invocation,
              command(&mut p, &args.child_get::<Vec<String>>(0)),
            );
          }
          "Seek" => {
            let position = p.track.elapsed() + args.child_get::<i64>(0) as f64 / 1e6;
            p.seek(position);
          }
          "SetPosition" => {
            if args.child_get::<ObjectPath>(0) == track_path(&p.track) {
              p.seek(args.child_get::<i64>(1) as f64 / 1e6);
            }
          }
          _ => {
            let _ = p.command(match method {
              "Next" => "next",
              "Previous" => "prev",
              "PlayPause" => "toggle",
              "Play" => "play",
              _ => "pause",
            });
          }
        }
        invocation.return_value(None);
      })
      .property(|_, _, _, _, name| property(&player(), name))
      .set_property(|_, _, _, _, name, value| match name {
        "Volume" => value.get::<f64>().is_some_and(|level| {
          player().set_volume(level);
          true
        }),
        "LoopStatus" => value.str().is_some_and(|mode| player().set_repeat(mode)),
        _ => false,
      })
      .build()?;
  }
  // An older player can still own the bus name until it exits.
  gio::bus_own_name_on_connection(
    &bus,
    NAME,
    gio::BusNameOwnerFlags::NONE,
    |_, _| {},
    |_, name| eprintln!("Waiting for {name}"),
  );

  Ok(())
}

pub fn notify(old: &Track, new: &Track) {
  let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, None::<&Cancellable>) else {
    return;
  };
  let p = player();
  let changed: HashMap<_, _> = [
    "PlaybackStatus",
    "Metadata",
    "Volume",
    "LoopStatus",
    "Shuffle",
    "CanPlay",
    "CanPause",
    "CanSeek",
    "CanGoNext",
    "CanGoPrevious",
  ]
  .into_iter()
  .map(|k| (k, property(&p, k)))
  .collect();
  let _ = bus.emit_signal(
    None,
    PATH,
    "org.freedesktop.DBus.Properties",
    "PropertiesChanged",
    Some(&(PLAYER, changed, Vec::<String>::new()).to_variant()),
  );
  if old.id == new.id && (new.elapsed() - old.elapsed()).abs() > 0.1 {
    let _ = bus.emit_signal(
      None,
      PATH,
      PLAYER,
      "Seeked",
      Some(&(micros(new.elapsed()),).to_variant()),
    );
  }
}

fn respond(invocation: gio::DBusMethodInvocation, reply: Result<String>) {
  match reply {
    Ok(s) => invocation.return_value(Some(&(s,).to_variant())),
    Err(e) => invocation.return_dbus_error("org.lintel.Error", &e.to_string()),
  }
}

fn command(p: &mut Player, args: &[String]) -> Result<String> {
  let args: Vec<_> = args.iter().map(String::as_str).collect();
  match args.as_slice() {
    ["status", "--json"] => return Ok(p.status().to_string()),
    ["status"] => {
      return Ok(format!(
        "{}  {} - {}  {:.1}/{:.1} s  {:.0}%",
        p.status()["state"].as_str().unwrap(),
        p.track.artist,
        p.track.title,
        p.track.elapsed(),
        p.track.duration,
        p.volume() * 100.
      ));
    }
    ["volume" | "seek", amount] => {
      let mut n = amount.parse::<f64>()?;
      if !n.is_finite() {
        return Err("Expected a finite number".into());
      }
      let volume = args[0] == "volume";
      if amount.starts_with(['+', '-']) {
        n += if volume {
          p.volume() * 100.
        } else {
          p.track.elapsed()
        };
      }
      if volume {
        p.set_volume(n / 100.);
      } else {
        p.seek(n);
      }
    }
    [cmd] => p.command(cmd)?,
    _ => return Err("See lintel player --help".into()),
  }
  Ok(String::new())
}

pub fn player_cli(args: Vec<String>) -> Result<()> {
  match args.first().map(String::as_str) {
    None | Some("help" | "-h" | "--help") => {
      println!(
        "Usage: lintel player status [--json]
       lintel player play|pause|toggle|prev|next
       lintel player seek SECONDS
       lintel player volume PERCENT
       lintel player login|logout|version

Prefix a value with + or - for a relative change."
      );
      return Ok(());
    }
    Some("login" | "logout") => return super::cli(args),
    Some("version") => {
      println!("{}", env!("CARGO_PKG_VERSION"));
      return Ok(());
    }
    _ => {}
  }
  let bus = gio::bus_get_sync(gio::BusType::Session, None::<&Cancellable>)?;
  let reply = bus.call_sync(
    Some("org.lintel.Shell"),
    PATH,
    CLI,
    "Command",
    Some(&(args,).to_variant()),
    None,
    DBusCallFlags::NO_AUTO_START,
    1500,
    None::<&Cancellable>,
  )?;
  let text = reply.child_get::<String>(0);
  if !text.is_empty() {
    println!("{text}");
  }
  Ok(())
}

pub async fn window_call(
  bus: &gio::DBusConnection,
  request: super::WindowCommand,
) -> Result<String> {
  let reply = bus
    .call_future(
      Some("org.lintel.Shell"),
      PATH,
      CLI,
      "Window",
      Some(&(serde_json::to_string(&request)?,).to_variant()),
      None,
      DBusCallFlags::NO_AUTO_START,
      3000,
    )
    .await?;
  Ok(reply.child_get(0))
}

pub fn watch_player(
  bus: &gio::DBusConnection,
  changed: impl Fn() + 'static,
) -> gio::SignalSubscription {
  bus.subscribe_to_signal(
    Some("org.lintel.Shell"),
    Some("org.freedesktop.DBus.Properties"),
    Some("PropertiesChanged"),
    Some(PATH),
    Some(PLAYER),
    gio::DBusSignalFlags::NONE,
    move |_| changed(),
  )
}

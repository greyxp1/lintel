use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use gio::glib::{self, FileSetContentsFlags, file_set_contents_full};
use serde::{Serialize, de::DeserializeOwned};

fn path(name: &str) -> PathBuf {
  glib::user_state_dir().join("lintel").join(name)
}

pub fn read<T: DeserializeOwned>(path: impl AsRef<Path>) -> Option<T> {
  serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub fn load<T: DeserializeOwned>(name: &str) -> Option<T> {
  read(path(name))
}

pub fn write(name: &str, value: &impl Serialize) -> io::Result<()> {
  let path = path(name);
  std::fs::create_dir_all(path.parent().unwrap())?;
  file_set_contents_full(
    &path,
    &serde_json::to_vec(value)?,
    FileSetContentsFlags::CONSISTENT,
    0o600,
  )
  .map_err(io::Error::other)
}

/// Inbox snapshots may replace older files with more permissive modes.
pub fn save_private(name: &str, value: &impl Serialize) -> bool {
  let path = path(name);
  if let Err(error) = write(name, value)
    .and_then(|()| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)))
  {
    eprintln!("Save {}: {error}", path.display());
    return false;
  }
  true
}

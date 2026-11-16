//! What the shell keeps of how it was last used, in
//! `$XDG_STATE_HOME/meridian`: history, and how a tool was last left. It
//! changes too often to be settings, whose every write keeps the version
//! before it.

use std::{fs, path::PathBuf};

use serde_json::Value;

fn path(name: &str) -> PathBuf {
    glib::user_state_dir().join("meridian").join(name)
}

/// What is kept in `name`; null where nothing is, or what is cannot be read.
pub fn read(name: &str) -> Value {
    fs::read_to_string(path(name))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

/// Replaces what is kept in `name` at once, so a reader never sees half of
/// it.
pub fn write(name: &str, kept: &Value) {
    let path = path(name);
    let written = path.with_extension("new");
    let replaced = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&written, kept.to_string()))
        .and_then(|()| fs::rename(&written, &path));
    if let Err(error) = replaced {
        tracing::warn!("{} was not written: {error}", path.display());
    }
}

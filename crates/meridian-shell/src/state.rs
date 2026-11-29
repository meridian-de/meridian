//! What the shell keeps of how it was last used, in
//! `$XDG_STATE_HOME/meridian`: history, and how a tool was last left. It
//! changes too often to be settings, whose every write keeps the version
//! before it.

use std::{fs, path::PathBuf};

use meridian_files::{WriteOptions, write_whole};
use serde_json::Value;

fn path(name: &str) -> PathBuf {
    meridian_dirs::state_home().join("meridian").join(name)
}

/// What is kept in `name`; null where nothing is, or what is cannot be read.
pub fn read(name: &str) -> Value {
    fs::read_to_string(path(name))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

/// Replaces what is kept in `name`.
pub fn write(name: &str, kept: &Value) {
    let path = path(name);
    if let Err(error) = write_whole(&path, kept.to_string().as_bytes(), WriteOptions::PRIVATE) {
        tracing::warn!("{} was not written: {error}", path.display());
    }
}

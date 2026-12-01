//! What the shell keeps of how it was last used, in
//! `$XDG_STATE_HOME/meridian`: history, and how a tool was last left. It
//! changes too often to be settings, whose every write keeps the version
//! before it.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    fs, io,
    path::{Path, PathBuf},
};

use meridian_files::{WriteOptions, write_whole};
use serde::{Serialize, de::DeserializeOwned};

fn path(name: &str) -> PathBuf {
    meridian_dirs::state_home().join("meridian").join(name)
}

fn read_from_path<T: DeserializeOwned + Default>(path: &Path) -> T {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return T::default(),
        Err(error) => {
            tracing::warn!("{} could not be read: {error}", path.display());
            return T::default();
        }
    };
    match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!("{} could not be parsed: {error}", path.display());
            T::default()
        }
    }
}

/// Reads and deserializes `name` off the UI main loop. Missing files return
/// `T::default()`; I/O and JSON parse failures are logged and return
/// `T::default()`.
pub async fn read<T>(name: &'static str) -> T
where
    T: DeserializeOwned + Default + Send + 'static,
{
    let path = path(name);
    let fallback_path = path.clone();
    if let Ok(value) = meridian_loop::off_thread(move || read_from_path::<T>(&path)).await {
        value
    } else {
        tracing::warn!("reading {} panicked", fallback_path.display());
        T::default()
    }
}

thread_local! {
    static PENDING_WRITES: RefCell<VecDeque<(PathBuf, Vec<u8>)>> = const { RefCell::new(VecDeque::new()) };
    static WRITING: Cell<bool> = const { Cell::new(false) };
}

/// Replaces what is kept in `name` off the UI main loop, preserving write order.
pub fn write<T: Serialize>(name: &str, kept: &T) {
    let path = path(name);
    let bytes = match serde_json::to_vec(kept) {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!("{} could not be serialized: {error}", path.display());
            return;
        }
    };
    PENDING_WRITES.with(|queue| queue.borrow_mut().push_back((path, bytes)));
    if WRITING.with(|writing| writing.replace(true)) {
        return;
    }
    meridian_loop::spawn(async {
        loop {
            let next = PENDING_WRITES.with(|queue| queue.borrow_mut().pop_front());
            let Some((path, bytes)) = next else {
                break;
            };
            let target = path.clone();
            let written = meridian_loop::off_thread(move || {
                write_whole(&path, &bytes, WriteOptions::PRIVATE)
            })
            .await;
            match written {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    tracing::warn!("{} was not written: {error}", target.display());
                }
                Err(_) => {
                    tracing::warn!("writing {} panicked", target.display());
                }
            }
        }
        WRITING.with(|writing| writing.set(false));
    });
}

#[cfg(test)]
mod tests {
    use super::read_from_path;
    use serde::Deserialize;

    #[derive(Debug, Default, PartialEq, Eq, Deserialize)]
    struct Sample {
        #[serde(default)]
        count: u32,
    }

    #[test]
    fn missing_file_returns_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        let loaded: Sample = read_from_path(&dir.path().join("absent.json"));
        assert_eq!(loaded, Sample::default());
    }

    #[test]
    fn corrupt_json_returns_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("corrupt.json");
        std::fs::write(&path, "{not valid json").expect("write");
        let loaded: Sample = read_from_path(&path);
        assert_eq!(loaded, Sample::default());
    }

    #[test]
    fn valid_json_deserializes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("ok.json");
        std::fs::write(&path, r#"{"count":7}"#).expect("write");
        let loaded: Sample = read_from_path(&path);
        assert_eq!(loaded, Sample { count: 7 });
    }
}

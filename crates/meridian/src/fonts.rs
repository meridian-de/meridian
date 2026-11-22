//! Fonts clients draw text in: each file opened only from the session's
//! font directories and read away from the loop, one face kept for all who
//! ask for the same file, face and coordinates. Faces of the text Meridian
//! sets itself share the bytes its typesetter read.

use std::{
    collections::HashMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    thread,
};

use calloop::{LoopHandle, channel};
use meridian_text::Blob;
use skrifa::{FontRef, MetadataProvider, raw::ReadError};

pub use crate::render::face::Face;
use crate::state::State;

/// The largest font file read: well past any font shipped, short of a file
/// that only takes memory.
const MOST_BYTES: u64 = 256 << 20;

/// What a face is asked for by: its file, its index in it, and its
/// normalized coordinate on each axis from the first, as 2.14 fixed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Asked {
    pub path: PathBuf,
    pub index: u32,
    pub coords: Vec<i16>,
}

/// A face opened, or why it could not be.
pub type Opened = Result<Arc<Face>, OpenError>;

/// Why a face was not opened.
#[derive(Debug, Clone, thiserror::Error)]
pub enum OpenError {
    #[error("{path}: {source}")]
    Unread {
        path: PathBuf,
        #[source]
        source: Arc<std::io::Error>,
    },
    #[error("{0} is not an absolute path")]
    NotAbsolute(PathBuf),
    #[error("{0} is in none of the font directories")]
    Outside(PathBuf),
    #[error("{0} is not a file")]
    NotFile(PathBuf),
    #[error("{0} is larger than {MOST_BYTES} bytes")]
    TooLarge(PathBuf),
    #[error("{path}: no face {index}: {source}")]
    NoFace {
        path: PathBuf,
        index: u32,
        #[source]
        source: ReadError,
    },
    #[error("{path}: {coords} coordinates for {axes} axes")]
    Axes {
        path: PathBuf,
        coords: usize,
        axes: usize,
    },
}

/// What is done once a face is open, on the loop.
pub type Then = Box<dyn FnOnce(&mut State, Opened)>;

struct Read {
    path: PathBuf,
    file: Result<(PathBuf, Arc<Vec<u8>>), OpenError>,
}

/// The font files and faces open, and where they may be read from.
pub struct Fonts {
    directories: Arc<[PathBuf]>,
    files: HashMap<PathBuf, Weak<Vec<u8>>>,
    faces: HashMap<Asked, Weak<Face>>,
    waiting: HashMap<PathBuf, Vec<(Asked, Then)>>,
    reads: channel::Sender<Read>,
}

impl std::fmt::Debug for Fonts {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Fonts")
            .field("directories", &self.directories)
            .field("faces", &self.faces.len())
            .finish_non_exhaustive()
    }
}

impl Fonts {
    /// Reads fonts from `directories`, telling what it read on `handle`'s
    /// loop.
    ///
    /// # Errors
    /// When the loop takes no channel.
    pub fn new(
        handle: &LoopHandle<'static, State>,
        directories: &[PathBuf],
    ) -> Result<Self, calloop::error::Error> {
        let (reads, read) = channel::channel::<Read>();
        handle
            .insert_source(read, |event, (), state| {
                if let channel::Event::Msg(read) = event {
                    for (asked, then) in state.fonts.waiting.remove(&read.path).unwrap_or_default()
                    {
                        let opened = state.fonts.face(asked, read.file.clone());
                        then(state, opened);
                    }
                }
            })
            .map_err(|error| error.error)?;
        Ok(Self {
            // As named, and as they resolve, for a client may name a file
            // either way.
            directories: directories
                .iter()
                .cloned()
                .chain(
                    directories
                        .iter()
                        .filter_map(|directory| fs::canonicalize(directory).ok()),
                )
                .collect(),
            files: HashMap::new(),
            faces: HashMap::new(),
            waiting: HashMap::new(),
            reads,
        })
    }

    /// The face asked for, when it is open already.
    pub fn open(&self, asked: &Asked) -> Option<Arc<Face>> {
        self.faces.get(asked).and_then(Weak::upgrade)
    }

    /// Reads the face asked for, on its own thread, and gives it to `then`
    /// on the loop once read.
    ///
    /// # Errors
    /// When no thread can be started to read it.
    pub fn read(&mut self, asked: Asked, then: Then) -> std::io::Result<()> {
        let path = asked.path.clone();
        if let Some(waiting) = self.waiting.get_mut(&path) {
            waiting.push((asked, then));
            return Ok(());
        }
        let directories = Arc::clone(&self.directories);
        let reads = self.reads.clone();
        let reading = path.clone();
        thread::Builder::new()
            .name("font".to_owned())
            .spawn(move || {
                let file = read(&reading, &directories);
                let _ = reads.send(Read {
                    path: reading,
                    file,
                });
            })?;
        self.waiting.insert(path, vec![(asked, then)]);
        Ok(())
    }

    fn face(&mut self, asked: Asked, file: Result<(PathBuf, Arc<Vec<u8>>), OpenError>) -> Opened {
        let (path, data) = file?;
        self.faces.retain(|_, face| face.strong_count() > 0);
        self.files.retain(|_, file| file.strong_count() > 0);
        let canonical = Asked {
            path: path.clone(),
            ..asked.clone()
        };
        if let Some(face) = self.open(&canonical) {
            self.faces.insert(asked, Arc::downgrade(&face));
            return Ok(face);
        }
        let data = if let Some(kept) = self.files.get(&path).and_then(Weak::upgrade) {
            kept
        } else {
            self.files.insert(path, Arc::downgrade(&data));
            data
        };
        let font = FontRef::from_index(&data, asked.index).map_err(|source| OpenError::NoFace {
            path: asked.path.clone(),
            index: asked.index,
            source,
        })?;
        let axes = font.axes().len();
        if asked.coords.len() > axes {
            return Err(OpenError::Axes {
                path: asked.path.clone(),
                coords: asked.coords.len(),
                axes,
            });
        }
        let face = Arc::new(Face::checked(Blob::new(data), asked.index, &asked.coords));
        self.faces.insert(canonical, Arc::downgrade(&face));
        self.faces.insert(asked, Arc::downgrade(&face));
        Ok(face)
    }
}

fn read(path: &Path, directories: &[PathBuf]) -> Result<(PathBuf, Arc<Vec<u8>>), OpenError> {
    let failed = |source| OpenError::Unread {
        path: path.to_owned(),
        source: Arc::new(source),
    };
    if !path.is_absolute() {
        return Err(OpenError::NotAbsolute(path.to_owned()));
    }
    let climbs = path
        .components()
        .any(|component| component == std::path::Component::ParentDir);
    let within = directories
        .iter()
        .any(|directory| path.starts_with(directory));
    let registered = meridian_text::registered_font_files()
        .iter()
        .any(|file| file == path);
    if climbs || !(within || registered) {
        return Err(OpenError::Outside(path.to_owned()));
    }
    let canonical = fs::canonicalize(path).map_err(failed)?;
    let metadata = fs::metadata(&canonical).map_err(failed)?;
    if !metadata.is_file() {
        return Err(OpenError::NotFile(path.to_owned()));
    }
    if metadata.len() > MOST_BYTES {
        return Err(OpenError::TooLarge(path.to_owned()));
    }
    let data = fs::read(&canonical).map_err(failed)?;
    Ok((canonical, Arc::new(data)))
}

/// Where the session's fonts are: `~/.fonts`, `fonts` in each of the XDG
/// data directories, as `environment` sets them over the process', and the
/// folders fontconfig is configured with.
pub fn session_directories(environment: &[(OsString, OsString)]) -> Vec<PathBuf> {
    let mut found = directories(environment);
    found.extend(configured_directories());
    found
}

fn configured_directories() -> Vec<PathBuf> {
    #[expect(unsafe_code, reason = "fontconfig is read through its C library")]
    // SAFETY: FcInitLoadConfig takes nothing and returns a configuration of
    // its caller's or null, which `directories_in` takes over.
    let config = unsafe { fontconfig_sys::FcInitLoadConfig() };
    directories_in(config)
}

#[expect(unsafe_code, reason = "fontconfig is read through its C library")]
fn directories_in(config: *mut fontconfig_sys::FcConfig) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStrExt;

    let mut found = Vec::new();
    if config.is_null() {
        return found;
    }
    // SAFETY: `config` is a live configuration this function owns. The list
    // and the strings it gives live until FcStrListDone, and each string is
    // copied before then; the configuration is destroyed last, once.
    unsafe {
        let list = fontconfig_sys::FcConfigGetFontDirs(config);
        if !list.is_null() {
            loop {
                let directory = fontconfig_sys::FcStrListNext(list);
                if directory.is_null() {
                    break;
                }
                let bytes = std::ffi::CStr::from_ptr(directory.cast()).to_bytes();
                found.push(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)));
            }
            fontconfig_sys::FcStrListDone(list);
        }
        fontconfig_sys::FcConfigDestroy(config);
    }
    found
}

/// Where the session's fonts are as its environment names them: `~/.fonts`,
/// and `fonts` in each of the XDG data directories, as `environment` sets
/// them over the process'.
pub fn directories(environment: &[(OsString, OsString)]) -> Vec<PathBuf> {
    let variable = |name: &str| {
        environment
            .iter()
            .rev()
            .find(|(set, _)| set == name)
            .map(|(_, value)| value.clone())
            .or_else(|| std::env::var_os(name))
            .filter(|value| !value.is_empty())
    };
    let home = variable("HOME").map(PathBuf::from);
    let data_home = variable("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| home.as_ref().map(|home| home.join(".local/share")));
    let data_dirs =
        variable("XDG_DATA_DIRS").unwrap_or_else(|| OsString::from("/usr/local/share:/usr/share"));
    home.map(|home| home.join(".fonts"))
        .into_iter()
        .chain(data_home.map(|data| data.join("fonts")))
        .chain(
            std::env::split_paths(&data_dirs)
                .filter(|path| path.is_absolute())
                .map(|path| path.join("fonts")),
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|&(name, value)| (name.into(), value.into()))
            .collect()
    }

    #[test]
    fn the_session_sets_where_fonts_are() {
        let found = directories(&environment(&[
            ("HOME", "/home/someone"),
            ("XDG_DATA_HOME", "/data"),
            ("XDG_DATA_DIRS", "/one:relative:/two"),
        ]));
        assert_eq!(
            found,
            [
                "/home/someone/.fonts",
                "/data/fonts",
                "/one/fonts",
                "/two/fonts"
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn a_relative_data_home_is_passed_over() {
        let found = directories(&environment(&[
            ("HOME", "/home/someone"),
            ("XDG_DATA_HOME", "data"),
            ("XDG_DATA_DIRS", "/usr/share"),
        ]));
        assert_eq!(
            found,
            [
                "/home/someone/.fonts",
                "/home/someone/.local/share/fonts",
                "/usr/share/fonts"
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    #[expect(unsafe_code, reason = "fontconfig is read through its C library")]
    fn a_folder_a_fontconfig_file_adds_is_a_font_directory() {
        let root = tempfile::tempdir().expect("a directory for the configuration");
        let file = root.path().join("fonts.conf");
        fs::write(
            &file,
            "<?xml version=\"1.0\"?>\n<fontconfig><dir>/opt/meridian-fonts</dir></fontconfig>\n",
        )
        .expect("the configuration written");
        let file = std::ffi::CString::new(file.into_os_string().into_encoded_bytes())
            .expect("a path without a nul");
        // SAFETY: a configuration made here and handed to `directories_in`,
        // which destroys it; the path lives through the call reading it.
        let config = unsafe {
            let config = fontconfig_sys::FcConfigCreate();
            assert_eq!(
                fontconfig_sys::FcConfigParseAndLoad(config, file.as_ptr().cast(), 1),
                1
            );
            config
        };
        assert!(directories_in(config).contains(&PathBuf::from("/opt/meridian-fonts")));
    }

    #[test]
    fn only_files_in_the_font_directories_are_read() {
        let root = std::env::temp_dir().join(format!("meridian-fonts-{}", std::process::id()));
        let fonts = root.join("fonts");
        let elsewhere = root.join("elsewhere");
        fs::create_dir_all(&fonts).expect("the font directory");
        fs::create_dir_all(&elsewhere).expect("a directory outside");
        fs::write(fonts.join("in.ttf"), b"font").expect("a file in it");
        fs::write(root.join("out.ttf"), b"font").expect("a file outside");
        fs::write(elsewhere.join("linked.otf"), b"linked").expect("a file linked in");
        std::os::unix::fs::symlink(&elsewhere, fonts.join("linked"))
            .expect("a directory linked into it");
        let directories = [fs::canonicalize(&fonts).expect("its canonical path")];

        let (path, data) = read(&fonts.join("in.ttf"), &directories).expect("the file in it");
        assert_eq!(
            (path, data.as_slice()),
            (directories[0].join("in.ttf"), &b"font"[..])
        );
        let (path, data) =
            read(&fonts.join("linked/linked.otf"), &directories).expect("the file linked in");
        assert_eq!(
            (path, data.as_slice()),
            (
                fs::canonicalize(elsewhere.join("linked.otf")).expect("its canonical path"),
                &b"linked"[..]
            )
        );
        for refused in [
            root.join("out.ttf"),
            elsewhere.join("linked.otf"),
            fonts.join("../out.ttf"),
            fonts.join("linked/../../out.ttf"),
            fonts.clone(),
            PathBuf::from("fonts/in.ttf"),
        ] {
            assert!(
                read(&refused, &directories).is_err(),
                "{} was read",
                refused.display()
            );
        }
        fs::remove_dir_all(&root).expect("the files removed");
    }

    #[test]
    fn a_font_file_registered_for_the_compositor_s_own_text_is_read_wherever_it_is() {
        let root =
            std::env::temp_dir().join(format!("meridian-registered-fonts-{}", std::process::id()));
        fs::create_dir_all(&root).expect("a directory outside the font directories");
        let registered = fs::canonicalize(&root)
            .expect("its canonical path")
            .join("registered.ttf");
        fs::write(&registered, b"font").expect("a file in it");
        fs::write(root.join("beside.ttf"), b"font").expect("another file in it");
        meridian_text::register_font_file(&registered).expect("the file registered");

        let (path, data) = read(&registered, &[]).expect("the file registered");
        assert_eq!((path, data.as_slice()), (registered.clone(), &b"font"[..]));
        assert!(read(&root.join("beside.ttf"), &[]).is_err());
        fs::remove_dir_all(&root).expect("the files removed");
    }
}

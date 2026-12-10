//! Screenshots: of a part of a display dragged out, of a window alone with
//! its shadow, or of a whole display, taken of the displays as they were the
//! moment the tool opened, frozen under it, with the pointer or without,
//! and painted on there before they are taken. A shot is copied and saved,
//! or either, and a notification of a shot saved opens it or shows it in
//! its folder. The tool records what it would take as well, until the
//! recording is stopped.

mod bars;
mod marks;
mod recording;
mod tool;

use meridian_locale::tr;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    future::Future,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use futures_util::StreamExt;
use meridian_config::groups;
use meridian_files::user;
use meridian_toolkit::{
    Pixels, PngError, Sender,
    surface::{Output, Running},
};
use serde::{Deserialize, Serialize};
use zbus::zvariant;

pub use self::recording::Following;
use self::{
    recording::Recording,
    tool::{Message, Mode, Shots},
};
use crate::{
    apps, config, notify, sounds, state,
    wayland::{self, Wayland},
};

const FILE_MANAGER: &str = "org.freedesktop.FileManager1";
const FILE_MANAGER_PATH: &str = "/org/freedesktop/FileManager1";
const SHOW_IN_FILES: &str = "show-in-files";
const ACTION: &str = "screenshot";
const SCREEN_ACTION: &str = "screenshot-screen";
const WINDOW_ACTION: &str = "screenshot-window";
const RECORD_ACTION: &str = "record-screen";
const LAST_LEFT: &str = "screenshot.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keep {
    Both,
    Copy,
    Save,
}

impl Keep {
    fn copies(self) -> bool {
        self != Self::Save
    }

    fn saves(self) -> bool {
        self != Self::Copy
    }
}

type Selections = HashMap<String, (i32, i32, i32, i32)>;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct LastLeft {
    #[serde(default)]
    video: bool,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    selections: HashMap<String, [i32; 4]>,
}

#[derive(Debug, Deserialize)]
struct WindowShotReply {
    ok: bool,
    error: Option<String>,
    frame: Option<[i32; 4]>,
}

pub struct Screenshots {
    wayland: Rc<Wayland>,
    application: crate::actions::Actions,
    shots: RefCell<Option<Running<Shots>>>,
    sender: RefCell<Option<Sender<Message>>>,
    told: RefCell<HashMap<u32, PathBuf>>,
    heard: RefCell<Option<meridian_loop::Task>>,
    recording: RefCell<Option<Recording>>,
    starting_recording: Cell<bool>,
    recording_followers: RefCell<Vec<(u64, Follower)>>,
    next_follower: Cell<u64>,
    dock_reach: RefCell<Option<(String, i32)>>,
    bars: RefCell<HashMap<String, i32>>,
    last_left: RefCell<LastLeft>,
    last_left_dirty: Cell<bool>,
}

type Follower = Rc<dyn Fn(bool)>;

impl Screenshots {
    /// The dock's plate shows `reach` up from the bottom of the display
    /// named in it, or not at all.
    pub fn dock_shows(&self, reach: Option<(String, i32)>) {
        self.dock_reach.replace(reach);
    }

    /// The bars along the tops of the displays are as tall as `bars` says,
    /// by the displays' names.
    pub fn bars_show(&self, bars: HashMap<String, i32>) {
        self.bars.replace(bars);
    }

    fn dock_top(&self, output: &Output) -> Option<i32> {
        let reach = self.dock_reach.borrow();
        let (on, reach) = reach.as_ref()?;
        (*on == output.name).then(|| output.height - reach)
    }

    fn bar_height(&self, output: &str) -> i32 {
        self.bars.borrow().get(output).copied().unwrap_or(0)
    }

    fn windows(&self) -> Vec<wayland::Window> {
        self.wayland.windows()
    }

    pub fn new(
        display: &meridian_toolkit::Display,
        wayland: &Rc<Wayland>,
        application: &crate::actions::Actions,
    ) -> Rc<Self> {
        let screenshots = Rc::new(Self {
            wayland: Rc::clone(wayland),
            application: application.clone(),
            shots: RefCell::default(),
            sender: RefCell::default(),
            told: RefCell::default(),
            heard: RefCell::default(),
            recording: RefCell::default(),
            starting_recording: Cell::new(false),
            recording_followers: RefCell::default(),
            next_follower: Cell::new(0),
            dock_reach: RefCell::default(),
            bars: RefCell::default(),
            last_left: RefCell::default(),
            last_left_dirty: Cell::new(false),
        });
        let weak = Rc::downgrade(&screenshots);
        meridian_loop::spawn(async move {
            let loaded: LastLeft = state::read(LAST_LEFT).await;
            if let Some(screenshots) = weak.upgrade()
                && !screenshots.last_left_dirty.get()
            {
                screenshots.last_left.replace(loaded);
            }
        });
        let weak = Rc::downgrade(&screenshots);
        let shots = Running::new(display, |sender| Shots::new(weak, display, sender));
        screenshots.sender.replace(Some(shots.sender()));
        screenshots.shots.replace(Some(shots));
        for (name, message) in [
            (ACTION, Message::Open(None)),
            (SCREEN_ACTION, Message::Shoot { window: false }),
            (WINDOW_ACTION, Message::Shoot { window: true }),
            (RECORD_ACTION, Message::RecordScreen),
        ] {
            let weak = Rc::downgrade(&screenshots);
            application.add(name, None, move |_| {
                if let Some(screenshots) = weak.upgrade() {
                    screenshots.tell(message.clone());
                }
            });
        }
        screenshots
    }

    fn tell(&self, message: Message) {
        if let Some(sender) = self.sender.borrow().as_ref() {
            sender.send(message);
        }
    }

    fn shoot_window(self: &Rc<Self>) {
        let (weak, wayland) = (Rc::downgrade(self), Rc::clone(&self.wayland));
        meridian_loop::spawn(async move {
            wayland.caught_up().await;
            wayland.caught_up().await;
            let Some(screenshots) = weak.upgrade() else {
                return;
            };
            let focused = screenshots
                .wayland
                .windows()
                .into_iter()
                .find(|window| window.activated && !window.minimized)
                .and_then(|window| window.frame);
            if let Some(frame) = focused {
                screenshots.keep_window((frame.x + frame.width / 2, frame.y + frame.height / 2));
            }
        });
    }

    fn keep_window(self: &Rc<Self>, point: (i32, i32)) {
        sounds::play("screen-capture");
        let (weak, folder, small) = (Rc::downgrade(self), Self::folder(), Self::small());
        meridian_loop::spawn(async move {
            let written = match picture_window(point, &folder, small).await {
                Ok((written, _)) => written,
                Err(error) => {
                    tracing::warn!("no screenshot: {error}");
                    return;
                }
            };
            if let Some(screenshots) = weak.upgrade() {
                screenshots.put_away(written, Keep::Both).await;
            }
        });
    }

    fn picture_window(
        point: (i32, i32),
    ) -> impl Future<Output = Result<(Written, Pixels, [i32; 4]), ShotError>> + use<> {
        let (folder, small) = (Self::folder(), Self::small());
        async move {
            let (written, frame) = picture_window(point, &folder, small).await?;
            let png = written.png.clone();
            let shown = written.part.display().to_string();
            let decoded = meridian_loop::off_thread(move || Pixels::from_png(&png)).await;
            match decoded {
                Ok(Ok(pixels)) => Ok((written, pixels, frame)),
                Ok(Err(error)) => {
                    written.discard();
                    Err(ShotError::Unreadable { shown, error })
                }
                Err(_) => {
                    written.discard();
                    Err(ShotError::DecodePanicked { shown })
                }
            }
        }
    }

    fn persist_left(&self, update: impl FnOnce(&mut LastLeft)) {
        self.last_left_dirty.set(true);
        let snapshot = {
            let mut left = self.last_left.borrow_mut();
            update(&mut left);
            left.clone()
        };
        state::write(LAST_LEFT, &snapshot);
    }

    fn video(&self) -> bool {
        self.last_left.borrow().video
    }

    fn keep_video(&self, video: bool) {
        self.persist_left(|left| left.video = video);
    }

    fn shows_pointer() -> bool {
        config::get::<groups::Screenshots>().pointer
    }

    fn show_pointer(shown: bool) {
        config::change::<groups::Screenshots>(move |screenshots| screenshots.pointer = shown);
    }

    fn keep_recording_sound(system_sound: bool, microphone: bool) {
        config::change::<groups::Screenshots>(move |screenshots| {
            screenshots.recording_system_sound = system_sound;
            screenshots.recording_microphone = microphone;
        });
    }

    fn mode(&self) -> Mode {
        self.last_left
            .borrow()
            .mode
            .as_deref()
            .map_or(Mode::Selection, Mode::named)
    }

    fn keep_mode(&self, mode: Mode) {
        self.persist_left(|left| left.mode = Some(mode.name().to_owned()));
    }

    fn selections(&self) -> Selections {
        self.last_left
            .borrow()
            .selections
            .iter()
            .map(|(connector, &[x, y, width, height])| (connector.clone(), (x, y, width, height)))
            .collect()
    }

    fn keep_selections(&self, selections: &Selections) {
        let kept = selections
            .iter()
            .map(|(connector, &(x, y, width, height))| (connector.clone(), [x, y, width, height]))
            .collect();
        self.persist_left(|left| left.selections = kept);
    }

    /// Opens the tool over every display, its bar on the one with
    /// `connector` or on the one the pointer is on.
    pub fn open(&self, connector: Option<String>) {
        self.tell(Message::Open(connector));
    }

    fn folder() -> PathBuf {
        let folder = config::get::<groups::Screenshots>().folder;
        if folder.is_empty() {
            user::folder(user::Folder::Pictures)
                .unwrap_or_else(meridian_dirs::home)
                .join("Screenshots")
        } else {
            PathBuf::from(folder)
        }
    }

    fn small() -> bool {
        config::get::<groups::Screenshots>().compression == groups::Compression::Small
    }

    fn keep(self: &Rc<Self>, shot: Pixels, keep: Keep) {
        sounds::play("screen-capture");
        let (weak, folder, small) = (Rc::downgrade(self), Self::folder(), Self::small());
        meridian_loop::spawn(async move {
            let png = match encode(shot, small).await {
                Ok(png) => png,
                Err(error) => {
                    tracing::warn!("{error}");
                    return;
                }
            };
            if keep.copies()
                && let Some(screenshots) = weak.upgrade()
            {
                screenshots.copy(&png);
            }
            if !keep.saves() {
                return;
            }
            let path = match write_aside(png, &folder).await {
                Ok(written) => written.put_away().await,
                Err(error) => Err(error),
            };
            match (path, weak.upgrade()) {
                (Ok(path), Some(screenshots)) => {
                    screenshots.tell_shot(path, keep.copies()).await;
                }
                (Err(error), _) => tracing::warn!("{error}"),
                (Ok(_), None) => {}
            }
        });
    }

    fn keep_written(self: &Rc<Self>, written: Written, keep: Keep) {
        sounds::play("screen-capture");
        let screenshots = Rc::clone(self);
        meridian_loop::spawn(async move {
            screenshots.put_away(written, keep).await;
        });
    }

    async fn put_away(self: &Rc<Self>, written: Written, keep: Keep) {
        if keep.copies() {
            self.copy(&written.png);
        }
        if !keep.saves() {
            written.discard();
            return;
        }
        match written.put_away().await {
            Ok(path) => self.tell_shot(path, keep.copies()).await,
            Err(error) => tracing::warn!("{error}"),
        }
    }

    fn copy(&self, png: &[u8]) {
        if !self.wayland.copy_png(png) {
            tracing::warn!("a screenshot was not copied: the compositor has no data control");
        }
    }

    fn copy_file(&self, path: &Path) {
        if !self
            .wayland
            .copy_uri(&meridian_desktop::exec::uri_of_path(path))
        {
            tracing::warn!("a recording was not copied: the compositor has no data control");
        }
    }

    async fn tell_shot(self: &Rc<Self>, path: PathBuf, copied: bool) {
        let picture = meridian_desktop::exec::uri_of_path(&path);
        let summary = tr!("screenshot-taken");
        let hints = vec![("image-path", zvariant::Value::from(picture))];
        self.notify(path, "camera-photo-symbolic", &summary, copied, hints)
            .await;
    }

    async fn notify(
        self: &Rc<Self>,
        path: PathBuf,
        icon: &str,
        summary: &str,
        copied: bool,
        hints: Vec<(&str, zvariant::Value<'_>)>,
    ) {
        self.hear().await;
        // The shutter was heard as a shot was taken, and a recording is
        // stopped by hand.
        let mut hints: HashMap<&str, zvariant::Value<'_>> = hints.into_iter().collect();
        hints.insert("suppress-sound", true.into());
        let folder = path
            .parent()
            .and_then(Path::file_name)
            .map(|folder| folder.to_string_lossy().into_owned())
            .unwrap_or_default();
        let body = if copied {
            tr!("copied-and-saved-in-folder", folder = &folder)
        } else {
            tr!("saved-in-folder", folder = &folder)
        };
        let (open, show) = (tr!("open"), tr!("show-in-files"));
        let notice = notify::Notice {
            app: "Screenshot",
            replaces: 0,
            icon,
            summary,
            body: &body,
            actions: &["default", &open, SHOW_IN_FILES, &show],
            hints,
        };
        match notify::post(notice).await {
            Ok(id) => {
                self.told.borrow_mut().insert(id, path);
            }
            Err(error) => {
                tracing::warn!("{} was not told of: {error}", path.display());
            }
        }
    }

    async fn hear(self: &Rc<Self>) {
        if self.heard.borrow().is_some() {
            return;
        }
        let heard = match notify::follow().await {
            Ok(heard) => heard,
            Err(error) => {
                tracing::warn!("clicks on screenshots' notifications are not heard: {error}");
                return;
            }
        };
        if self.heard.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let hearing = meridian_loop::Task::start(async move {
            let mut heard = std::pin::pin!(heard);
            while let Some(heard) = heard.next().await {
                let Some(screenshots) = weak.upgrade() else {
                    return;
                };
                match heard {
                    notify::Event::Invoked(id, action) => {
                        screenshots.act(id, action == SHOW_IN_FILES);
                    }
                    notify::Event::Closed(id) => screenshots.forget(id),
                }
            }
        });
        self.heard.replace(Some(hearing));
    }

    fn act(&self, id: u32, in_files: bool) {
        let Some(path) = self.told.borrow().get(&id).cloned() else {
            return;
        };
        let uri = meridian_desktop::exec::uri_of_path(&path);
        if in_files {
            show_in_files(uri);
            return;
        }
        apps::open_uri(&uri);
    }

    fn forget(&self, id: u32) {
        self.told.borrow_mut().remove(&id);
    }
}

impl Drop for Screenshots {
    fn drop(&mut self) {
        for action in [ACTION, SCREEN_ACTION, WINDOW_ACTION, RECORD_ACTION] {
            self.application.remove(action);
        }
    }
}

fn show_in_files(uri: String) {
    meridian_loop::spawn(async move {
        let shown = async {
            meridian_loop::bus::session()
                .await?
                .call_method(
                    Some(FILE_MANAGER),
                    FILE_MANAGER_PATH,
                    Some(FILE_MANAGER),
                    "ShowItems",
                    &(vec![uri.as_str()], ""),
                )
                .await
        }
        .await;
        if let Err(error) = shown {
            tracing::warn!("{uri} was not shown in its folder: {error}");
        }
    });
}

#[derive(Debug, thiserror::Error)]
enum ShotError {
    #[error(transparent)]
    Ask(#[from] meridian_control::AskError),
    #[error("{0}")]
    Refused(String),
    #[error("the compositor gives no pictures of displays")]
    NoPictures,
    #[error("no display could be pictured")]
    Unpictured,
    #[error("{shown} was not saved: {source}")]
    Unsaved {
        shown: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{shown} cannot be read: {error}")]
    Unreadable { shown: String, error: PngError },
    #[error("{shown} cannot be read: screenshot decode panicked")]
    DecodePanicked { shown: String },
    #[error("meridian-recorder cannot be run: {0}")]
    Unrecorded(String),
}

fn thumbnail(pixels: &Pixels) -> Option<zvariant::Value<'static>> {
    Some(zvariant::Value::from((
        i32::try_from(pixels.width).ok()?,
        i32::try_from(pixels.height).ok()?,
        i32::try_from(pixels.width * 4).ok()?,
        true,
        8_i32,
        4_i32,
        pixels.straight(),
    )))
}

async fn picture_window(
    (x, y): (i32, i32),
    folder: &Path,
    small: bool,
) -> Result<(Written, [i32; 4]), ShotError> {
    let part = part_in(folder, "screenshot").await?;
    let (x, y) = (x.to_string(), y.to_string());
    let path = part.to_string_lossy();
    let mut words = vec!["screenshot", "--window-at", &x, &y, &path];
    if small {
        words.insert(1, "--small");
    }
    let reply: WindowShotReply = meridian_control::ask_json(&words).await?;
    if !reply.ok {
        let refused = reply
            .error
            .unwrap_or_else(|| "no picture of the window".to_owned());
        return Err(ShotError::Refused(refused));
    }
    let frame = reply
        .frame
        .ok_or_else(|| ShotError::Refused("missing window frame in screenshot reply".to_owned()))?;
    let read = part.clone();
    let png = meridian_loop::off_thread(move || std::fs::read(&read))
        .await
        .map_err(|_| std::io::Error::other("screenshot read panicked"))
        .and_then(|res| res)
        .map_err(|source| ShotError::Unsaved {
            shown: part.display().to_string(),
            source,
        })?;
    let written = Written {
        png: Arc::from(png),
        part,
    };
    Ok((written, frame))
}

#[derive(Clone)]
struct Written {
    png: Arc<[u8]>,
    part: PathBuf,
}

impl Written {
    fn discard(self) {
        meridian_loop::spawn(async move {
            let part = self.part;
            if let Ok(Err(error)) =
                meridian_loop::off_thread(move || std::fs::remove_file(part)).await
            {
                tracing::warn!("a screenshot not kept is left: {error}");
            }
        });
    }

    async fn put_away(self) -> Result<PathBuf, ShotError> {
        // Translators: a file name, with the date and time as strftime writes them.
        let name =
            jiff::fmt::strtime::format(tr!("screenshot-from-y-m-d-h"), &meridian_time::now())
                .unwrap_or_else(|_| tr!("screenshot-png"));
        let part = self.part;
        let shown = part.display().to_string();
        meridian_loop::off_thread(move || name_new(&part, &name))
            .await
            .map_err(|_| std::io::Error::other("screenshot rename panicked"))
            .and_then(|res| res)
            .map_err(|source| ShotError::Unsaved { shown, source })
    }
}

fn name_new(part: &Path, name: &str) -> std::io::Result<PathBuf> {
    let folder = part.parent().unwrap_or(Path::new("."));
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    for number in 1_u32.. {
        let path = if number == 1 {
            folder.join(name)
        } else {
            folder.join(format!("{stem} ({number}).{extension}"))
        };
        match rustix::fs::renameat_with(
            rustix::fs::CWD,
            part,
            rustix::fs::CWD,
            &path,
            rustix::fs::RenameFlags::NOREPLACE,
        ) {
            Ok(()) => return Ok(path),
            // Where the file system cannot keep a name from being taken,
            // looking first is the best there is.
            Err(rustix::io::Errno::INVAL) if !path.exists() => {
                std::fs::rename(part, &path)?;
                return Ok(path);
            }
            Err(rustix::io::Errno::EXIST | rustix::io::Errno::INVAL) => {}
            Err(error) => return Err(error.into()),
        }
    }
    unreachable!("a name is found before the numbers run out")
}

async fn part_in(folder: &Path, kind: &str) -> Result<PathBuf, ShotError> {
    static WRITTEN: AtomicU32 = AtomicU32::new(0);
    let part = folder.join(format!(
        ".{kind}-{}-{}.part",
        std::process::id(),
        WRITTEN.fetch_add(1, Ordering::Relaxed)
    ));
    let shown = folder.display().to_string();
    let folder = folder.to_owned();
    meridian_loop::off_thread(move || std::fs::create_dir_all(folder))
        .await
        .map_err(|_| std::io::Error::other("screenshot folder create panicked"))
        .and_then(|res| res)
        .map_err(|source| ShotError::Unsaved { shown, source })?;
    Ok(part)
}

async fn encode(pixels: Pixels, small: bool) -> Result<Arc<[u8]>, ShotError> {
    let png = meridian_loop::off_thread(move || pixels.png(small))
        .await
        .map_err(|_| std::io::Error::other("screenshot encode panicked"))
        .and_then(|res| res.map_err(std::io::Error::other))
        .map_err(|source| ShotError::Unsaved {
            shown: tr!("screenshot"),
            source,
        })?;
    Ok(Arc::from(png))
}

async fn write_aside(png: Arc<[u8]>, folder: &Path) -> Result<Written, ShotError> {
    let part = part_in(folder, "screenshot").await?;
    let shown = part.display().to_string();
    let (written, path) = (png.to_vec(), part.clone());
    meridian_loop::off_thread(move || {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?
            .write_all(&written)
    })
    .await
    .map_err(|_| std::io::Error::other("screenshot write panicked"))
    .and_then(|res| res)
    .map_err(|source| ShotError::Unsaved { shown, source })?;
    Ok(Written { png, part })
}

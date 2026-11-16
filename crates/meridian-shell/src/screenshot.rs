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

use gio::prelude::*;
use meridian_config::groups;
use meridian_toolkit::{App, Output, Pixels, Sender};
use serde_json::{Value, json};

pub use self::recording::Following;
use self::{
    recording::Recording,
    tool::{Message, Mode, Shots},
};
use crate::{
    apps, config, session, sounds, state,
    wayland::{self, Wayland},
};
use meridian_i18n::{gettext, gettext_f};

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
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

pub struct Screenshots {
    wayland: Rc<Wayland>,
    application: gio::Application,
    shots: RefCell<Option<App<Shots>>>,
    sender: RefCell<Option<Sender<Message>>>,
    told: RefCell<HashMap<u32, PathBuf>>,
    heard: RefCell<Option<gio::SignalSubscription>>,
    recording: RefCell<Option<Recording>>,
    starting_recording: Cell<bool>,
    recording_followers: RefCell<Vec<(u64, Follower)>>,
    next_follower: Cell<u64>,
    dock_reach: RefCell<Option<(String, i32)>>,
    bars: RefCell<HashMap<String, i32>>,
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
        application: &gio::Application,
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
        });
        let weak = Rc::downgrade(&screenshots);
        let shots = App::new(display, |sender| Shots::new(weak, display, sender));
        screenshots.sender.replace(Some(shots.sender()));
        screenshots.shots.replace(Some(shots));
        for (name, message) in [
            (ACTION, Message::Open(None)),
            (SCREEN_ACTION, Message::Shoot { window: false }),
            (WINDOW_ACTION, Message::Shoot { window: true }),
            (RECORD_ACTION, Message::RecordScreen),
        ] {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(&screenshots);
            action.connect_activate(move |_, _| {
                if let Some(screenshots) = weak.upgrade() {
                    screenshots.tell(message.clone());
                }
            });
            application.add_action(&action);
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
        glib::spawn_future_local(async move {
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
        glib::spawn_future_local(async move {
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
            let decoded = gio::spawn_blocking(move || Pixels::from_png(&png))
                .await
                .map_err(|_| ShotError::Lost(shown.clone()))?;
            match decoded {
                Ok(pixels) => Ok((written, pixels, frame)),
                Err(error) => {
                    written.discard();
                    Err(ShotError::Unreadable { shown, error })
                }
            }
        }
    }

    fn keep_left(key: &str, value: Value) {
        let mut left = state::read(LAST_LEFT);
        if !left.is_object() {
            left = json!({});
        }
        left[key] = value;
        state::write(LAST_LEFT, &left);
    }

    fn video() -> bool {
        state::read(LAST_LEFT)["video"].as_bool().unwrap_or(false)
    }

    fn keep_video(video: bool) {
        Self::keep_left("video", video.into());
    }

    fn shows_pointer() -> bool {
        config::get::<groups::Screenshots>().pointer
    }

    fn show_pointer(shown: bool) {
        config::change::<groups::Screenshots>(|screenshots| screenshots.pointer = shown);
    }

    fn keep_recording_sound(system_sound: bool, microphone: bool) {
        config::change::<groups::Screenshots>(|screenshots| {
            screenshots.recording_system_sound = system_sound;
            screenshots.recording_microphone = microphone;
        });
    }

    fn mode() -> Mode {
        state::read(LAST_LEFT)["mode"]
            .as_str()
            .map_or(Mode::Selection, Mode::named)
    }

    fn keep_mode(mode: Mode) {
        Self::keep_left("mode", mode.name().into());
    }

    fn selections() -> Selections {
        let left = state::read(LAST_LEFT);
        let Some(kept) = left["selections"].as_object() else {
            return Selections::new();
        };
        kept.iter()
            .filter_map(|(connector, selection)| {
                let corners: Vec<i32> = (selection.as_array()?.iter())
                    .filter_map(|number| i32::try_from(number.as_i64()?).ok())
                    .collect();
                let &[x, y, width, height] = corners.as_slice() else {
                    return None;
                };
                Some((connector.clone(), (x, y, width, height)))
            })
            .collect()
    }

    fn keep_selections(selections: &Selections) {
        let kept: serde_json::Map<String, Value> = (selections.iter())
            .map(|(connector, &(x, y, width, height))| {
                (connector.clone(), json!([x, y, width, height]))
            })
            .collect();
        Self::keep_left("selections", kept.into());
    }

    /// Opens the tool over every display, its bar on the one with
    /// `connector` or on the one the pointer is on.
    pub fn open(&self, connector: Option<String>) {
        self.tell(Message::Open(connector));
    }

    fn folder() -> PathBuf {
        let folder = config::get::<groups::Screenshots>().folder;
        if folder.is_empty() {
            glib::user_special_dir(glib::UserDirectory::Pictures)
                .unwrap_or_else(glib::home_dir)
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
        glib::spawn_future_local(async move {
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
        glib::spawn_future_local(async move {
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
        let file = gio::File::for_path(path);
        if !self.wayland.copy_uri(&file.uri()) {
            tracing::warn!("a recording was not copied: the compositor has no data control");
        }
    }

    async fn tell_shot(self: &Rc<Self>, path: PathBuf, copied: bool) {
        let picture = gio::File::for_path(&path).uri().to_variant();
        let summary = gettext("Screenshot Taken");
        let hints = vec![("image-path", picture)];
        self.notify(path, "camera-photo-symbolic", &summary, copied, hints)
            .await;
    }

    async fn notify(
        self: &Rc<Self>,
        path: PathBuf,
        icon: &str,
        summary: &str,
        copied: bool,
        hints: Vec<(&str, glib::Variant)>,
    ) {
        let bus = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(bus) => bus,
            Err(error) => {
                tracing::warn!("no session bus to tell of {}: {error}", path.display());
                return;
            }
        };
        self.hear(&bus);
        // The shutter was heard as a shot was taken, and a recording is
        // stopped by hand.
        let mut hints: HashMap<&str, glib::Variant> = hints.into_iter().collect();
        hints.insert("suppress-sound", true.to_variant());
        let folder = path
            .parent()
            .and_then(Path::file_name)
            .map(|folder| folder.to_string_lossy().into_owned())
            .unwrap_or_default();
        let body = if copied {
            gettext_f("Copied, and saved in {folder}.", &[("folder", &folder)])
        } else {
            gettext_f("Saved in {folder}.", &[("folder", &folder)])
        };
        let arguments = (
            "Screenshot",
            0_u32,
            icon,
            summary,
            body,
            [
                "default",
                &gettext("Open"),
                SHOW_IN_FILES,
                &gettext("Show in Files"),
            ]
            .as_slice(),
            hints,
            -1_i32,
        )
            .to_variant();
        let told = bus
            .call_future(
                Some(NOTIFICATIONS),
                NOTIFICATIONS_PATH,
                NOTIFICATIONS,
                "Notify",
                Some(&arguments),
                Some(glib::VariantTy::new("(u)").expect("a variant type")),
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await;
        match told.map(|reply| reply.get::<(u32,)>()) {
            Ok(Some((id,))) => {
                self.told.borrow_mut().insert(id, path);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!("{} was not told of: {error}", path.display());
            }
        }
    }

    fn hear(self: &Rc<Self>, bus: &gio::DBusConnection) {
        if self.heard.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let heard = bus.subscribe_to_signal(
            Some(NOTIFICATIONS),
            Some(NOTIFICATIONS),
            None,
            Some(NOTIFICATIONS_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let Some(screenshots) = weak.upgrade() else {
                    return;
                };
                let id = signal
                    .parameters
                    .try_child_value(0)
                    .and_then(|id| id.get::<u32>());
                let action = signal
                    .parameters
                    .try_child_value(1)
                    .and_then(|action| action.get::<String>());
                match (signal.signal_name, id) {
                    ("ActionInvoked", Some(id)) => {
                        screenshots.act(id, action.as_deref() == Some(SHOW_IN_FILES));
                    }
                    ("NotificationClosed", Some(id)) => screenshots.forget(id),
                    _ => {}
                }
            },
        );
        self.heard.replace(Some(heard));
    }

    fn act(&self, id: u32, in_files: bool) {
        let Some(path) = self.told.borrow().get(&id).cloned() else {
            return;
        };
        let uri = gio::File::for_path(&path).uri();
        if in_files {
            show_in_files(uri.to_string());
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
            self.application.remove_action(action);
        }
    }
}

fn show_in_files(uri: String) {
    glib::spawn_future_local(async move {
        let shown = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(bus) => bus
                .call_future(
                    Some(FILE_MANAGER),
                    FILE_MANAGER_PATH,
                    FILE_MANAGER,
                    "ShowItems",
                    Some(&(vec![uri.clone()], "").to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await
                .map(drop),
            Err(error) => Err(error),
        };
        if let Err(error) = shown {
            tracing::warn!("{uri} was not shown in its folder: {error}");
        }
    });
}

#[derive(Debug, thiserror::Error)]
enum ShotError {
    #[error(transparent)]
    Ask(#[from] session::AskError),
    #[error("the compositor gives no pictures of displays")]
    NoPictures,
    #[error("no display could be pictured")]
    Unpictured,
    #[error("{0} was not saved")]
    Lost(String),
    #[error("{shown} was not saved: {source}")]
    Unsaved {
        shown: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{shown} cannot be read: {error}")]
    Unreadable {
        shown: String,
        error: png::DecodingError,
    },
    #[error("meridian-recorder cannot be run: {0}")]
    Unrecorded(String),
}

fn thumbnail(pixels: &Pixels) -> Option<glib::Variant> {
    Some(
        (
            i32::try_from(pixels.width).ok()?,
            i32::try_from(pixels.height).ok()?,
            i32::try_from(pixels.width * 4).ok()?,
            true,
            8_i32,
            4_i32,
            pixels.straight(),
        )
            .to_variant(),
    )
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
    let answer = session::ask_meridian(&words).await?;
    let told: serde_json::Value = match serde_json::from_str(&answer) {
        Ok(told) => told,
        Err(source) => return Err(session::AskError::Unreadable { answer, source }.into()),
    };
    if told["ok"] != true {
        let refused = told["error"].as_str().unwrap_or("no picture of the window");
        return Err(session::AskError::Refused(refused.to_owned()).into());
    }
    let frame = serde_json::from_value::<[i32; 4]>(told["frame"].clone()).unwrap_or_default();
    let read = part.clone();
    let png = gio::spawn_blocking(move || std::fs::read(&read))
        .await
        .map_err(|_| ShotError::Lost(part.display().to_string()))?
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
        glib::spawn_future_local(async move {
            let part = self.part;
            if let Ok(Err(error)) = gio::spawn_blocking(move || std::fs::remove_file(part)).await {
                tracing::warn!("a screenshot not kept is left: {error}");
            }
        });
    }

    async fn put_away(self) -> Result<PathBuf, ShotError> {
        let name = glib::DateTime::now_local()
            // Translators: a file name, with the date and time as strftime writes them.
            .and_then(|now| now.format(&gettext("Screenshot From %Y-%m-%d %H-%M-%S.png")))
            .map_or_else(|_| gettext("Screenshot.png"), |name| name.to_string());
        let part = self.part;
        let shown = part.display().to_string();
        gio::spawn_blocking(move || name_new(&part, &name))
            .await
            .map_err(|_| ShotError::Lost(shown.clone()))?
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
    gio::spawn_blocking(move || std::fs::create_dir_all(folder))
        .await
        .map_err(|_| ShotError::Lost(shown.clone()))?
        .map_err(|source| ShotError::Unsaved { shown, source })?;
    Ok(part)
}

async fn encode(pixels: Pixels, small: bool) -> Result<Arc<[u8]>, ShotError> {
    let png = gio::spawn_blocking(move || pixels.png(small))
        .await
        .map_err(|_| ShotError::Lost(gettext("Screenshot")))?
        .map_err(|error| ShotError::Unsaved {
            shown: gettext("Screenshot"),
            source: std::io::Error::other(error),
        })?;
    Ok(Arc::from(png))
}

async fn write_aside(png: Arc<[u8]>, folder: &Path) -> Result<Written, ShotError> {
    let part = part_in(folder, "screenshot").await?;
    let shown = part.display().to_string();
    let (written, path) = (png.to_vec(), part.clone());
    gio::spawn_blocking(move || {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?
            .write_all(&written)
    })
    .await
    .map_err(|_| ShotError::Lost(shown.clone()))?
    .map_err(|source| ShotError::Unsaved { shown, source })?;
    Ok(Written { png, part })
}

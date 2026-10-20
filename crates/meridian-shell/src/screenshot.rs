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
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use adw::prelude::*;
use meridian_toolkit::{App, Output, Pixels, Sender};

pub use self::recording::Following;
use self::{
    recording::Recording,
    tool::{Message, Mode, Shots},
};
use crate::{
    apps,
    motion::{self, settings_if_installed},
    session, sounds,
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
const FOLDER: &str = "screenshot-folder";
const VIDEO: &str = "screenshot-video";
const SYSTEM_SOUND: &str = "recording-system-sound";
const MICROPHONE: &str = "recording-microphone";
const QUALITY: &str = "recording-quality";
const RECORDING_FOLDER: &str = "recording-folder";
const POINTER: &str = "screenshot-pointer";
const COMPRESSION: &str = "screenshot-compression";
const MODE: &str = "screenshot-mode";
const SELECTIONS: &str = "screenshot-selections";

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
    application: adw::Application,
    settings: Option<gio::Settings>,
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
        application: &adw::Application,
    ) -> Rc<Self> {
        let screenshots = Rc::new(Self {
            wayland: Rc::clone(wayland),
            application: application.clone(),
            settings: settings_if_installed("org.meridian.behaviour")
                .filter(|settings| motion::has_key(settings, FOLDER)),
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
        let (weak, folder, small) = (Rc::downgrade(self), self.folder(), self.small());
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
        &self,
        point: (i32, i32),
    ) -> impl Future<Output = Result<(Written, Pixels, [i32; 4]), ShotError>> + use<> {
        let (folder, small) = (self.folder(), self.small());
        async move {
            let (written, frame) = picture_window(point, &folder, small).await?;
            let png = written.png.clone();
            let shown = written.part.display().to_string();
            let decoded = gio::spawn_blocking(move || decode(&png))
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

    fn setting<T>(&self, key: &str, read: impl FnOnce(&gio::Settings) -> T) -> Option<T> {
        self.settings
            .as_ref()
            .filter(|settings| motion::has_key(settings, key))
            .map(read)
    }

    fn keep_setting(&self, key: &str, value: &glib::Variant) {
        if let Some(Err(error)) = self.setting(key, |settings| settings.set_value(key, value)) {
            tracing::warn!("{key} was not kept: {error}");
        }
    }

    fn video(&self) -> bool {
        self.setting(VIDEO, |settings| settings.boolean(VIDEO))
            .unwrap_or(false)
    }

    fn shows_pointer(&self) -> bool {
        self.setting(POINTER, |settings| settings.boolean(POINTER))
            .unwrap_or(false)
    }

    fn show_pointer(&self, shown: bool) {
        self.keep_setting(POINTER, &shown.to_variant());
    }

    fn mode(&self) -> Mode {
        self.setting(MODE, |settings| Mode::named(&settings.string(MODE)))
            .unwrap_or(Mode::Selection)
    }

    fn keep_mode(&self, mode: Mode) {
        self.keep_setting(MODE, &mode.name().to_variant());
    }

    fn selections(&self) -> Selections {
        self.setting(SELECTIONS, |settings| {
            settings.get::<Selections>(SELECTIONS)
        })
        .unwrap_or_default()
    }

    fn keep_selections(&self, selections: &Selections) {
        self.keep_setting(SELECTIONS, &selections.to_variant());
    }

    /// Opens the tool over every display, its bar on the one with
    /// `connector` or on the one the pointer is on.
    pub fn open(&self, connector: Option<String>) {
        self.tell(Message::Open(connector));
    }

    fn folder(&self) -> PathBuf {
        self.setting(FOLDER, |settings| settings.string(FOLDER))
            .filter(|folder| !folder.is_empty())
            .map_or_else(
                || {
                    glib::user_special_dir(glib::UserDirectory::Pictures)
                        .unwrap_or_else(glib::home_dir)
                        .join("Screenshots")
                },
                |folder| PathBuf::from(folder.as_str()),
            )
    }

    fn small(&self) -> bool {
        self.setting(COMPRESSION, |settings| {
            settings.string(COMPRESSION) == "small"
        })
        .unwrap_or(false)
    }

    fn keep(self: &Rc<Self>, shot: Pixels, keep: Keep) {
        sounds::play("screen-capture");
        let (weak, folder, small) = (Rc::downgrade(self), self.folder(), self.small());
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
        let context = gtk::gdk::Display::default().map(|display| apps::launch_context(&display));
        if let Err(error) = gio::AppInfo::launch_default_for_uri(&uri, context.as_ref()) {
            tracing::warn!("nothing opens {uri}: {error}");
        }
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
            rgba(pixels),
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

fn decode(png: &[u8]) -> Result<Pixels, png::DecodingError> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let mut bytes = vec![0; reader.output_buffer_size().unwrap_or(0)];
    let frame = reader.next_frame(&mut bytes)?;
    let (width, height) = (frame.width, frame.height);
    let channels = frame.color_type.samples();
    let row = frame.line_size;
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for line in bytes.chunks(row).take(height as usize) {
        for pixel in line.chunks(channels).take(width as usize) {
            let (red, green, blue, alpha) = match *pixel {
                [grey] => (grey, grey, grey, 0xFF),
                [grey, alpha] => (grey, grey, grey, alpha),
                [red, green, blue] => (red, green, blue, 0xFF),
                [red, green, blue, alpha, ..] => (red, green, blue, alpha),
                _ => (0, 0, 0, 0),
            };
            let premultiplied = |channel: u8| {
                u8::try_from((u16::from(channel) * u16::from(alpha) + 127) / 255).unwrap_or(0xFF)
            };
            pixels.extend(
                u32::from_be_bytes([
                    alpha,
                    premultiplied(red),
                    premultiplied(green),
                    premultiplied(blue),
                ])
                .to_ne_bytes(),
            );
        }
    }
    Ok(Pixels {
        width,
        height,
        stride: width * 4,
        bytes: pixels,
    })
}

fn rgba(pixels: &Pixels) -> Vec<u8> {
    let row = pixels.stride as usize;
    let mut straight = Vec::with_capacity(pixels.width as usize * pixels.height as usize * 4);
    for line in pixels.bytes.chunks(row).take(pixels.height as usize) {
        for pixel in line.chunks_exact(4).take(pixels.width as usize) {
            let [alpha, red, green, blue] =
                u32::from_ne_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]).to_be_bytes();
            let unmultiplied = |channel: u8| match alpha {
                0 => 0,
                0xFF => channel,
                _ => u8::try_from(
                    (u32::from(channel) * 255 + u32::from(alpha) / 2) / u32::from(alpha),
                )
                .unwrap_or(0xFF),
            };
            straight.extend([
                unmultiplied(red),
                unmultiplied(green),
                unmultiplied(blue),
                alpha,
            ]);
        }
    }
    straight
}

fn png(pixels: &Pixels, small: bool) -> Result<Vec<u8>, png::EncodingError> {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, pixels.width, pixels.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(if small {
        png::Compression::Balanced
    } else {
        png::Compression::Fast
    });
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&rgba(pixels))?;
    writer.finish()?;
    Ok(png)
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
    let png = gio::spawn_blocking(move || png(&pixels, small))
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
    gio::spawn_blocking(move || std::fs::write(path, &written))
        .await
        .map_err(|_| ShotError::Lost(shown.clone()))?
        .map_err(|source| ShotError::Unsaved { shown, source })?;
    Ok(Written { png, part })
}

#[cfg(test)]
mod tests {
    use meridian_toolkit::Pixels;

    #[test]
    fn a_png_read_back_is_the_pixels_it_was_written_from() {
        // Half see-through red, and opaque blue, premultiplied.
        let argb = |pixel: [u8; 4]| u32::from_be_bytes(pixel).to_ne_bytes();
        let bytes = [argb([0x80, 0x80, 0, 0]), argb([0xFF, 0, 0, 0xFF])].concat();
        let pixels = Pixels {
            width: 2,
            height: 1,
            stride: 8,
            bytes,
        };
        let png = super::png(&pixels, false).unwrap();
        assert_eq!(super::rgba(&pixels), [0xFF, 0, 0, 0x80, 0, 0, 0xFF, 0xFF]);
        assert_eq!(super::decode(&png).unwrap(), pixels);
    }
}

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
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
};

use adw::prelude::*;
use gtk::{gdk, graphene, gsk};
use wayland_client::protocol::wl_output::{Transform, WlOutput};

pub use self::recording::Following;
use self::{
    recording::{Recording, Source},
    tool::{Mode, Tool},
};
use crate::{
    apps,
    motion::{self, settings_if_installed},
    session, sounds,
    wayland::Wayland,
};
use meridian_capture::{CaptureError, Picture};
use meridian_glass::Glass;
use meridian_i18n::{gettext, gettext_f};

const STYLE: &str = include_str!("screenshot/screenshot.css");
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
    glass: Rc<Glass>,
    application: adw::Application,
    settings: Option<gio::Settings>,
    tool: RefCell<Option<Rc<Tool>>>,
    opening: Cell<bool>,
    told: RefCell<HashMap<u32, PathBuf>>,
    heard: RefCell<Option<gio::SignalSubscription>>,
    recording: RefCell<Option<Recording>>,
    starting_recording: Cell<bool>,
    recording_followers: RefCell<Vec<(u64, Follower)>>,
    next_follower: Cell<u64>,
}

type Follower = Rc<dyn Fn(bool)>;

impl Screenshots {
    pub fn new(
        wayland: &Rc<Wayland>,
        glass: &Rc<Glass>,
        application: &adw::Application,
    ) -> Rc<Self> {
        motion::add_timed_style(STYLE);
        let screenshots = Rc::new(Self {
            wayland: Rc::clone(wayland),
            glass: Rc::clone(glass),
            application: application.clone(),
            settings: settings_if_installed("org.meridian.behaviour")
                .filter(|settings| motion::has_key(settings, FOLDER)),
            tool: RefCell::default(),
            opening: Cell::new(false),
            told: RefCell::default(),
            heard: RefCell::default(),
            recording: RefCell::default(),
            starting_recording: Cell::new(false),
            recording_followers: RefCell::default(),
            next_follower: Cell::new(0),
        });
        let action = gio::SimpleAction::new(ACTION, None);
        let weak = Rc::downgrade(&screenshots);
        action.connect_activate(move |_, _| {
            if let Some(screenshots) = weak.upgrade() {
                screenshots.open(None);
            }
        });
        application.add_action(&action);
        for (name, window) in [(SCREEN_ACTION, false), (WINDOW_ACTION, true)] {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(&screenshots);
            action.connect_activate(move |_, _| {
                if let Some(screenshots) = weak.upgrade() {
                    screenshots.shoot(window);
                }
            });
            application.add_action(&action);
        }
        let action = gio::SimpleAction::new(RECORD_ACTION, None);
        let weak = Rc::downgrade(&screenshots);
        action.connect_activate(move |_, _| {
            if let Some(screenshots) = weak.upgrade() {
                screenshots.record_screen();
            }
        });
        application.add_action(&action);
        screenshots
    }

    fn record_screen(self: &Rc<Self>) {
        if self.recording() {
            self.stop_recording();
            return;
        }
        if self.tool.borrow().is_some() || self.opening.get() {
            return;
        }
        let (weak, wayland) = (Rc::downgrade(self), Rc::clone(&self.wayland));
        glib::spawn_future_local(async move {
            let connector = match session::pointer_output().await {
                Ok(connector) => connector,
                Err(error) => {
                    tracing::warn!("no recording: {error}");
                    return;
                }
            };
            let picture = match wl_output(&connector) {
                Ok((_, output)) => wayland.picture_output(&output, true),
                Err(error) => {
                    tracing::warn!("no recording: {error}");
                    return;
                }
            };
            let thumbnail = match picture {
                Some(picture) => picture.await.ok().map(upright).and_then(|picture| {
                    let whole = graphene::Rect::new(
                        0.0,
                        0.0,
                        picture.width() as f32,
                        picture.height() as f32,
                    );
                    thumbnail(&picture, whole)
                }),
                None => None,
            };
            if let Some(screenshots) = weak.upgrade() {
                let source = Source::Display {
                    connector,
                    area: None,
                };
                screenshots.record(source, thumbnail);
            }
        });
    }

    fn shoot(self: &Rc<Self>, window: bool) {
        if self.tool.borrow().is_some() || self.opening.get() {
            return;
        }
        if window {
            // The window in use as the compositor told it before the action,
            // which comes over the bus, and where it is: what was told by
            // then may have had the shell ask that only now.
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
                    screenshots
                        .keep_window((frame.x + frame.width / 2, frame.y + frame.height / 2));
                }
            });
            return;
        }
        let pointer = self.shows_pointer();
        let (weak, wayland) = (Rc::downgrade(self), Rc::clone(&self.wayland));
        glib::spawn_future_local(async move {
            let shot = match picture_display(&wayland, pointer).await {
                Ok(shot) => shot,
                Err(error) => {
                    tracing::warn!("no screenshot: {error}");
                    return;
                }
            };
            if let Some(screenshots) = weak.upgrade() {
                screenshots.keep(&shot, Keep::Both);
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

    async fn picture_window(
        &self,
        point: (i32, i32),
    ) -> Result<(Written, gdk::Texture, [i32; 4]), ShotError> {
        let (written, frame) = picture_window(point, &self.folder(), self.small()).await?;
        let png = written.png.clone();
        let texture = gio::spawn_blocking(move || gdk::Texture::from_bytes(&png))
            .await
            .map_err(|_| ShotError::Lost(written.part.display().to_string()))?;
        match texture {
            Ok(texture) => Ok((written, texture, frame)),
            Err(error) => {
                let shown = written.part.display().to_string();
                written.discard();
                Err(ShotError::Unreadable { shown, error })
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
    pub fn open(self: &Rc<Self>, connector: Option<String>) {
        if self.tool.borrow().is_some() || self.opening.replace(true) {
            return;
        }
        let (weak, wayland) = (Rc::downgrade(self), Rc::clone(&self.wayland));
        glib::spawn_future_local(async move {
            let frozen = freeze(&wayland, connector).await;
            let Some(screenshots) = weak.upgrade() else {
                return;
            };
            screenshots.opening.set(false);
            match frozen {
                Ok((connector, frozen)) => {
                    let tool = Tool::new(&screenshots, &connector, frozen);
                    screenshots.tool.replace(tool);
                }
                Err(error) => {
                    tracing::warn!("no screenshot: {error}");
                }
            }
        });
    }

    fn close_tool(&self) {
        if let Some(tool) = self.tool.take() {
            tool.close();
        }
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

    fn keep(self: &Rc<Self>, shot: &gdk::Texture, keep: Keep) {
        sounds::play("screen-capture");
        let pixels = Pixels::of(shot);
        let (weak, folder, small) = (Rc::downgrade(self), self.folder(), self.small());
        glib::spawn_future_local(async move {
            let png = match encode(pixels, small).await {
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
                (Ok(path), Some(screenshots)) => screenshots.tell(path, keep.copies()).await,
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
            Ok(path) => self.tell(path, keep.copies()).await,
            Err(error) => tracing::warn!("{error}"),
        }
    }

    fn copy(&self, png: &glib::Bytes) {
        if !self.wayland.copy_png(png)
            && let Some(display) = gdk::Display::default()
        {
            display
                .clipboard()
                .set_content(Some(&gdk::ContentProvider::for_bytes("image/png", png)))
                .unwrap_or_else(|error| tracing::warn!("a screenshot was not copied: {error}"));
        }
    }

    fn copy_file(&self, path: &Path) {
        let file = gio::File::for_path(path);
        if !self.wayland.copy_uri(&file.uri())
            && let Some(display) = gdk::Display::default()
        {
            display
                .clipboard()
                .set_content(Some(&gdk::ContentProvider::for_value(
                    &gdk::FileList::from_array(&[file]).to_value(),
                )))
                .unwrap_or_else(|error| tracing::warn!("a recording was not copied: {error}"));
        }
    }

    async fn tell(self: &Rc<Self>, path: PathBuf, copied: bool) {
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
        let context = gdk::Display::default().map(|display| apps::launch_context(&display));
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

struct Frozen {
    bare: gdk::Texture,
    pointed: gdk::Texture,
}

impl Frozen {
    fn picture(&self, pointer: bool) -> &gdk::Texture {
        if pointer { &self.pointed } else { &self.bare }
    }
}

#[derive(Debug, thiserror::Error)]
enum ShotError {
    #[error(transparent)]
    Ask(#[from] session::AskError),
    #[error(transparent)]
    Picture(#[from] CaptureError),
    #[error("no display {0}")]
    NoDisplay(String),
    #[error("the display has no output")]
    NoOutput,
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
    Unreadable { shown: String, error: glib::Error },
    #[error("meridian-recorder cannot be run: {0}")]
    Unrecorded(String),
}

async fn freeze(
    wayland: &Wayland,
    connector: Option<String>,
) -> Result<(String, Vec<(gdk::Monitor, Frozen)>), ShotError> {
    let connector = match connector {
        Some(connector) => connector,
        None => session::pointer_output().await?,
    };
    let monitors: Vec<gdk::Monitor> = gdk::Display::default()
        .map(|display| display.monitors())
        .iter()
        .flat_map(|monitors| monitors.iter::<gdk::Monitor>().flatten())
        .collect();
    let pictured = futures_util::future::join_all(monitors.into_iter().map(|monitor| async move {
        let frozen = freeze_one(wayland, &monitor).await;
        (monitor, frozen)
    }))
    .await;
    let frozen: Vec<(gdk::Monitor, Frozen)> = pictured
        .into_iter()
        .filter_map(|(monitor, frozen)| match frozen {
            Ok(frozen) => Some((monitor, frozen)),
            Err(error) => {
                tracing::warn!("{:?} not pictured: {error}", monitor.connector());
                None
            }
        })
        .collect();
    if frozen.is_empty() {
        return Err(ShotError::Unpictured);
    }
    Ok((connector, frozen))
}

async fn freeze_one(wayland: &Wayland, monitor: &gdk::Monitor) -> Result<Frozen, ShotError> {
    let output = monitor
        .downcast_ref::<gdk_wayland::WaylandMonitor>()
        .and_then(gdk_wayland::WaylandMonitor::wl_output)
        .ok_or(ShotError::NoOutput)?;
    let [bare, pointed] = [false, true].map(|pointer| wayland.picture_output(&output, pointer));
    let (Some(bare), Some(pointed)) = (bare, pointed) else {
        return Err(ShotError::NoPictures);
    };
    let (bare, pointed) = futures_util::future::join(bare, pointed).await;
    Ok(Frozen {
        bare: upright(bare?),
        pointed: upright(pointed?),
    })
}

fn wl_output(connector: &str) -> Result<(gdk::Monitor, WlOutput), ShotError> {
    let monitor = gdk::Display::default()
        .map(|display| display.monitors())
        .iter()
        .flat_map(|monitors| monitors.iter::<gdk::Monitor>().flatten())
        .find(|monitor| monitor.connector().as_deref() == Some(connector))
        .ok_or_else(|| ShotError::NoDisplay(connector.to_owned()))?;
    let output = monitor
        .downcast_ref::<gdk_wayland::WaylandMonitor>()
        .and_then(gdk_wayland::WaylandMonitor::wl_output)
        .ok_or(ShotError::NoOutput)?;
    Ok((monitor, output))
}

fn upright(picture: Picture) -> gdk::Texture {
    if picture.transform == Transform::Normal {
        return picture.texture;
    }
    let (width, height) = picture.upright_size();
    let snapshot = gtk::Snapshot::new();
    picture.draw_upright(&snapshot);
    let renderer = gsk::GLRenderer::new();
    let turned = snapshot.to_node().filter(|_| {
        gdk::Display::default()
            .is_some_and(|display| renderer.realize_for_display(&display).is_ok())
    });
    let Some(node) = turned else {
        tracing::warn!("a turned display is pictured as the compositor drew it");
        return picture.texture;
    };
    let texture =
        renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, width, height)));
    renderer.unrealize();
    texture
}

fn thumbnail(picture: &gdk::Texture, cut: graphene::Rect) -> Option<glib::Variant> {
    const LONGEST: f32 = 360.0;
    let scale = (LONGEST / cut.width().max(cut.height()).max(1.0)).min(1.0);
    let (width, height) = (
        (cut.width() * scale).round().max(1.0),
        (cut.height() * scale).round().max(1.0),
    );
    let snapshot = gtk::Snapshot::new();
    snapshot.scale(scale, scale);
    snapshot.translate(&graphene::Point::new(-cut.x(), -cut.y()));
    snapshot.append_texture(
        picture,
        &graphene::Rect::new(0.0, 0.0, picture.width() as f32, picture.height() as f32),
    );
    let node = snapshot.to_node()?;
    let renderer = gsk::GLRenderer::new();
    let display = gdk::Display::default()?;
    renderer.realize_for_display(&display).ok()?;
    let small = renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, width, height)));
    renderer.unrealize();
    let pixels = Pixels::of(&small);
    Some(
        (
            small.width(),
            small.height(),
            i32::try_from(pixels.stride).ok()?,
            true,
            8_i32,
            4_i32,
            pixels.bytes.to_vec(),
        )
            .to_variant(),
    )
}

async fn picture_display(wayland: &Wayland, pointer: bool) -> Result<gdk::Texture, ShotError> {
    let connector = session::pointer_output().await?;
    let output = wl_output(&connector)?.1;
    let picture = wayland
        .picture_output(&output, pointer)
        .ok_or(ShotError::NoPictures)?;
    Ok(upright(picture.await?))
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
        png: glib::Bytes::from_owned(png),
        part,
    };
    Ok((written, frame))
}

struct Pixels {
    bytes: glib::Bytes,
    stride: usize,
    width: u32,
    height: u32,
}

impl Pixels {
    fn of(shot: &gdk::Texture) -> Self {
        let mut downloader = gdk::TextureDownloader::new(shot);
        downloader.set_format(gdk::MemoryFormat::R8g8b8a8);
        let (bytes, stride) = downloader.download_bytes();
        Self {
            bytes,
            stride,
            width: shot.width().unsigned_abs(),
            height: shot.height().unsigned_abs(),
        }
    }

    fn png(&self, small: bool) -> Result<Vec<u8>, png::EncodingError> {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(if small {
            png::Compression::Balanced
        } else {
            png::Compression::Fast
        });
        let mut writer = encoder.write_header()?;
        let row = self.width as usize * 4;
        if self.stride == row {
            writer.write_image_data(&self.bytes)?;
        } else {
            let rows: Vec<u8> = self
                .bytes
                .chunks(self.stride)
                .flat_map(|line| &line[..row])
                .copied()
                .collect();
            writer.write_image_data(&rows)?;
        }
        writer.finish()?;
        Ok(png)
    }
}

struct Written {
    png: glib::Bytes,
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

async fn encode(pixels: Pixels, small: bool) -> Result<glib::Bytes, ShotError> {
    let png = gio::spawn_blocking(move || pixels.png(small))
        .await
        .map_err(|_| ShotError::Lost(gettext("Screenshot")))?
        .map_err(|error| ShotError::Unsaved {
            shown: gettext("Screenshot"),
            source: std::io::Error::other(error),
        })?;
    Ok(glib::Bytes::from_owned(png))
}

async fn write_aside(png: glib::Bytes, folder: &Path) -> Result<Written, ShotError> {
    let part = part_in(folder, "screenshot").await?;
    let shown = part.display().to_string();
    let (written, path) = (png.clone(), part.clone());
    gio::spawn_blocking(move || std::fs::write(path, &written))
        .await
        .map_err(|_| ShotError::Lost(shown.clone()))?
        .map_err(|source| ShotError::Unsaved { shown, source })?;
    Ok(Written { png, part })
}

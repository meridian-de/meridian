//! Screenshots: of the whole display, or of a part of the display dragged
//! out, taken of the display as it was the moment the tool opened, frozen
//! under it, with the pointer or without; or of a window, alone, with its
//! shadow. A shot is saved and copied at once, and a notification of it
//! opens it to be painted on.

mod editor;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
};

use adw::prelude::*;
use gtk::{gdk, graphene, gsk};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use wayland_client::protocol::wl_output::Transform;

use crate::{
    motion::{self, settings_if_installed},
    painted::Painted,
    session, sounds,
    wayland::Wayland,
};
use meridian_capture::{CaptureError, Picture};
use meridian_glass::{Corners, Glass, Tier};
use meridian_i18n::{gettext, gettext_f};

const STYLE: &str = include_str!("screenshot/screenshot.css");
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const ACTION: &str = "screenshot";
const SCREEN_ACTION: &str = "screenshot-screen";
const WINDOW_ACTION: &str = "screenshot-window";
const FOLDER: &str = "screenshot-folder";
const POINTER: &str = "screenshot-pointer";
const DIM: f32 = 0.45;
const LEAST_DRAG: f64 = 4.0;
/// How far under the top bar the tool's bar hangs, as far as the cards that
/// open from the top bar do.
const BAR_GAP: i32 = 8;
const BAR_SHADOW: i32 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Selection,
    Window,
    Screen,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Area {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    radius: f64,
}

impl Area {
    fn between((x, y): (f64, f64), (to_x, to_y): (f64, f64)) -> Self {
        Self {
            x: x.min(to_x),
            y: y.min(to_y),
            width: (x - to_x).abs(),
            height: (y - to_y).abs(),
            radius: 0.0,
        }
    }

    fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }

    fn rect(&self) -> graphene::Rect {
        graphene::Rect::new(
            self.x as f32,
            self.y as f32,
            self.width as f32,
            self.height as f32,
        )
    }
}

pub struct Screenshots {
    wayland: Rc<Wayland>,
    glass: Rc<Glass>,
    application: adw::Application,
    settings: Option<gio::Settings>,
    tool: RefCell<Option<Rc<Tool>>>,
    opening: Cell<bool>,
    told: RefCell<HashMap<u32, PathBuf>>,
    last: RefCell<Option<(u32, gdk::Texture)>>,
    heard: RefCell<Option<gio::SignalSubscription>>,
}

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
            last: RefCell::default(),
            heard: RefCell::default(),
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
        screenshots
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
            let frozen = match freeze(&wayland, None).await {
                Ok((_, frozen)) => frozen,
                Err(error) => {
                    tracing::warn!("no screenshot: {error}");
                    return;
                }
            };
            if let Some(screenshots) = weak.upgrade() {
                screenshots.keep(frozen.picture(pointer));
            }
        });
    }

    fn keep_window(self: &Rc<Self>, point: (i32, i32)) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            match picture_window(point).await {
                Ok(shot) => {
                    if let Some(screenshots) = weak.upgrade() {
                        screenshots.keep(&shot);
                    }
                }
                Err(error) => tracing::warn!("no screenshot: {error}"),
            }
        });
    }

    fn shows_pointer(&self) -> bool {
        self.settings
            .as_ref()
            .filter(|settings| motion::has_key(settings, POINTER))
            .is_some_and(|settings| settings.boolean(POINTER))
    }

    fn show_pointer(&self, shown: bool) {
        if let Some(settings) = self
            .settings
            .as_ref()
            .filter(|settings| motion::has_key(settings, POINTER))
            && let Err(error) = settings.set_boolean(POINTER, shown)
        {
            tracing::warn!("{POINTER} was not kept: {error}");
        }
    }

    /// Opens the tool on the display with `connector`, or on the one the
    /// pointer is on.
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
                Ok((monitor, frozen)) => {
                    let tool = Tool::new(&screenshots, &monitor, frozen);
                    screenshots.tool.replace(Some(tool));
                }
                Err(error) => {
                    tracing::warn!("no screenshot: {error}");
                }
            }
        });
    }

    fn close_tool(&self) {
        if let Some(tool) = self.tool.take() {
            tool.bar.destroy();
            tool.window.destroy();
        }
    }

    fn folder(&self) -> PathBuf {
        self.settings
            .as_ref()
            .map(|settings| settings.string(FOLDER))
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

    fn keep(self: &Rc<Self>, shot: &gdk::Texture) {
        sounds::play("screen-capture");
        let folder = self.folder();
        let name = glib::DateTime::now_local()
            // Translators: a file name, with the date and time as strftime writes them.
            .and_then(|now| now.format(&gettext("Screenshot From %Y-%m-%d %H-%M-%S.png")))
            .map_or_else(|_| gettext("Screenshot.png"), |name| name.to_string());
        let path = folder.join(name);
        let (weak, shot) = (Rc::downgrade(self), shot.clone());
        glib::spawn_future_local(async move {
            let png = match save(&shot, &path).await {
                Ok(png) => png,
                Err(error) => {
                    tracing::warn!("{error}");
                    return;
                }
            };
            let Some(screenshots) = weak.upgrade() else {
                return;
            };
            // Copied whichever surface has the keyboard, as GTK's own
            // clipboard can only while one of the shell's does.
            if !screenshots.wayland.copy_png(&png)
                && let Some(display) = gdk::Display::default()
            {
                display.clipboard().set_texture(&shot);
            }
            screenshots.tell(shot, path).await;
        });
    }

    async fn tell(self: &Rc<Self>, shot: gdk::Texture, path: PathBuf) {
        let bus = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(bus) => bus,
            Err(error) => {
                tracing::warn!("no session bus to tell of a screenshot: {error}");
                return;
            }
        };
        self.hear(&bus);
        // The shutter was heard as it was taken.
        let hints = HashMap::from([
            ("image-path", gio::File::for_path(&path).uri().to_variant()),
            ("suppress-sound", true.to_variant()),
        ]);
        let folder = path
            .parent()
            .and_then(Path::file_name)
            .map(|folder| folder.to_string_lossy().into_owned())
            .unwrap_or_default();
        let arguments = (
            "Screenshot",
            0_u32,
            "camera-photo-symbolic",
            gettext("Screenshot Taken"),
            gettext_f(
                "Copied, and saved in {folder}. Click to paint on it.",
                &[("folder", &folder)],
            ),
            ["default", &gettext("Paint on It")].as_slice(),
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
                self.last.replace(Some((id, shot)));
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!("a screenshot was not told of: {error}");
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
                match (signal.signal_name, id) {
                    ("ActionInvoked", Some(id)) => screenshots.paint_on(id),
                    ("NotificationClosed", Some(id)) => screenshots.forget(id),
                    _ => {}
                }
            },
        );
        self.heard.replace(Some(heard));
    }

    fn paint_on(&self, id: u32) {
        let Some(path) = self.told.borrow().get(&id).cloned() else {
            return;
        };
        let last = self
            .last
            .borrow()
            .as_ref()
            .filter(|(last, _)| *last == id)
            .map(|(_, shot)| shot.clone());
        let shot = match last {
            Some(shot) => shot,
            None => match gdk::Texture::from_filename(&path) {
                Ok(shot) => shot,
                Err(error) => {
                    tracing::warn!("{} cannot be opened: {error}", path.display());
                    return;
                }
            },
        };
        editor::open(&self.application, &shot, path);
    }

    fn forget(&self, id: u32) {
        self.told.borrow_mut().remove(&id);
        self.last.borrow_mut().take_if(|(last, _)| *last == id);
    }
}

impl Drop for Screenshots {
    fn drop(&mut self) {
        for action in [ACTION, SCREEN_ACTION, WINDOW_ACTION] {
            self.application.remove_action(action);
        }
    }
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
    #[error("{}: {source}", .path.display())]
    Load {
        path: PathBuf,
        #[source]
        source: glib::Error,
    },
    #[error("{0} was not saved")]
    Lost(String),
    #[error("{shown} was not saved: {source}")]
    Unsaved {
        shown: String,
        #[source]
        source: std::io::Error,
    },
}

async fn freeze(
    wayland: &Wayland,
    connector: Option<String>,
) -> Result<(gdk::Monitor, Frozen), ShotError> {
    let connector = match connector {
        Some(connector) => connector,
        None => session::pointer_output().await?,
    };
    let monitor = gdk::Display::default()
        .map(|display| display.monitors())
        .iter()
        .flat_map(|monitors| monitors.iter::<gdk::Monitor>().flatten())
        .find(|monitor| monitor.connector().as_deref() == Some(connector.as_str()))
        .ok_or(ShotError::NoDisplay(connector))?;
    let output = monitor
        .downcast_ref::<gdk_wayland::WaylandMonitor>()
        .and_then(gdk_wayland::WaylandMonitor::wl_output)
        .ok_or(ShotError::NoOutput)?;
    let [bare, pointed] = [false, true].map(|pointer| wayland.picture_output(&output, pointer));
    let (Some(bare), Some(pointed)) = (bare, pointed) else {
        return Err(ShotError::NoPictures);
    };
    let (bare, pointed) = futures_util::future::join(bare, pointed).await;
    let frozen = Frozen {
        bare: upright(bare?),
        pointed: upright(pointed?),
    };
    Ok((monitor, frozen))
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

async fn picture_window((x, y): (i32, i32)) -> Result<gdk::Texture, ShotError> {
    let path = glib::user_runtime_dir().join(format!("window-shot-{}.png", std::process::id()));
    let answer = session::ask_meridian(&[
        "screenshot",
        "--window-at",
        &x.to_string(),
        &y.to_string(),
        &path.to_string_lossy(),
    ])
    .await?;
    let told: serde_json::Value = match serde_json::from_str(&answer) {
        Ok(told) => told,
        Err(source) => return Err(session::AskError::Unreadable { answer, source }.into()),
    };
    if told["ok"] != true {
        let refused = told["error"].as_str().unwrap_or("no picture of the window");
        return Err(session::AskError::Refused(refused.to_owned()).into());
    }
    let shot = gdk::Texture::from_filename(&path).map_err(|source| ShotError::Load {
        path: path.clone(),
        source,
    });
    let _ = std::fs::remove_file(&path);
    shot
}

async fn save(shot: &gdk::Texture, path: &Path) -> Result<glib::Bytes, ShotError> {
    let mut downloader = gdk::TextureDownloader::new(shot);
    downloader.set_format(gdk::MemoryFormat::R8g8b8a8);
    let (bytes, stride) = downloader.download_bytes();
    let pixels = gdk::MemoryTexture::new(
        shot.width(),
        shot.height(),
        gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        stride,
    );
    let path = path.to_owned();
    let shown = path.display().to_string();
    gio::spawn_blocking(move || {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        // Written aside and moved into place, so that no one sees half
        // a picture.
        let part = path.with_extension("png.part");
        let png = pixels.save_to_png_bytes();
        std::fs::write(&part, &png)?;
        std::fs::rename(&part, &path).map(|()| png)
    })
    .await
    .map_err(|_| ShotError::Lost(shown.clone()))?
    .map_err(|source| ShotError::Unsaved { shown, source })
}

struct Tool {
    window: gtk::Window,
    bar: gtk::Window,
    area: gdk::Rectangle,
    canvas: Painted,
    state: Rc<Choice>,
    capture: gtk::Button,
}

struct Choice {
    frozen: Frozen,
    pointer: Cell<bool>,
    pointed_at: Cell<Option<(f64, f64)>>,
    mode: Cell<Mode>,
    selection: Cell<Option<Area>>,
    dragged_from: Cell<Option<(f64, f64)>>,
    hovered: Cell<Option<Area>>,
    windows: Vec<Area>,
}

impl Choice {
    fn picture(&self) -> &gdk::Texture {
        self.frozen.picture(self.pointer.get())
    }

    fn chosen(&self, width: f64, height: f64) -> Option<Area> {
        match self.mode.get() {
            Mode::Selection => self.selection.get(),
            Mode::Window => self.hovered.get(),
            Mode::Screen => Some(Area {
                x: 0.0,
                y: 0.0,
                width,
                height,
                radius: 0.0,
            }),
        }
    }

    fn window_at(&self, x: f64, y: f64) -> Option<Area> {
        self.windows
            .iter()
            .copied()
            .find(|window| window.contains(x, y))
    }
}

impl Tool {
    fn new(screenshots: &Rc<Screenshots>, monitor: &gdk::Monitor, frozen: Frozen) -> Rc<Self> {
        let window = gtk::Window::builder()
            .application(&screenshots.application)
            .title(gettext("Screenshot"))
            .css_classes(["screenshot-tool"])
            .build();
        window.init_layer_shell();
        window.set_namespace(Some("screenshot"));
        window.set_layer(Layer::Overlay);
        window.set_monitor(Some(monitor));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        // Over the bar and the dock too.
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);

        let area = monitor.geometry();
        let state = Rc::new(Choice {
            frozen,
            pointer: Cell::new(screenshots.shows_pointer()),
            pointed_at: Cell::default(),
            mode: Cell::new(Mode::Selection),
            selection: Cell::default(),
            dragged_from: Cell::default(),
            hovered: Cell::default(),
            windows: windows_on(&screenshots.wayland, &area),
        });
        let drawn = Rc::clone(&state);
        let canvas = Painted::new(move |_, snapshot, width, height| {
            draw_frozen(snapshot, &drawn, width, height);
        });
        canvas.set_hexpand(true);
        canvas.set_vexpand(true);

        window.set_child(Some(&canvas));

        let (bar, modes, pointer, capture, close) = tool_bar();
        pointer.set_active(state.pointer.get());
        bar.set_margin_start(BAR_SHADOW);
        bar.set_margin_end(BAR_SHADOW);
        bar.set_margin_bottom(BAR_SHADOW);
        let bar_window = gtk::Window::builder()
            .application(&screenshots.application)
            .title(gettext("Screenshot Bar"))
            .css_classes(["screenshot-tool"])
            .child(&bar)
            .build();
        bar_window.init_layer_shell();
        bar_window.set_namespace(Some("screenshot-bar"));
        bar_window.set_layer(Layer::Overlay);
        bar_window.set_monitor(Some(monitor));
        bar_window.set_anchor(Edge::Top, true);
        bar_window.set_exclusive_zone(-1);
        bar_window.set_margin(
            Edge::Top,
            top_bar_height(&screenshots.application, monitor) + BAR_GAP,
        );
        screenshots.glass.make(&bar, Corners::Pill, Tier::Bar);

        let tool = Rc::new(Self {
            window,
            bar: bar_window,
            area,
            canvas,
            state,
            capture,
        });
        tool.follow(screenshots, &modes, &pointer, &close);
        tool.show_capturable();
        tool.window.present();
        // Over the display frozen, mapped after it.
        tool.bar.present();
        tool
    }

    fn follow(
        self: &Rc<Self>,
        screenshots: &Rc<Screenshots>,
        modes: &[(Mode, gtk::ToggleButton)],
        pointer: &gtk::ToggleButton,
        close: &gtk::Button,
    ) {
        self.follow_bar(screenshots, modes, pointer, close);

        let drag = gtk::GestureDrag::new();
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |_, x, y| {
            if let Some(tool) = weak.upgrade()
                && tool.state.mode.get() == Mode::Selection
            {
                tool.state.dragged_from.set(Some((x, y)));
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(tool) = weak.upgrade()
                && let Some((x, y)) = tool.state.dragged_from.get()
                && dx.hypot(dy) >= LEAST_DRAG
            {
                tool.state
                    .selection
                    .set(Some(Area::between((x, y), (x + dx, y + dy))));
                tool.show_capturable();
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(tool) = weak.upgrade() {
                tool.state.dragged_from.set(None);
            }
        });
        self.canvas.add_controller(drag);

        let click = gtk::GestureClick::new();
        let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(screenshots));
        click.connect_released(move |_, presses, _, _| {
            let (Some(tool), Some(screenshots)) = (weak.upgrade(), owner.upgrade()) else {
                return;
            };
            let takes = match tool.state.mode.get() {
                Mode::Window | Mode::Screen => true,
                Mode::Selection => presses == 2,
            };
            if takes {
                tool.take(&screenshots);
            }
        });
        self.canvas.add_controller(click);

        let motion = gtk::EventControllerMotion::new();
        let hover = |tool: &Weak<Self>, x: f64, y: f64| {
            if let Some(tool) = tool.upgrade() {
                tool.state.pointed_at.set(Some((x, y)));
                let hovered = tool.state.window_at(x, y);
                if tool.state.hovered.replace(hovered) != hovered {
                    tool.show_capturable();
                }
            }
        };
        // Coming back from the bar, a layer of its own, the pointer enters.
        let weak = Rc::downgrade(self);
        motion.connect_enter(move |_, x, y| hover(&weak, x, y));
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| hover(&weak, x, y));
        self.canvas.add_controller(motion);

        let keys = gtk::EventControllerKey::new();
        // Before the bar's buttons, which would take Enter for themselves.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(screenshots));
        keys.connect_key_pressed(move |_, key, _, _| {
            let (Some(tool), Some(screenshots)) = (weak.upgrade(), owner.upgrade()) else {
                return glib::Propagation::Proceed;
            };
            match key {
                gdk::Key::Escape => screenshots.close_tool(),
                gdk::Key::Return | gdk::Key::KP_Enter => tool.take(&screenshots),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(keys);
    }

    fn follow_bar(
        self: &Rc<Self>,
        screenshots: &Rc<Screenshots>,
        modes: &[(Mode, gtk::ToggleButton)],
        pointer: &gtk::ToggleButton,
        close: &gtk::Button,
    ) {
        for (mode, button) in modes {
            let (weak, mode) = (Rc::downgrade(self), *mode);
            button.connect_toggled(move |button| {
                if let (true, Some(tool)) = (button.is_active(), weak.upgrade()) {
                    tool.state.mode.set(mode);
                    tool.show_capturable();
                }
            });
        }
        let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(screenshots));
        pointer.connect_toggled(move |button| {
            if let (Some(tool), Some(screenshots)) = (weak.upgrade(), owner.upgrade()) {
                tool.state.pointer.set(button.is_active());
                screenshots.show_pointer(button.is_active());
                tool.canvas.queue_draw();
            }
        });
        let weak = Rc::downgrade(screenshots);
        close.connect_clicked(move |_| {
            if let Some(screenshots) = weak.upgrade() {
                screenshots.close_tool();
            }
        });
        let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(screenshots));
        self.capture.connect_clicked(move |_| {
            if let (Some(tool), Some(screenshots)) = (weak.upgrade(), owner.upgrade()) {
                tool.take(&screenshots);
            }
        });
    }

    fn show_capturable(&self) {
        let chosen = self.state.chosen(
            f64::from(self.canvas.width()),
            f64::from(self.canvas.height()),
        );
        self.capture.set_sensitive(chosen.is_some());
        self.canvas.queue_draw();
    }

    fn take(&self, screenshots: &Rc<Screenshots>) {
        let (width, height) = (
            f64::from(self.canvas.width()),
            f64::from(self.canvas.height()),
        );
        let Some(area) = self.state.chosen(width, height) else {
            return;
        };
        if self.state.mode.get() == Mode::Window {
            let Some((x, y)) = self.state.pointed_at.get() else {
                return;
            };
            screenshots.close_tool();
            screenshots.keep_window((
                self.area.x() + x.round() as i32,
                self.area.y() + y.round() as i32,
            ));
            return;
        }
        let shot = self.cut(area, width);
        screenshots.close_tool();
        if let Some(shot) = shot {
            screenshots.keep(&shot);
        } else {
            tracing::warn!("the screenshot could not be cut");
        }
    }

    fn cut(&self, area: Area, width: f64) -> Option<gdk::Texture> {
        let picture = self.state.picture();
        let (picture_width, picture_height) =
            (f64::from(picture.width()), f64::from(picture.height()));
        let (x, y, cut_width, cut_height) = pixels_of(picture, area, width);
        let snapshot = gtk::Snapshot::new();
        snapshot.translate(&graphene::Point::new(-x as f32, -y as f32));
        snapshot.append_texture(
            picture,
            &graphene::Rect::new(0.0, 0.0, picture_width as f32, picture_height as f32),
        );
        let node = snapshot.to_node()?;
        let renderer = self.window.native()?.renderer()?;
        Some(renderer.render_texture(
            &node,
            Some(&graphene::Rect::new(
                0.0,
                0.0,
                cut_width as f32,
                cut_height as f32,
            )),
        ))
    }
}

fn pixels_of(picture: &gdk::Texture, area: Area, width: f64) -> (f64, f64, f64, f64) {
    let scale = f64::from(picture.width()) / width.max(1.0);
    let (picture_width, picture_height) = (f64::from(picture.width()), f64::from(picture.height()));
    let x = (area.x * scale).round().clamp(0.0, picture_width - 1.0);
    let y = (area.y * scale).round().clamp(0.0, picture_height - 1.0);
    let cut_width = (area.width * scale).round().clamp(1.0, picture_width - x);
    let cut_height = (area.height * scale).round().clamp(1.0, picture_height - y);
    (x, y, cut_width, cut_height)
}

fn windows_on(wayland: &Wayland, area: &gdk::Rectangle) -> Vec<Area> {
    let mut windows: Vec<_> = wayland
        .windows()
        .into_iter()
        .filter(|window| !window.minimized)
        .filter_map(|window| {
            let frame = window
                .frame
                .filter(|frame| frame.width > 0 && frame.height > 0)?;
            Some((window.last_active, frame, window.corners))
        })
        .collect();
    windows.sort_by_key(|(last_active, ..)| std::cmp::Reverse(*last_active));
    windows
        .into_iter()
        .filter_map(|(_, frame, corners)| {
            let left = frame.x.max(area.x());
            let top = frame.y.max(area.y());
            let right = (frame.x + frame.width).min(area.x() + area.width());
            let bottom = (frame.y + frame.height).min(area.y() + area.height());
            (right > left && bottom > top).then(|| Area {
                x: f64::from(left - area.x()),
                y: f64::from(top - area.y()),
                width: f64::from(right - left),
                height: f64::from(bottom - top),
                radius: f64::from(corners),
            })
        })
        .collect()
}

fn draw_frozen(snapshot: &gtk::Snapshot, state: &Choice, width: f32, height: f32) {
    let whole = graphene::Rect::new(0.0, 0.0, width, height);
    snapshot.append_texture(state.picture(), &whole);
    let dim = gdk::RGBA::new(0.0, 0.0, 0.0, DIM);
    let Some(chosen) = state.chosen(f64::from(width), f64::from(height)) else {
        snapshot.append_color(&dim, &whole);
        return;
    };
    let shape = gsk::RoundedRect::from_rect(chosen.rect(), chosen.radius as f32);
    // Dim all but the shape.
    snapshot.push_mask(gsk::MaskMode::InvertedAlpha);
    snapshot.push_rounded_clip(&shape);
    snapshot.append_color(&gdk::RGBA::BLACK, shape.bounds());
    snapshot.pop();
    snapshot.pop();
    snapshot.append_color(&dim, &whole);
    snapshot.pop();
    let white = gdk::RGBA::WHITE;
    snapshot.append_border(&shape, &[2.0; 4], &[white; 4]);
}

fn top_bar_height(application: &adw::Application, monitor: &gdk::Monitor) -> i32 {
    application
        .windows()
        .into_iter()
        .filter(|window| window.has_css_class("panel"))
        .find(|window| {
            window
                .surface()
                .and_then(|surface| WidgetExt::display(window).monitor_at_surface(&surface))
                .as_ref()
                == Some(monitor)
        })
        .map_or(0, |window| window.height())
}

fn tool_bar() -> (
    gtk::Box,
    Vec<(Mode, gtk::ToggleButton)>,
    gtk::ToggleButton,
    gtk::Button,
    gtk::Button,
) {
    let bar = gtk::Box::builder()
        .spacing(6)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Start)
        .css_classes(["screenshot-bar"])
        .build();
    let mut modes = Vec::new();
    let mut first: Option<gtk::ToggleButton> = None;
    for (mode, label) in [
        (Mode::Selection, gettext("Selection")),
        (Mode::Window, gettext("Window")),
        (Mode::Screen, gettext("Screen")),
    ] {
        let button = gtk::ToggleButton::builder()
            .label(label)
            .css_classes(["screenshot-mode"])
            .active(first.is_none())
            .build();
        if let Some(first) = &first {
            button.set_group(Some(first));
        } else {
            first = Some(button.clone());
        }
        bar.append(&button);
        modes.push((mode, button));
    }
    let pointer = gtk::ToggleButton::builder()
        .icon_name("input-mouse-symbolic")
        .tooltip_text(gettext("Show Pointer"))
        .css_classes(["screenshot-pointer"])
        .build();
    let capture = gtk::Button::builder()
        .icon_name("camera-photo-symbolic")
        .tooltip_text(gettext("Take Screenshot"))
        .css_classes(["screenshot-capture"])
        .build();
    let close = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text(gettext("Close"))
        .css_classes(["screenshot-close"])
        .build();
    bar.append(&pointer);
    bar.append(&capture);
    bar.append(&close);
    (bar, modes, pointer, capture, close)
}

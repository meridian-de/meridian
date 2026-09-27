//! Screenshots: of the whole display, of a window, or of a part of the
//! display dragged out, all taken of the display as it was the moment the
//! tool opened, frozen under it. A shot is saved and copied at once; its
//! thumbnail in the corner opens it to be painted on.

mod editor;

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use gtk::{gdk, graphene, gsk};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::{
    glass::{Corners, Glass},
    motion::{self, Fade, settings_if_installed},
    painted::Painted,
    session,
    wayland::Wayland,
};

const STYLE: &str = include_str!("screenshot.css");
const ACTION: &str = "screenshot";
const FOLDER: &str = "screenshot-folder";
const DIM: f32 = 0.45;
const LEAST_DRAG: f64 = 4.0;
const THUMBNAIL_WIDTH: i32 = 240;
const THUMBNAIL_SECONDS: u64 = 6;
const FADE_MSEC: u32 = 200;
/// How far under the top bar the tool's bar hangs, as far as the cards that
/// open from the top bar do.
const BAR_GAP: i32 = 8;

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
}

impl Area {
    fn between((x, y): (f64, f64), (to_x, to_y): (f64, f64)) -> Self {
        Self {
            x: x.min(to_x),
            y: y.min(to_y),
            width: (x - to_x).abs(),
            height: (y - to_y).abs(),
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
    thumbnail: RefCell<Option<Thumbnail>>,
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
            thumbnail: RefCell::default(),
        });
        let action = gio::SimpleAction::new(ACTION, None);
        let weak = Rc::downgrade(&screenshots);
        action.connect_activate(move |_, _| {
            if let Some(screenshots) = weak.upgrade() {
                screenshots.open(None);
            }
        });
        application.add_action(&action);
        screenshots
    }

    /// Opens the tool on the display with `connector`, or on the one the
    /// pointer is on.
    pub fn open(self: &Rc<Self>, connector: Option<String>) {
        if self.tool.borrow().is_some() || self.opening.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let frozen = freeze(connector).await;
            let Some(screenshots) = weak.upgrade() else {
                return;
            };
            screenshots.opening.set(false);
            match frozen {
                Ok((monitor, picture)) => {
                    let tool = Tool::new(&screenshots, &monitor, picture);
                    screenshots.tool.replace(Some(tool));
                }
                Err(error) => {
                    glib::g_warning!(crate::LOG_DOMAIN, "no screenshot: {error}");
                }
            }
        });
    }

    fn close_tool(&self) {
        if let Some(tool) = self.tool.take() {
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
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_texture(shot);
        }
        let folder = self.folder();
        let name = glib::DateTime::now_local()
            .and_then(|now| now.format("Screenshot From %Y-%m-%d %H-%M-%S.png"))
            .map_or_else(|_| "Screenshot.png".to_owned(), |name| name.to_string());
        let path = folder.join(name);
        save(shot, &path);
        self.show_thumbnail(shot, path);
    }

    fn show_thumbnail(self: &Rc<Self>, shot: &gdk::Texture, path: PathBuf) {
        if let Some(thumbnail) = self.thumbnail.take() {
            thumbnail.window.destroy();
        }
        let weak = Rc::downgrade(self);
        let opened = shot.clone();
        let thumbnail = Thumbnail::new(self, shot, move || {
            if let Some(screenshots) = weak.upgrade() {
                if let Some(thumbnail) = screenshots.thumbnail.take() {
                    thumbnail.window.destroy();
                }
                editor::open(&screenshots.application, &opened, path.clone());
            }
        });
        self.thumbnail.replace(Some(thumbnail));
        let weak = Rc::downgrade(self);
        let window = self
            .thumbnail
            .borrow()
            .as_ref()
            .map(|thumbnail| thumbnail.window.clone());
        glib::timeout_add_local_once(Duration::from_secs(THUMBNAIL_SECONDS), move || {
            let Some(screenshots) = weak.upgrade() else {
                return;
            };
            let same = screenshots
                .thumbnail
                .borrow()
                .as_ref()
                .is_some_and(|thumbnail| Some(&thumbnail.window) == window.as_ref());
            if same && let Some(thumbnail) = screenshots.thumbnail.take() {
                thumbnail.go();
            }
        });
    }
}

impl Drop for Screenshots {
    fn drop(&mut self) {
        self.application.remove_action(ACTION);
    }
}

async fn freeze(connector: Option<String>) -> Result<(gdk::Monitor, gdk::Texture), String> {
    let connector = match connector {
        Some(connector) => connector,
        None => pointer_output().await?,
    };
    let monitor = gdk::Display::default()
        .map(|display| display.monitors())
        .iter()
        .flat_map(|monitors| monitors.iter::<gdk::Monitor>().flatten())
        .find(|monitor| monitor.connector().as_deref() == Some(connector.as_str()))
        .ok_or_else(|| format!("no display {connector}"))?;
    let path =
        glib::user_runtime_dir().join(format!("meridian-screenshot-{}.png", std::process::id()));
    let answer = session::ask_meridian(&[
        "screenshot",
        "--output",
        &connector,
        &path.to_string_lossy(),
    ])
    .await?;
    let taken: serde_json::Value =
        serde_json::from_str(&answer).map_err(|error| error.to_string())?;
    if taken["ok"] != true {
        return Err(answer.trim().to_owned());
    }
    let picture = gdk::Texture::from_filename(&path).map_err(|error| error.to_string());
    let _ = std::fs::remove_file(&path);
    Ok((monitor, picture?))
}

async fn pointer_output() -> Result<String, String> {
    let answer = session::ask_meridian(&["outputs"]).await?;
    let outputs: serde_json::Value =
        serde_json::from_str(&answer).map_err(|error| error.to_string())?;
    outputs["outputs"]
        .as_array()
        .and_then(|outputs| {
            outputs
                .iter()
                .find(|output| output["pointer"] == true)
                .or_else(|| outputs.first())
        })
        .and_then(|output| output["name"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| "no displays".to_owned())
}

fn save(shot: &gdk::Texture, path: &std::path::Path) {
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
    glib::spawn_future_local(async move {
        let shown = path.display().to_string();
        let written = gio::spawn_blocking(move || {
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            // Written aside and moved into place, so that no one sees half
            // a picture.
            let part = path.with_extension("png.part");
            std::fs::write(&part, pixels.save_to_png_bytes())?;
            std::fs::rename(&part, &path)
        })
        .await;
        if let Ok(Err(error)) = written {
            glib::g_warning!(crate::LOG_DOMAIN, "{shown} was not saved: {error}");
        }
    });
}

struct Tool {
    window: gtk::Window,
    picture: gdk::Texture,
    canvas: Painted,
    state: Rc<Choice>,
    capture: gtk::Button,
}

struct Choice {
    mode: Cell<Mode>,
    selection: Cell<Option<Area>>,
    dragged_from: Cell<Option<(f64, f64)>>,
    hovered: Cell<Option<Area>>,
    windows: Vec<Area>,
}

impl Choice {
    fn chosen(&self, width: f64, height: f64) -> Option<Area> {
        match self.mode.get() {
            Mode::Selection => self.selection.get(),
            Mode::Window => self.hovered.get(),
            Mode::Screen => Some(Area {
                x: 0.0,
                y: 0.0,
                width,
                height,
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
    fn new(
        screenshots: &Rc<Screenshots>,
        monitor: &gdk::Monitor,
        picture: gdk::Texture,
    ) -> Rc<Self> {
        let window = gtk::Window::builder()
            .application(&screenshots.application)
            .title("Screenshot")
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
            mode: Cell::new(Mode::Selection),
            selection: Cell::default(),
            dragged_from: Cell::default(),
            hovered: Cell::default(),
            windows: windows_on(&screenshots.wayland, &area),
        });
        let drawn = (picture.clone(), Rc::clone(&state));
        let canvas = Painted::new(move |_, snapshot, width, height| {
            let (picture, state) = &drawn;
            draw_frozen(snapshot, picture, state, width, height);
        });
        canvas.set_hexpand(true);
        canvas.set_vexpand(true);

        let (bar, modes, capture, close) = tool_bar();
        bar.set_margin_top(top_bar_height(&screenshots.application, monitor) + BAR_GAP);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&canvas));
        overlay.add_overlay(&bar);
        window.set_child(Some(&overlay));
        screenshots.glass.make(&bar, Corners::Pill, 3);

        let tool = Rc::new(Self {
            window,
            picture,
            canvas,
            state,
            capture,
        });
        tool.follow(screenshots, &modes, &close);
        tool.show_capturable();
        tool.window.present();
        tool
    }

    fn follow(
        self: &Rc<Self>,
        screenshots: &Rc<Screenshots>,
        modes: &[(Mode, gtk::ToggleButton)],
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
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| {
            if let Some(tool) = weak.upgrade() {
                let hovered = tool.state.window_at(x, y);
                if tool.state.hovered.replace(hovered) != hovered {
                    tool.show_capturable();
                }
            }
        });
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
        let shot = self.cut(area, width);
        screenshots.close_tool();
        match shot {
            Some(shot) => screenshots.keep(&shot),
            None => glib::g_warning!(crate::LOG_DOMAIN, "the screenshot could not be cut"),
        }
    }

    fn cut(&self, area: Area, width: f64) -> Option<gdk::Texture> {
        let scale = f64::from(self.picture.width()) / width.max(1.0);
        let (picture_width, picture_height) = (
            f64::from(self.picture.width()),
            f64::from(self.picture.height()),
        );
        let x = (area.x * scale).round().clamp(0.0, picture_width - 1.0);
        let y = (area.y * scale).round().clamp(0.0, picture_height - 1.0);
        let cut_width = (area.width * scale).round().clamp(1.0, picture_width - x);
        let cut_height = (area.height * scale).round().clamp(1.0, picture_height - y);
        let snapshot = gtk::Snapshot::new();
        snapshot.translate(&graphene::Point::new(-x as f32, -y as f32));
        snapshot.append_texture(
            &self.picture,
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

fn windows_on(wayland: &Wayland, area: &gdk::Rectangle) -> Vec<Area> {
    let mut windows: Vec<_> = wayland
        .windows()
        .into_iter()
        .filter(|window| !window.minimized)
        .filter_map(|window| {
            let frame = window
                .frame
                .filter(|frame| frame.width > 0 && frame.height > 0)?;
            Some((window.last_active, frame))
        })
        .collect();
    windows.sort_by_key(|(last_active, _)| std::cmp::Reverse(*last_active));
    windows
        .into_iter()
        .filter_map(|(_, frame)| {
            let left = frame.x.max(area.x());
            let top = frame.y.max(area.y());
            let right = (frame.x + frame.width).min(area.x() + area.width());
            let bottom = (frame.y + frame.height).min(area.y() + area.height());
            (right > left && bottom > top).then(|| Area {
                x: f64::from(left - area.x()),
                y: f64::from(top - area.y()),
                width: f64::from(right - left),
                height: f64::from(bottom - top),
            })
        })
        .collect()
}

fn draw_frozen(
    snapshot: &gtk::Snapshot,
    picture: &gdk::Texture,
    state: &Choice,
    width: f32,
    height: f32,
) {
    let whole = graphene::Rect::new(0.0, 0.0, width, height);
    snapshot.append_texture(picture, &whole);
    let dim = gdk::RGBA::new(0.0, 0.0, 0.0, DIM);
    let Some(chosen) = state.chosen(f64::from(width), f64::from(height)) else {
        snapshot.append_color(&dim, &whole);
        return;
    };
    let chosen = chosen.rect();
    let (left, top) = (chosen.x(), chosen.y());
    let (right, bottom) = (left + chosen.width(), top + chosen.height());
    for around in [
        graphene::Rect::new(0.0, 0.0, width, top),
        graphene::Rect::new(0.0, bottom, width, height - bottom),
        graphene::Rect::new(0.0, top, left, bottom - top),
        graphene::Rect::new(right, top, width - right, bottom - top),
    ] {
        if around.width() > 0.0 && around.height() > 0.0 {
            snapshot.append_color(&dim, &around);
        }
    }
    let white = gdk::RGBA::WHITE;
    snapshot.append_border(
        &gsk::RoundedRect::from_rect(chosen, 0.0),
        &[2.0; 4],
        &[white; 4],
    );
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
        (Mode::Selection, "Selection"),
        (Mode::Window, "Window"),
        (Mode::Screen, "Screen"),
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
    let capture = gtk::Button::builder()
        .icon_name("camera-photo-symbolic")
        .tooltip_text("Take Screenshot")
        .css_classes(["screenshot-capture"])
        .build();
    let close = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text("Close")
        .css_classes(["screenshot-close"])
        .build();
    bar.append(&capture);
    bar.append(&close);
    (bar, modes, capture, close)
}

struct Thumbnail {
    window: gtk::Window,
    fade: Fade,
}

impl Thumbnail {
    fn new(screenshots: &Rc<Screenshots>, shot: &gdk::Texture, open: impl Fn() + 'static) -> Self {
        let window = gtk::Window::builder()
            .application(&screenshots.application)
            .title("Screenshot Taken")
            .css_classes(["screenshot-thumbnail-window"])
            .build();
        window.init_layer_shell();
        window.set_namespace(Some("screenshot-thumbnail"));
        window.set_layer(Layer::Overlay);
        window.set_anchor(Edge::Bottom, true);
        window.set_anchor(Edge::Right, true);
        window.set_keyboard_mode(KeyboardMode::None);
        let height = THUMBNAIL_WIDTH * shot.height() / shot.width().max(1);
        let picture = gtk::Picture::builder()
            .paintable(shot)
            .content_fit(gtk::ContentFit::Contain)
            .width_request(THUMBNAIL_WIDTH)
            .height_request(height.clamp(1, THUMBNAIL_WIDTH))
            .build();
        let card = gtk::Button::builder()
            .child(&picture)
            .tooltip_text("Paint on the Screenshot")
            .css_classes(["screenshot-thumbnail"])
            .opacity(0.0)
            .build();
        card.connect_clicked(move |_| open());
        window.set_child(Some(&card));
        screenshots.glass.make(&card, Corners::Radius(18), 3);
        let fade = Fade::new(&card);
        window.present();
        fade.to(true, FADE_MSEC);
        Self { window, fade }
    }

    fn go(self) {
        self.fade.to(false, FADE_MSEC);
        let window = self.window;
        glib::timeout_add_local_once(
            Duration::from_millis(u64::from(motion::at_speed(FADE_MSEC))),
            move || window.destroy(),
        );
    }
}

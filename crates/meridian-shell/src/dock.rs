//! The bar of apps at the bottom of a display: Show Apps, the apps pinned
//! to it and the others that have windows open, then the windows
//! minimized, then the applets, the folders, the drives plugged in and the
//! Trash. Clicking an app starts it or brings its windows forward.

mod built_ins;
mod devices;
mod hiding;
mod home_field;
mod items;
mod layout;
mod menus;
mod programs;
mod refresh;
mod shuffle;
mod stack;
mod trash;
pub(crate) mod view;

use std::{collections::HashMap, rc::Rc, time::Duration};

use gio::prelude::*;
use meridian_applets::{Lane, Placement};
use meridian_toolkit::{App, Component, Context, Output, Sender, Surface, Timer, style::Choices};
use wayland_client::protocol::wl_surface::WlSurface;

use self::{
    hiding::Visibility,
    items::{Item, Kind, Launch},
    layout::{Laid, Piece, Sizing, Span},
    menus::Choice,
    shuffle::{Gap, Landing, Taken},
    stack::Folder,
};
use crate::{
    Shell,
    app_grid::{AppGrid, Home, Pull},
    apps,
    bar::dots,
    edge::{Edge, Look},
    monitor, motion, now_playing,
    program::{self, Enabled},
    room, session, system_monitor,
    wayland::{Change, ListenerId, Rect},
};

const WINDOW_KEY: &str = "window:";
const MINIMIZED_KEY: &str = "minimized:";
const STACK_KEY: &str = "stack:";
const LAUNCHER_KEY: &str = "launcher:";
const TRASH_KEY: &str = "trash:";
const LINE_KEY: &str = "line:";
const SPACE_KEY: &str = "space:";
const APPLET_KEY: &str = "applet:";
const PROGRAM_KEY: &str = "program:";
const BOUNCE_HEIGHT: f32 = 0.4;
const BOUNCE: Duration = Duration::from_millis(700);
/// Apps that open no window, or one elsewhere, stop being waited for.
const LAUNCH_WAIT: Duration = Duration::from_secs(10);
const ROW_ABOVE: f32 = 4.0;
const ROW_BESIDE: f32 = 8.0;
const ROW_BELOW: f32 = 8.0;
const ISLAND_GAP: f32 = 8.0;

pub struct Dock {
    app: App<Row>,
    listeners: Listeners,
    shell: Rc<Shell>,
}

struct Listeners {
    wayland: ListenerId,
    apps: u64,
    settings: Option<(gio::Settings, glib::SignalHandlerId)>,
    behaviour: Option<(gio::Settings, glib::SignalHandlerId)>,
    mobile: Option<(gio::Settings, glib::SignalHandlerId)>,
    panel: Option<(gio::Settings, glib::SignalHandlerId)>,
    _enabled: Option<Rc<Enabled>>,
    devices: (gio::VolumeMonitor, Vec<glib::SignalHandlerId>),
    _trash: trash::Watch,
}

impl Dock {
    /// The dock, on the display the compositor puts panels on, with the
    /// apps Show Apps opens, also on Meridian's shortcut for it.
    pub fn install(shell: &Rc<Shell>, application: &gio::Application) -> Self {
        let settings = motion::settings_if_installed("org.meridian.dock");
        if settings.is_none() {
            tracing::warn!("org.meridian.dock is not installed, so nothing can be pinned");
        }
        if !shell.wayland.manages_windows() {
            tracing::warn!(
                "the compositor does not let the dock manage windows, so it only starts apps"
            );
        }
        let app_grid = AppGrid::new(shell, settings.as_ref());
        let home = Home::new(shell, settings.as_ref());
        let app = App::new(&shell.display, |sender| {
            Row::new(
                sender,
                shell,
                settings.clone(),
                Rc::clone(&app_grid),
                Rc::clone(&home),
            )
        });
        let sender = app.sender();
        app_grid.connect_shown(move |shown| sender.send(Message::OverAppGrid(shown)));
        let sender = app.sender();
        home.connect_laid_out(move || sender.send(Message::Settings));
        add_actions(application, &app.sender());
        let listeners = follow(shell, settings.as_ref(), &app.sender());
        Self {
            app,
            listeners,
            shell: Rc::clone(shell),
        }
    }
}

impl Drop for Dock {
    fn drop(&mut self) {
        let listeners = &mut self.listeners;
        self.shell.wayland.disconnect(listeners.wayland);
        self.shell.apps.disconnect(listeners.apps);
        for (settings, handler) in [
            listeners.settings.take(),
            listeners.behaviour.take(),
            listeners.mobile.take(),
            listeners.panel.take(),
        ]
        .into_iter()
        .flatten()
        {
            settings.disconnect(handler);
        }
        let (monitor, handlers) = &mut listeners.devices;
        for handler in handlers.drain(..) {
            monitor.disconnect(handler);
        }
        if self
            .app
            .with(|row| row.told_reach.is_some_and(|reach| reach > 0))
        {
            session::tell_meridian("dock-reach 0");
        }
    }
}

fn add_actions(application: &gio::Application, sender: &Sender<Message>) {
    let show_apps = gio::SimpleAction::new("show-apps", None);
    let told = sender.clone();
    show_apps.connect_activate(move |_, _| told.send(Message::ToggleApps));
    application.add_action(&show_apps);
    let pull = gio::SimpleAction::new("app-grid-pull", Some(glib::VariantTy::STRING));
    let told = sender.clone();
    pull.connect_activate(move |_, word| {
        if let Some(pull) = word.and_then(|word| word.str()).and_then(Pull::parse) {
            told.send(Message::PullApps(pull));
        }
    });
    application.add_action(&pull);
    let overview = gio::SimpleAction::new("overview", Some(glib::VariantTy::BOOLEAN));
    let told = sender.clone();
    overview.connect_activate(move |_, open| {
        if let Some(open) = open.and_then(bool::from_variant) {
            told.send(Message::Overview(open));
        }
    });
    application.add_action(&overview);
    let reveal = gio::SimpleAction::new("reveal-dock", None);
    let told = sender.clone();
    reveal.connect_activate(move |_, _| told.send(Message::RevealAWhile));
    application.add_action(&reveal);
    let risen = gio::SimpleAction::new("dock-risen", Some(glib::VariantTy::DOUBLE));
    let told = sender.clone();
    risen.connect_activate(move |_, rise| {
        if let Some(rise) = rise.and_then(f64::from_variant) {
            #[expect(clippy::cast_possible_truncation, reason = "a distance on a display")]
            told.send(Message::Risen(rise as f32));
        }
    });
    application.add_action(&risen);
}

fn follow(
    shell: &Rc<Shell>,
    settings: Option<&gio::Settings>,
    sender: &Sender<Message>,
) -> Listeners {
    let told = sender.clone();
    let wayland = shell.wayland.connect_changed(move |change| match change {
        Change::Windows => told.send(Message::Windows),
        Change::Moved => told.send(Message::Moved),
        Change::Pictures => told.send(Message::Pictures),
        Change::Workspaces | Change::Copied => {}
    });
    let told = sender.clone();
    let apps = shell
        .apps
        .connect_changed(move || told.send(Message::Refresh));
    let told = sender.clone();
    shell
        .display
        .on_outputs(move |outputs| told.send(Message::Outputs(outputs.to_vec())));
    let settings = settings.map(|settings| {
        let told = sender.clone();
        let handler = settings.connect_changed(None, move |_, _| told.send(Message::Settings));
        (settings.clone(), handler)
    });
    let behaviour = room::behaviour().map(|behaviour| {
        let told = sender.clone();
        let handler = behaviour.connect_changed(None, move |_, key| {
            // A device type of its own has defaults of its own.
            told.send(if key == meridian_device::DEVICE_TYPE {
                Message::Settings
            } else {
                Message::Refresh
            });
        });
        meridian_device::Device::of(Some(&behaviour));
        (behaviour, handler)
    });
    let mobile = crate::mobile::settings().map(|mobile| {
        let told = sender.clone();
        let handler = mobile.connect_changed(None, move |_, _| told.send(Message::Settings));
        (mobile, handler)
    });
    let panel = motion::settings_if_installed(meridian_applets::PANEL_SCHEMA);
    let enabled = panel.as_ref().map(|panel| {
        let told = sender.clone();
        Enabled::new(panel, move || told.send(Message::Refresh))
    });
    let panel = panel.map(|panel| {
        let told = sender.clone();
        let handler = panel.connect_changed(
            Some(meridian_applets::settings::APPLET_SETTINGS),
            move |_, _| told.send(Message::AppletSettings),
        );
        (panel, handler)
    });
    if let Some(enabled) = &enabled {
        sender.send(Message::Enabled(Rc::clone(enabled)));
    }
    let told = sender.clone();
    shell
        .open_card
        .follow(move || told.send(Message::CardMoved));
    let told = sender.clone();
    shell
        .notifications
        .follow(move || told.send(Message::Notified));
    Listeners {
        wayland,
        apps,
        settings,
        behaviour,
        mobile,
        panel,
        _enabled: enabled,
        devices: devices::watch(sender),
        _trash: trash::watch(sender),
    }
}

#[derive(Clone)]
enum Message {
    Windows,
    Moved,
    Notified,
    CardMoved,
    Pictures,
    Refresh,
    Settings,
    HomeSearch,
    AppletSettings,
    Enabled(Rc<Enabled>),
    TrashFull(bool),
    Readings,
    NowPlaying(now_playing::Event),
    Program(String, program::Event),
    AppletSized(String, f32),
    FolderRead(String, Rc<stack::Read>),
    FolderChanged(String),
    Reread(String),
    Outputs(Vec<Output>),
    OnOutput(String),
    Made(WlSurface),
    Sized(f32, f32),
    Shown,
    Covered(bool),
    Behind(f32),
    /// What came onto the dock since it was last told is to show.
    Arrived,
    Pointer(Option<f32>),
    Zoomed,
    Hovered(String, bool),
    Pressed(String),
    Secondary(String),
    Middle(String),
    Wheel(f32, f32),
    MenuClosed,
    Chose(String, Choice),
    Notice(crate::notice::Heard),
    ToggleApps,
    PullApps(Pull),
    Overview(bool),
    RevealAWhile,
    Risen(f32),
    OverAppGrid(bool),
    HideNow,
    Closed(String),
    Landed(String),
    WaitedFor(String),
    Lifted(String, f32, f32),
    Ended,
    PutBack,
    CarriedOver(bool, f32, f32),
    CarriedOff,
    Dropped(meridian_toolkit::DropData, f32, f32),
    Rested(String),
    FileDragged(meridian_toolkit::DragPhase),
}

struct Row {
    sender: Sender<Message>,
    shell: Rc<Shell>,
    settings: Option<gio::Settings>,
    mobile: Option<gio::Settings>,
    app_grid: Rc<AppGrid>,
    home: Rc<Home>,
    enabled: Option<Rc<Enabled>>,
    row: Vec<Item>,
    folders: HashMap<String, Folder>,
    trash_full: bool,
    minimized_order: Vec<u32>,
    shown_here: Vec<u32>,
    outputs: Vec<Output>,
    output: Option<String>,
    surface: Option<WlSurface>,
    surface_size: Option<(Edge, f32, f32)>,
    sent: HashMap<u32, Rect>,
    told_reach: Option<i32>,
    told_grid: Option<(Edge, i32)>,
    shown: bool,
    covered: bool,
    shade: crate::edge::Shade,
    arriving: bool,
    fit: f32,
    grown: f32,
    pointer: Option<f32>,
    zoom: bool,
    zooming: Option<Timer>,
    under: Option<String>,
    hovered: Option<String>,
    menu: Option<String>,
    head_dragged: Option<f32>,
    grid_open: bool,
    visibility: Visibility,
    revealed: bool,
    sunk: f32,
    following: bool,
    hide_timer: Option<Timer>,
    pointer_inside: bool,
    drag_inside: bool,
    in_overview: bool,
    over_app_grid: bool,
    /// The Control Center's card reaches the plate, which gives way to it
    /// whatever it does otherwise.
    under_card: bool,
    timers: HashMap<String, Timer>,
    taken: Option<Taken>,
    lifts: u64,
    gap: Option<Gap>,
    landing: Option<Landing>,
    drop_target: Option<String>,
    monitors: HashMap<String, system_monitor::Choice>,
    readings: Option<monitor::Following>,
    looks: HashMap<String, now_playing::Look>,
    playback: Option<now_playing::Playback<Message>>,
    programs: HashMap<String, program::Applet<Message>>,
}

impl Row {
    fn new(
        sender: Sender<Message>,
        shell: &Rc<Shell>,
        settings: Option<gio::Settings>,
        app_grid: Rc<AppGrid>,
        home: Rc<Home>,
    ) -> Self {
        sender.send(Message::Refresh);
        sender.send(Message::Settings);
        let mut row = Self {
            sender,
            shell: Rc::clone(shell),
            settings,
            mobile: crate::mobile::settings(),
            app_grid,
            home,
            enabled: None,
            row: Vec::new(),
            folders: HashMap::new(),
            trash_full: false,
            minimized_order: Vec::new(),
            shown_here: Vec::new(),
            outputs: shell.display.outputs(),
            output: None,
            surface: None,
            surface_size: None,
            sent: HashMap::new(),
            told_reach: None,
            told_grid: None,
            shown: false,
            covered: false,
            shade: crate::edge::Shade::default(),
            arriving: false,
            fit: 1.0,
            grown: 1.0,
            pointer: None,
            zoom: false,
            zooming: None,
            under: None,
            hovered: None,
            menu: None,
            head_dragged: None,
            grid_open: false,
            visibility: Visibility::Always,
            revealed: true,
            sunk: 0.0,
            following: false,
            hide_timer: None,
            pointer_inside: false,
            drag_inside: false,
            in_overview: false,
            over_app_grid: false,
            under_card: false,
            timers: HashMap::new(),
            taken: None,
            lifts: 0,
            gap: None,
            landing: None,
            drop_target: None,
            monitors: HashMap::new(),
            readings: None,
            looks: HashMap::new(),
            playback: None,
            programs: HashMap::new(),
        };
        row.refresh();
        row
    }

    fn setting_flag(&self, key: &str, fallback: bool) -> bool {
        self.settings
            .as_ref()
            .filter(|settings| motion::has_key(settings, key))
            .map_or(fallback, |settings| settings.boolean(key))
    }

    fn placements(&self) -> Vec<Placement> {
        if self.on_mobile() {
            return vec![Placement::new(Lane::Center, "apps")];
        }
        self.settings
            .as_ref()
            .filter(|settings| motion::has_key(settings, meridian_applets::DOCK_APPLETS))
            .map_or_else(
                || {
                    meridian_applets::DEFAULT_DOCK_APPLETS
                        .map(|instance| Placement::new(Lane::Center, instance))
                        .into()
                },
                meridian_applets::dock_layout,
            )
    }

    fn applets(&self) -> Vec<String> {
        self.placements()
            .into_iter()
            .map(|placement| placement.instance)
            .collect()
    }

    fn has_applet(&self, kind: &str) -> bool {
        self.applets().iter().any(|placed| placed == kind)
    }

    /// The apps pinned to it: on a Mobile display its own few.
    fn pinned(&self) -> Vec<String> {
        let pinned = || self.settings.as_ref().map_or_else(Vec::new, apps::pinned);
        match self.mobile_settings() {
            Some(mobile) => crate::mobile::dock_apps(mobile, pinned),
            None => pinned(),
        }
    }

    fn set_pinned(&self, ids: &[String]) {
        if let Some(mobile) = self.mobile_settings() {
            crate::mobile::set_dock_apps(mobile, ids);
        } else if let Some(settings) = &self.settings {
            apps::set_pinned(settings, ids);
        }
    }

    fn unpin(&self, key: &str) {
        let mut ids = self.pinned();
        ids.retain(|id| id != key);
        self.set_pinned(&ids);
    }

    fn icon_size(&self) -> f32 {
        #[expect(clippy::cast_precision_loss, reason = "icons are small")]
        self.settings
            .as_ref()
            .map_or(48.0, |settings| settings.int("icon-size") as f32)
    }

    fn bounce_height(&self) -> f32 {
        (self.icon_size() * BOUNCE_HEIGHT).ceil()
    }

    /// Icons are drawn this large and scaled down at rest, so that
    /// magnified ones stay sharp.
    fn image_size(&self) -> f32 {
        let icon = self.icon_size();
        match &self.settings {
            Some(settings) if settings.boolean("magnification") => {
                #[expect(clippy::cast_possible_truncation, reason = "a scale near 1")]
                let scale = settings.double("magnification-scale") as f32;
                icon.max(128.0_f32.min((icon * scale).round()))
            }
            _ => icon,
        }
    }

    fn factor(&self) -> f32 {
        self.image_size() / self.icon_size()
    }

    fn sizing(&self) -> Sizing {
        Sizing {
            icon: self.icon_size(),
            image: self.image_size(),
            fit: self.fit,
            grown: self.grown,
            pointer: self.pointer.filter(|_| self.zoom),
            bounce: self.bounce_height(),
            trailing: if self.gap == Some(Gap::End) { 1.0 } else { 0.0 },
        }
    }

    fn pieces(&self) -> Vec<Piece> {
        let (image, factor) = (self.image_size(), self.factor());
        let islands = self.look() == Look::Floating;
        self.row
            .iter()
            .map(|item| {
                let (mut width, height) = item.size(image, factor);
                // Islands part where a line or a Space is, each island
                // padded inside its own plate.
                if islands && item.kind == Kind::Line {
                    width = ISLAND_GAP + 2.0 * layout::PLATE_PADDING;
                } else if islands && item.kind == Kind::Space {
                    width += 2.0 * layout::PLATE_PADDING;
                }
                let (room, gap) = self.room_of(item);
                Piece {
                    width,
                    height,
                    fixed: matches!(item.kind, Kind::Line | Kind::Space),
                    room,
                    gap,
                    lane: item.lane,
                }
            })
            .collect()
    }

    fn outputs_changed(&mut self, outputs: Vec<Output>) {
        let was_mobile = self.on_mobile();
        self.outputs = outputs;
        if self.on_mobile() != was_mobile {
            // Home is told where the dock reaches once it is on the Mobile
            // display.
            self.told_grid = None;
            self.refresh();
            self.apply_visibility();
        }
    }

    fn on_mobile(&self) -> bool {
        self.display().is_some_and(|display| {
            crate::mobile::display(&self.outputs).is_some_and(|mobile| mobile.name == display.name)
        })
    }

    fn mobile_settings(&self) -> Option<&gio::Settings> {
        self.mobile.as_ref().filter(|_| self.on_mobile())
    }

    fn display(&self) -> Option<&Output> {
        self.outputs
            .iter()
            .find(|output| Some(&output.name) == self.output.as_ref())
            .or_else(|| self.outputs.first())
    }

    pub(super) fn edge(&self) -> Edge {
        let portrait = self
            .display()
            .is_some_and(|output| output.height > output.width);
        let key = if portrait {
            "edge-portrait"
        } else {
            "edge-landscape"
        };
        let named = self
            .settings
            .as_ref()
            .filter(|settings| motion::has_key(settings, key))
            .and_then(|settings| {
                meridian_device::value(settings, key)
                    .str()
                    .map(str::to_owned)
            });
        match named.as_deref() {
            Some("left") => Edge::Left,
            Some("right") => Edge::Right,
            _ => Edge::Bottom,
        }
    }

    fn length(&self) -> f32 {
        #[expect(clippy::cast_precision_loss, reason = "displays are well within f32")]
        let (width, height) = self.display().map_or((0.0, 0.0), |output| {
            (output.width as f32, output.height as f32)
        });
        match (self.edge(), self.surface_size) {
            (edge @ (Edge::Left | Edge::Right), Some((along, _, laid)))
                if along == edge && laid > 0.0 =>
            {
                laid
            }
            (Edge::Left | Edge::Right, _) => height,
            (Edge::Top | Edge::Bottom, _) => width,
        }
    }

    fn in_dock_terms(&self, x: f32, y: f32) -> (f32, f32) {
        let thickness = self.height(&self.laid());
        match self.edge() {
            Edge::Left => (y, thickness - x),
            Edge::Right => (y, x),
            Edge::Top | Edge::Bottom => (x, y),
        }
    }

    fn laid(&self) -> Laid {
        layout::lay_out(&self.pieces(), &self.sizing(), self.span())
    }

    /// Whether the dock spans its whole edge: always as a bar along it, as
    /// set otherwise.
    fn whole_edge(&self) -> bool {
        matches!(self.look(), Look::Scheme | Look::Solid(_))
            || self
                .settings
                .as_ref()
                .filter(|settings| motion::has_key(settings, "whole-edge"))
                .is_some_and(|settings| {
                    meridian_device::value(settings, "whole-edge")
                        .get::<bool>()
                        .unwrap_or_default()
                })
    }

    /// Where the plate's ends are on a dock along its whole edge: at the
    /// display's ends for a bar, otherwise in line with tiled windows.
    fn whole_ends(&self) -> (f32, f32) {
        let width = self.length();
        if matches!(self.look(), Look::Scheme | Look::Solid(_)) {
            (0.0, width)
        } else {
            let beside = room::beside(ROW_BELOW);
            (beside, (width - beside).max(beside))
        }
    }

    fn span(&self) -> Span {
        if self.whole_edge() {
            let (start, end) = self.whole_ends();
            Span {
                start: start + layout::PLATE_PADDING,
                end: end - layout::PLATE_PADDING,
                whole: true,
            }
        } else {
            Span {
                start: 0.0,
                end: self.length(),
                whole: false,
            }
        }
    }

    fn height(&self, laid: &Laid) -> f32 {
        ROW_ABOVE
            + laid.headroom
            + laid.rest_height
            + 2.0 * layout::PLATE_PADDING
            + self.row_below()
    }

    fn look(&self) -> Look {
        if let Some(mobile) = self.mobile_settings() {
            let style = match mobile.string("dock-style").as_str() {
                "solid" => "solid",
                _ => "transparent",
            };
            return Look::named(style, &mobile.string("dock-solid-color"));
        }
        let string = |key: &str, fallback: &str| {
            self.settings
                .as_ref()
                .filter(|settings| motion::has_key(settings, key))
                .and_then(|settings| {
                    meridian_device::value(settings, key)
                        .str()
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| fallback.to_owned())
        };
        Look::named(
            &string("style", "floating-bar"),
            &string("solid-color", "#000000"),
        )
    }

    /// How far the plate is from the bottom edge: clear of it while it
    /// floats, above home's search field and the bottom edge's band on a
    /// Mobile display, at it otherwise.
    fn row_below(&self) -> f32 {
        if self.look().floats() {
            ROW_BELOW
        } else if self.on_mobile() {
            crate::mobile::EDGE_BAND + self.home_field_room()
        } else {
            0.0
        }
    }

    fn fit(&mut self) {
        let width = if self.whole_edge() {
            let (start, end) = self.whole_ends();
            end - start
        } else {
            self.length() - 2.0 * ROW_BESIDE
        };
        (self.fit, self.grown) = if width > 0.0 {
            let whole = Sizing {
                fit: 1.0,
                grown: 1.0,
                ..self.sizing()
            };
            layout::fit_into(&self.pieces(), &whole, width)
        } else {
            (1.0, 1.0)
        };
    }

    /// The surface laid out `width` by `height`: on a side, its height is
    /// how long the dock's edge is, so the icons are fitted again.
    fn sized(&mut self, width: f32, height: f32) {
        let sized = Some((self.edge(), width, height));
        if sized != self.surface_size {
            self.surface_size = sized;
            self.fit();
        }
    }

    fn item(&self, key: &str) -> Option<&Item> {
        self.row.iter().find(|item| item.key == key)
    }

    fn item_mut(&mut self, key: &str) -> Option<&mut Item> {
        self.row.iter_mut().find(|item| item.key == key)
    }

    fn windows_of(&self, item: &Item) -> Vec<crate::wayland::Window> {
        let mut windows: Vec<_> = item
            .windows
            .iter()
            .filter_map(|id| self.shell.wayland.window(*id))
            .collect();
        // Most recently focused first; never focused ones newest first.
        windows.sort_by(|a, b| {
            b.last_active
                .cmp(&a.last_active)
                .then_with(|| b.id.cmp(&a.id))
        });
        windows
    }

    fn pressed(&mut self, key: &str) {
        let Some(item) = self.item(key) else {
            return;
        };
        match item.kind {
            Kind::Trash => {
                self.hop(key);
                self.app_grid.close();
                apps::open_uri("trash:///");
            }
            Kind::Stack => self.open_grid(key),
            Kind::Device => {
                self.app_grid.close();
                self.open_device(key);
            }
            Kind::Launcher => {
                self.hovered = None;
                self.app_grid.toggle(self.output.clone());
            }
            Kind::Applet => self.open_menu(key.to_owned()),
            Kind::Program => self.press_program(key, 1),
            Kind::Line | Kind::Space => {}
            Kind::App | Kind::Minimized => self.raise_or_start(key),
        }
    }

    fn rested(&mut self, key: &str) {
        let has_windows = self
            .item(key)
            .is_some_and(|item| !self.windows_of(item).is_empty());
        if has_windows {
            self.raise_or_start(key);
        }
    }

    fn raise_or_start(&mut self, key: &str) {
        self.app_grid.close();
        let Some(item) = self.item(key) else {
            return;
        };
        let windows = self.windows_of(item);
        let wayland = &self.shell.wayland;
        if item.kind == Kind::Minimized {
            if let Some(window) = windows.first() {
                wayland.activate(window.id);
            }
            return;
        }
        if windows.is_empty() {
            self.launch(key, false);
            return;
        }
        // The app's windows come forward together, the one used last on
        // top; if all are minimized only that one comes back. A click never
        // puts an app away, nor starts another copy of it: New Window is in
        // its menu.
        let shown: Vec<_> = windows.iter().filter(|window| !window.minimized).collect();
        if shown.is_empty() {
            wayland.activate(windows[0].id);
            return;
        }
        for window in shown.iter().rev() {
            wayland.activate(window.id);
        }
    }

    fn launch(&mut self, key: &str, new_window: bool) {
        let Some(app) = self.item(key).and_then(|item| item.app.clone()) else {
            return;
        };
        let windows = self.item(key).map_or(0, |item| item.windows.len());
        if let Some(item) = self.item_mut(key) {
            item.launched = Some(Launch {
                at: std::time::Instant::now(),
                windows,
                leaps: None,
            });
        }
        self.timers.insert(
            format!("wait:{key}"),
            self.sender
                .after(LAUNCH_WAIT, Message::WaitedFor(key.to_owned())),
        );
        apps::launch(&app, new_window);
    }

    fn hop(&mut self, key: &str) {
        if let Some(item) = self.item_mut(key) {
            item.launched = Some(Launch {
                at: std::time::Instant::now(),
                windows: 0,
                leaps: Some(1),
            });
        }
        self.landing(key, 1);
    }

    fn land_leap(&mut self, key: &str) {
        let Some(launched) = self.item(key).and_then(|item| item.launched) else {
            return;
        };
        if launched.leaps.is_some() {
            return;
        }
        let period = BOUNCE.as_secs_f64() / motion::speed().max(0.01);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a few leaps"
        )]
        let leaps = (launched.at.elapsed().as_secs_f64() / period)
            .ceil()
            .max(1.0) as u32;
        if let Some(item) = self.item_mut(key) {
            item.launched = Some(Launch {
                leaps: Some(leaps),
                ..launched
            });
        }
        self.timers.remove(&format!("wait:{key}"));
        self.landing(key, leaps);
    }

    fn landing(&mut self, key: &str, leaps: u32) {
        let Some(launched) = self.item(key).and_then(|item| item.launched) else {
            return;
        };
        let period = BOUNCE.as_secs_f64() / motion::speed().max(0.01);
        let ends = Duration::from_secs_f64(period * f64::from(leaps));
        let left = ends.saturating_sub(launched.at.elapsed());
        self.timers.insert(
            format!("leap:{key}"),
            self.sender.after(left, Message::Landed(key.to_owned())),
        );
    }

    fn toggle_apps(&self) {
        if self.on_mobile() {
            session::tell_meridian("home");
        } else {
            self.app_grid.toggle(self.output.clone());
        }
    }

    /// Goes over the app grid while it is open, shown whether or not it
    /// hides otherwise, for the apps to be started from and dragged onto,
    /// and goes as it closes.
    fn show_over_app_grid(&mut self, shown: bool) {
        if std::mem::replace(&mut self.over_app_grid, shown) == shown {
            return;
        }
        if shown {
            self.reveal(true);
        } else {
            self.hide_now();
        }
    }

    fn zoom_to(&mut self, magnified: bool) {
        if std::mem::replace(&mut self.zoom, magnified) == magnified {
            return;
        }
        self.zooming = Some(self.sender.after(
            motion::lingers(meridian_toolkit::Spring::QUICK),
            Message::Zoomed,
        ));
    }

    fn pointed(&mut self, at: Option<f32>) {
        let Some(x) = at else {
            if !std::mem::take(&mut self.pointer_inside) {
                return;
            }
            if self.menu.is_none() {
                self.zoom_to(false);
            }
            self.hovered = None;
            self.hide_soon();
            return;
        };
        if !self.pointer_inside {
            self.pointer_inside = true;
            if self.visibility != Visibility::Always {
                self.reveal(true);
            }
        }
        // An open menu holds the icons at rest, so that it stays by its
        // own, and none grows while one is dragged.
        if self.menu.is_none() && !self.dragging() {
            self.pointer = Some(x);
            self.zoom_to(true);
        }
    }

    fn step(&self, dx: f32, dy: f32) {
        let by = if dy == 0.0 { dx } else { dy };
        dots::step_on(&self.shell.wayland, self.output.as_deref(), by);
    }

    fn settle(&mut self) {
        let laid = self.laid();
        let height = self.height(&laid);
        let bottom = height - self.row_below() - layout::PLATE_PADDING;
        let resting = bottom - laid.rest_height - layout::PLATE_PADDING;
        // How far in from its edge the plate reaches: the app grid keeps
        // clear of it on any edge, the compositor only along the bottom.
        let edge = self.edge();
        let along_bottom = edge == Edge::Bottom;
        #[expect(clippy::cast_possible_truncation, reason = "a distance on a display")]
        let depth = (height - resting).round().max(0.0) as i32;
        if self.told_grid.replace((edge, depth)) != Some((edge, depth)) {
            #[expect(clippy::cast_precision_loss, reason = "a distance on a display")]
            self.app_grid.keep_clear_of_dock(edge, depth as f32);
            if self.on_mobile() {
                #[expect(clippy::cast_precision_loss, reason = "a distance on a display")]
                self.home.keep_clear_of_dock(edge, depth as f32);
            }
        }
        let reach = if along_bottom { depth } else { 0 };
        if self.surface.is_some() && self.told_reach.replace(reach) != Some(reach) {
            session::tell_meridian(&format!("dock-reach {reach}"));
        }
        #[expect(clippy::cast_possible_truncation, reason = "a distance on a display")]
        let shown = (height - resting - self.sunk).round() as i32;
        let plate = self
            .output
            .clone()
            .filter(|_| self.surface.is_some() && shown > 0 && along_bottom)
            .map(|output| (output, shown));
        self.shell.screenshots.dock_shows(plate);
        self.send_rectangles(&laid, bottom);
    }

    fn applet_settings_changed(&mut self) {
        if let Some(panel) = motion::settings_if_installed(meridian_applets::PANEL_SCHEMA) {
            self.programs_take_settings(&panel);
        }
        self.follow_built_ins(&self.applets());
        self.readings_came();
        self.refresh();
    }

    fn hovered(&mut self, key: String, over: bool) {
        if !over {
            self.under.take_if(|under| *under == key);
            self.hovered.take_if(|hovered| *hovered == key);
        } else if self.under.as_ref() != Some(&key) {
            if self.menu.is_none() && !self.dragging() {
                self.hovered = Some(key.clone());
            }
            self.under = Some(key);
        }
    }

    fn overview(&mut self, open: bool) {
        self.in_overview = open;
        if open {
            self.reveal(true);
        } else {
            self.hide_now();
        }
    }

    fn landed(&mut self, key: &str) {
        self.timers.remove(&format!("leap:{key}"));
        if let Some(item) = self.item_mut(key) {
            item.launched = None;
        }
    }
}

impl Component for Row {
    type Message = Message;

    fn choices(&self, session: Choices) -> Choices {
        session.for_shell()
    }

    #[expect(clippy::too_many_lines, reason = "a case for each message")]
    fn update(&mut self, message: Message) {
        match message {
            Message::Windows => {
                self.refresh();
                self.keep_clear();
            }
            Message::Moved => {
                self.keep_clear();
                // Windows go to other workspaces, and workspaces are
                // switched, as their boxes empty and fill.
                if self.setting_flag("current-workspace-only", false)
                    && refresh::here(&self.shell.wayland.windows()) != self.shown_here
                {
                    self.refresh();
                }
            }
            Message::Pictures => self.show_pictures(),
            Message::Refresh => self.refresh(),
            Message::Settings => {
                self.refresh();
                self.apply_visibility();
            }
            Message::HomeSearch => self.open_search(),
            Message::AppletSettings => self.applet_settings_changed(),
            Message::Readings => self.readings_came(),
            Message::NowPlaying(event) => self.now_playing(event),
            Message::Program(key, event) => self.program_heard(&key, event),
            Message::AppletSized(key, width) => self.applet_sized(&key, width),
            Message::Enabled(enabled) => {
                self.enabled = Some(enabled);
                self.refresh();
            }
            Message::TrashFull(full) => {
                self.trash_full = full;
                self.refresh();
            }
            Message::FolderRead(key, read) => self.folder_read(&key, read),
            Message::FolderChanged(key) => self.folder_changed(&key),
            Message::Reread(key) => self.read_folder_now(&key),
            Message::Outputs(outputs) => self.outputs_changed(outputs),
            Message::OnOutput(output) => {
                self.app_grid.go_on(output.clone());
                self.output = Some(output);
            }
            Message::Sized(width, height) => self.sized(width, height),
            Message::Made(surface) => {
                self.surface = Some(surface);
                self.sent.clear();
            }
            Message::Shown => {
                self.shown = true;
                crate::program::shell_shown();
            }
            Message::Behind(light) => self.shade = self.shade.after(light),
            Message::Covered(covered) => {
                self.covered = covered;
                for applet in self.programs.values() {
                    applet.program().set_visible(!covered);
                }
            }
            Message::Arrived => {
                self.arriving = false;
                for item in &mut self.row {
                    item.coming = false;
                }
            }
            Message::Pointer(at) => self.pointed(at),
            Message::Zoomed => self.zooming = None,
            Message::Hovered(key, over) => self.hovered(key, over),
            Message::Pressed(key) => self.pressed(&key),
            Message::Rested(key) => self.rested(&key),
            Message::Secondary(key) => self.open_menu(key),
            Message::Middle(key) => match self.item(&key).map(|item| item.kind) {
                Some(Kind::App) => self.launch(&key, true),
                Some(Kind::Applet) => self.play_pause(&key),
                Some(Kind::Program) => self.press_program(&key, 2),
                _ => {}
            },
            Message::Wheel(dx, dy) => self.step(dx, dy),
            Message::MenuClosed | Message::FileDragged(meridian_toolkit::DragPhase::Began) => {
                self.menu_closed();
            }
            Message::Chose(key, choice) => self.chose(&key, choice),
            Message::Notice(heard) => self.notice_heard(heard),
            Message::ToggleApps => self.toggle_apps(),
            Message::PullApps(pull) => self.app_grid.pull(pull),
            Message::Overview(open) => self.overview(open),
            Message::RevealAWhile => self.reveal_a_while(),
            Message::Risen(rise) => self.follow_finger(rise),
            Message::OverAppGrid(shown) => self.show_over_app_grid(shown),
            Message::CardMoved => self.give_way_to_card(),
            Message::HideNow => self.hide_now(),
            Message::Closed(key) => self.closed(&key),
            Message::Landed(key) => self.landed(&key),
            Message::WaitedFor(key) => self.land_leap(&key),
            Message::Lifted(key, x, y) => self.lift(&key, x, y),
            Message::Ended => self.put_down(),
            Message::FileDragged(_) | Message::Notified => {}
            Message::PutBack => self.put_back(),
            Message::CarriedOver(app, x, y) => self.carried_over(app, x, y),
            Message::CarriedOff => self.carried_off(),
            Message::Dropped(dropped, x, y) => self.dropped(dropped, x, y),
        }
        self.settle();
    }

    fn view(&self, cx: &Context) -> Vec<Surface<Message>> {
        let style = cx.style();
        vec![self.surface_view(style)]
    }
}

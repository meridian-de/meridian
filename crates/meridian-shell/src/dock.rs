//! The bar of apps at the bottom of a display: Show Apps, the apps pinned
//! to it and the others that have windows open, then the windows
//! minimized, then the applets, the folders, the drives plugged in and the
//! Trash. Clicking an app
//! starts it or brings its windows forward.

mod actions;
mod built_ins;
mod devices;
mod dot;
mod items;
mod preview;
mod programs;
mod row;
mod shuffle;
mod stack;
mod trash;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fmt::Write,
    rc::Rc,
};

use adw::prelude::*;
use gdk_wayland::prelude::*;
use gtk::{gdk, graphene, gsk};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use self::{
    items::{Item, Kind},
    row::DockRow,
};
use crate::{
    Shell,
    app_grid::AppGrid,
    apps::{self, Apps},
    control_center::parts::set_class,
    menu,
    motion::{self, Spring, Sprung},
    panel::workspaces,
    program::Enabled,
    room, session,
    wayland::{Change, ListenerId, Rect, Window},
};
use meridian_glass::{Corners, Tier};
use meridian_i18n::gettext;

const WINDOW_KEY: &str = "window:";
const MINIMIZED_KEY: &str = "minimized:";
const STACK_KEY: &str = "stack:";
const LAUNCHER_KEY: &str = "launcher:";
const TRASH_KEY: &str = "trash:";
const PROGRAM_KEY: &str = "program:";
const APPLET_KEY: &str = "applet:";
const HIDE_DELAY_MSEC: u64 = 400;
const REVEALED_MSEC: u64 = 3000;
const SPACING: f64 = 2.0;
const PLATE_PADDING: i32 = 4;
const REACH: f64 = 2.5;
const BOUNCE_HEIGHT: f64 = 0.4;
const BOUNCE_MSEC: u32 = 700;
const LAUNCH_USEC: i64 = 10_000_000;
/// A symbolic icon for Show Apps, in a square as large as an icon.
const GLYPH_SIZE: f64 = 0.8;
/// How many characters of a menu's item show, of a long window title say,
/// before the rest is cut off.
const MENU_CHARS: i32 = 36;

const STYLE: &str = include_str!("dock/dock.css");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Visibility {
    Always,
    Autohide,
    Dodge,
}

struct Slot {
    widget: gtk::Widget,
    separator: bool,
    width: i32,
    height: i32,
    scale: f64,
    x: f64,
    lift: f64,
    gap: f64,
}

struct Layout {
    slots: Vec<Slot>,
    rest_width: f64,
    rest_height: i32,
    headroom: i32,
    trailing_gap: f64,
    widest: f64,
}

struct Arrival {
    shown: Sprung,
    coming: bool,
}

/// Where what leaves the row with its room kept a moment has faded, and
/// where its room has closed after: past 1, where it is in.
const EMPTIED: f64 = 2.0;
const CLOSED: f64 = 3.0;

const ROOM_IN: f64 = 0.6;
const SHOWS_FROM: f64 = 0.35;

fn place(shown: f64) -> (f64, f64) {
    if shown <= 1.0 && motion::reduced() {
        // Asked for less motion, its room is there or not, and it fades.
        (f64::from(u8::from(shown > 0.0)), shown.clamp(0.0, 1.0))
    } else if shown <= 1.0 {
        (
            (shown / ROOM_IN).clamp(0.0, 1.0),
            ((shown - SHOWS_FROM) / (1.0 - SHOWS_FROM)).clamp(0.0, 1.0),
        )
    } else if shown <= EMPTIED {
        (1.0, EMPTIED - shown)
    } else if motion::reduced() {
        (f64::from(u8::from(shown < CLOSED)), 0.0)
    } else {
        ((CLOSED - shown).max(0.0), 0.0)
    }
}

struct Landing {
    widget: gtk::Widget,
    let_go: (f64, f64),
    from: Cell<Option<(f64, f64)>>,
    along: Sprung,
}

struct Wanted {
    key: String,
    app: Option<gio_unix::DesktopAppInfo>,
    pinned: bool,
    windows: Vec<u32>,
}

pub struct Dock {
    shell: Rc<Shell>,
    settings: Option<gio::Settings>,
    app_grid: Rc<AppGrid>,
    window: gtk::Window,
    row: DockRow,
    plate: gtk::Box,
    separators: RefCell<Vec<(String, gtk::Separator)>>,
    apps_end: RefCell<Option<gtk::Widget>>,
    show_apps: RefCell<Option<Rc<Item>>>,
    trash: RefCell<Option<Rc<Item>>>,
    trash_monitor: RefCell<Option<gio::FileMonitor>>,
    sizes: gtk::CssProvider,
    sizes_factor: Cell<f64>,
    fit: Cell<f64>,
    items: RefCell<Vec<Rc<Item>>>,
    minimized: RefCell<Vec<Rc<Item>>>,
    stacks: RefCell<Vec<Rc<Item>>>,
    devices: RefCell<Vec<Rc<Item>>>,
    programs: RefCell<Vec<Rc<Item>>>,
    built_ins: RefCell<Vec<Rc<Item>>>,
    minimized_order: RefCell<Vec<u32>>,
    shown_here: RefCell<Vec<u32>>,
    sent: RefCell<HashMap<u32, Rect>>,
    visibility: Cell<Visibility>,
    told_reach: Cell<Option<i32>>,
    revealed: Cell<bool>,
    pointer_inside: Cell<bool>,
    drag_inside: Cell<bool>,
    menu_open: Cell<bool>,
    in_overview: Cell<bool>,
    over_app_grid: Cell<bool>,
    hide_timeout: RefCell<Option<glib::SourceId>>,
    sunk: Sprung,
    arrivals: RefCell<HashMap<gtk::Widget, Arrival>>,
    pointer_x: Cell<f64>,
    zoom: Sprung,
    zoom_in: Cell<bool>,
    bouncing: RefCell<Option<gtk::TickCallbackId>>,
    dropped_here: Cell<bool>,
    carried: RefCell<Option<(gtk::Widget, Arrival)>>,
    keeps_place: Cell<bool>,
    grab: Cell<(f64, f64)>,
    let_go: Cell<Option<(f64, f64)>>,
    landing: RefCell<Option<Landing>>,
    gap: RefCell<Option<gtk::Widget>>,
    gaps: RefCell<HashMap<gtk::Widget, Arrival>>,
    exclusive: Cell<Option<i32>>,
    input_area: Cell<Option<(i32, i32, i32, i32)>>,
    launcher_icon: RefCell<String>,
    listeners: RefCell<Listeners>,
    enabled: RefCell<Option<Rc<Enabled>>>,
}

#[derive(Default)]
struct Listeners {
    wayland: Option<ListenerId>,
    apps: Option<u64>,
    settings: Option<glib::SignalHandlerId>,
    behaviour: Option<(gio::Settings, glib::SignalHandlerId)>,
    panel: Option<(gio::Settings, glib::SignalHandlerId)>,
    devices: Option<(gio::VolumeMonitor, Vec<glib::SignalHandlerId>)>,
    clock: Option<(gdk::FrameClock, glib::SignalHandlerId)>,
}

impl Dock {
    /// The dock, on the display the compositor puts panels on, with the
    /// apps Show Apps opens, also on Meridian's shortcut for it.
    pub fn install(shell: &Rc<Shell>, application: &adw::Application) -> Rc<Self> {
        let settings = motion::settings_if_installed("org.meridian.dock");
        if settings.is_none() {
            tracing::warn!("org.meridian.dock is not installed, so nothing can be pinned");
        }
        motion::add_timed_style(STYLE);
        let app_grid = AppGrid::new(shell, application, settings.as_ref());
        let dock = Self::new(shell, application, settings.as_ref(), &app_grid);
        let show_apps = gio::SimpleAction::new("show-apps", None);
        let weak = Rc::downgrade(&dock);
        show_apps.connect_activate(move |_, _| {
            if let Some(dock) = weak.upgrade() {
                dock.toggle_apps();
            }
        });
        application.add_action(&show_apps);
        let overview = gio::SimpleAction::new("overview", Some(glib::VariantTy::BOOLEAN));
        let weak = Rc::downgrade(&dock);
        overview.connect_activate(move |_, open| {
            if let (Some(dock), Some(open)) = (weak.upgrade(), open.and_then(bool::from_variant)) {
                dock.in_overview.set(open);
                if open {
                    dock.reveal(true);
                } else if dock.visibility.get() != Visibility::Always {
                    dock.keep_clear();
                }
            }
        });
        application.add_action(&overview);
        let reveal = gio::SimpleAction::new("reveal-dock", None);
        let weak = Rc::downgrade(&dock);
        reveal.connect_activate(move |_, _| {
            if let Some(dock) = weak.upgrade() {
                dock.reveal_a_while();
            }
        });
        application.add_action(&reveal);
        let risen = gio::SimpleAction::new("dock-risen", Some(glib::VariantTy::DOUBLE));
        let weak = Rc::downgrade(&dock);
        risen.connect_activate(move |_, rise| {
            if let (Some(dock), Some(rise)) = (weak.upgrade(), rise.and_then(f64::from_variant)) {
                dock.follow_finger(rise);
            }
        });
        application.add_action(&risen);
        let weak = Rc::downgrade(&dock);
        app_grid.connect_shown(move |shown| {
            if let Some(dock) = weak.upgrade() {
                dock.show_over_app_grid(shown);
            }
        });
        dock
    }

    /// Goes over the app grid while it is open, shown whether or not it
    /// hides otherwise, for the apps to be started from and dragged onto.
    fn show_over_app_grid(self: &Rc<Self>, shown: bool) {
        if self.over_app_grid.replace(shown) == shown {
            return;
        }
        // Moved to another layer, it goes over what is on that one.
        self.window
            .set_layer(if shown { Layer::Overlay } else { Layer::Top });
        if shown {
            self.reveal(true);
        } else if self.visibility.get() != Visibility::Always {
            self.keep_clear();
        }
    }

    fn new(
        shell: &Rc<Shell>,
        application: &adw::Application,
        settings: Option<&gio::Settings>,
        app_grid: &Rc<AppGrid>,
    ) -> Rc<Self> {
        let window = gtk::Window::builder()
            .application(application)
            .title(gettext("Dock"))
            .css_classes(["dock"])
            .build();
        window.init_layer_shell();
        window.set_namespace(Some("dock"));
        window.set_layer(Layer::Top);
        // Along all of the bottom edge, so that the window keeps its size as
        // icons come and go; the plate is laid out in its middle.
        for edge in [Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        // Taking the keyboard would take the focus from the window whose
        // icon is clicked, so the click could not tell that it had it.
        window.set_keyboard_mode(KeyboardMode::None);

        let sizes = gtk::CssProvider::new();
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &sizes,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let row = DockRow::new();
        let plate = gtk::Box::builder().css_classes(["dock-plate"]).build();
        row.place(&plate, None);
        window.set_child(Some(&row));
        let (sunk, zoom) = (laid_out_anew(&row, &window), laid_out_anew(&row, &window));

        let dock = Rc::new(Self {
            shell: Rc::clone(shell),
            settings: settings.cloned(),
            app_grid: Rc::clone(app_grid),
            window,
            row,
            plate,
            separators: RefCell::default(),
            apps_end: RefCell::default(),
            show_apps: RefCell::default(),
            trash: RefCell::default(),
            trash_monitor: RefCell::default(),
            sizes,
            sizes_factor: Cell::new(0.0),
            fit: Cell::new(1.0),
            items: RefCell::default(),
            minimized: RefCell::default(),
            stacks: RefCell::default(),
            devices: RefCell::default(),
            programs: RefCell::default(),
            built_ins: RefCell::default(),
            minimized_order: RefCell::default(),
            shown_here: RefCell::default(),
            sent: RefCell::default(),
            visibility: Cell::new(Visibility::Always),
            told_reach: Cell::new(None),
            revealed: Cell::new(true),
            pointer_inside: Cell::new(false),
            drag_inside: Cell::new(false),
            menu_open: Cell::new(false),
            in_overview: Cell::new(false),
            over_app_grid: Cell::new(false),
            hide_timeout: RefCell::default(),
            sunk,
            arrivals: RefCell::default(),
            pointer_x: Cell::new(0.0),
            zoom,
            zoom_in: Cell::new(false),
            bouncing: RefCell::default(),
            dropped_here: Cell::new(false),
            carried: RefCell::default(),
            keeps_place: Cell::new(false),
            grab: Cell::default(),
            let_go: Cell::default(),
            landing: RefCell::default(),
            gap: RefCell::default(),
            gaps: RefCell::default(),
            exclusive: Cell::new(None),
            input_area: Cell::new(None),
            launcher_icon: RefCell::default(),
            listeners: RefCell::default(),
            enabled: RefCell::default(),
        });
        dock.row.set_dock(Rc::downgrade(&dock));
        dock.build();
        dock
    }

    fn watch_applets(self: &Rc<Self>) -> Option<(gio::Settings, glib::SignalHandlerId)> {
        let panel = motion::settings_if_installed(meridian_applets::PANEL_SCHEMA)?;
        let weak = Rc::downgrade(self);
        let handler = panel.connect_changed(
            Some(meridian_applets::settings::APPLET_SETTINGS),
            move |panel, _| {
                if let Some(dock) = weak.upgrade() {
                    dock.programs_take_settings(panel);
                    dock.built_ins_take_settings(panel);
                }
            },
        );
        let weak = Rc::downgrade(self);
        self.enabled.replace(Some(Enabled::new(&panel, move || {
            if let Some(dock) = weak.upgrade() {
                dock.refresh();
            }
        })));
        Some((panel, handler))
    }

    fn build(self: &Rc<Self>) {
        if !self.shell.wayland.manages_windows() {
            tracing::warn!(
                "the compositor does not let the dock manage windows, so it only starts apps"
            );
        }
        workspaces::step_on_scroll(&self.shell.wayland, &self.window);
        let show_apps = self.make_item(LAUNCHER_KEY.to_owned(), Kind::Launcher);
        show_apps.image.add_css_class("dock-show-apps");
        show_apps.set_name(&gettext("Show Apps"));
        self.show_apps.replace(Some(show_apps));
        let trash = self.make_item(TRASH_KEY.to_owned(), Kind::Trash);
        trash.set_name(&gettext("Trash"));
        self.trash.replace(Some(Rc::clone(&trash)));
        self.watch_trash(&trash);
        self.shell
            .glass
            .make(&self.plate, Corners::Radius(24), Tier::Bar);
        self.accept_drops();
        self.open_gaps_for_drags();
        self.add_actions();
        self.follow_pointer();

        let weak = Rc::downgrade(self);
        self.window.connect_realize(move |window| {
            let (Some(dock), Some(clock)) = (weak.upgrade(), window.frame_clock()) else {
                return;
            };
            let weak = Rc::downgrade(&dock);
            let handler = clock.connect_after_paint(move |_| {
                if let Some(dock) = weak.upgrade() {
                    dock.settle();
                    dock.send_rectangles();
                }
            });
            dock.listeners.borrow_mut().clock = Some((clock, handler));
        });

        let weak = Rc::downgrade(self);
        self.window.connect_unmap(move |_| {
            if let Some(dock) = weak.upgrade()
                && dock.told_reach.replace(None).is_some()
            {
                session::tell_meridian("dock-reach 0");
            }
        });

        let mut listeners = self.listeners.borrow_mut();
        let weak = Rc::downgrade(self);
        listeners.wayland = Some(self.shell.wayland.connect_changed(move |change| {
            let Some(dock) = weak.upgrade() else {
                return;
            };
            match change {
                Change::Windows => {
                    dock.refresh();
                    dock.keep_clear();
                }
                Change::Moved => {
                    dock.keep_clear();
                    dock.send_rectangles();
                    // Windows go to other workspaces, and workspaces are
                    // switched, as their boxes empty and fill.
                    if dock.setting_flag("current-workspace-only", false)
                        && here(&dock.shell.wayland.windows()) != *dock.shown_here.borrow()
                    {
                        dock.refresh();
                    }
                }
                Change::Pictures => dock.show_pictures(),
                Change::Workspaces | Change::Copied => {}
            }
        }));
        let weak = Rc::downgrade(self);
        listeners.apps = Some(self.shell.apps.connect_changed(move || {
            if let Some(dock) = weak.upgrade() {
                dock.refresh();
            }
        }));
        if let Some(settings) = &self.settings {
            let weak = Rc::downgrade(self);
            listeners.settings = Some(settings.connect_changed(None, move |_, _| {
                if let Some(dock) = weak.upgrade() {
                    dock.refresh();
                    dock.apply_visibility();
                }
            }));
        }
        if let Some(behaviour) = room::behaviour() {
            let weak = Rc::downgrade(self);
            let handler = behaviour.connect_changed(None, move |_, _| {
                if let Some(dock) = weak.upgrade() {
                    dock.settle();
                }
            });
            listeners.behaviour = Some((behaviour, handler));
        }
        listeners.panel = self.watch_applets();
        listeners.devices = Some(self.watch_devices());
        drop(listeners);
        self.refresh();
        self.apply_visibility();
        self.window.present();
    }

    fn apps(&self) -> &Apps {
        &self.shell.apps
    }

    fn setting_flag(&self, key: &str, fallback: bool) -> bool {
        self.settings
            .as_ref()
            .filter(|settings| motion::has_key(settings, key))
            .map_or(fallback, |settings| settings.boolean(key))
    }

    fn applets(&self) -> Vec<String> {
        self.settings
            .as_ref()
            .filter(|settings| motion::has_key(settings, meridian_applets::DOCK_APPLETS))
            .map_or_else(
                || {
                    meridian_applets::DEFAULT_DOCK_APPLETS
                        .map(String::from)
                        .into()
                },
                |settings| {
                    settings
                        .strv(meridian_applets::DOCK_APPLETS)
                        .iter()
                        .map(ToString::to_string)
                        .collect()
                },
            )
    }

    fn has_applet(&self, kind: &str) -> bool {
        self.applets().iter().any(|placed| placed == kind)
    }

    fn pinned(&self) -> Vec<String> {
        self.settings.as_ref().map_or_else(Vec::new, apps::pinned)
    }

    fn set_pinned(&self, ids: &[String]) {
        if let Some(settings) = &self.settings {
            apps::set_pinned(settings, ids);
        }
    }

    fn over_trash(&self, x: f64) -> bool {
        self.trash
            .borrow()
            .as_ref()
            .filter(|trash| trash.button.is_mapped())
            .and_then(|trash| trash.button.compute_bounds(&self.row))
            .is_some_and(|bounds| {
                let middle = f64::from(bounds.x() + bounds.width() / 2.0);
                if self.row.direction() == gtk::TextDirection::Rtl {
                    x < middle
                } else {
                    x > middle
                }
            })
    }

    fn unpin(&self, key: &str) {
        let mut ids = self.pinned();
        ids.retain(|id| id != key);
        self.set_pinned(&ids);
    }

    fn icon_size(&self) -> i32 {
        self.settings
            .as_ref()
            .map_or(48, |settings| settings.int("icon-size"))
    }

    fn bounce_height(&self) -> i32 {
        (f64::from(self.icon_size()) * BOUNCE_HEIGHT).ceil() as i32
    }

    /// Icons are drawn this large and scaled down at rest, so that
    /// magnified ones stay sharp.
    fn image_size(&self) -> i32 {
        let icon = self.icon_size();
        match &self.settings {
            Some(settings) if settings.boolean("magnification") => {
                let scale = settings.double("magnification-scale");
                icon.max(128.min((f64::from(icon) * scale).round() as i32))
            }
            _ => icon,
        }
    }

    fn rest_scale(&self) -> f64 {
        f64::from(self.icon_size()) / f64::from(self.image_size()) * self.fit.get()
    }

    fn all_items(&self) -> Vec<Rc<Item>> {
        [
            &self.items,
            &self.minimized,
            &self.stacks,
            &self.devices,
            &self.programs,
            &self.built_ins,
        ]
        .into_iter()
        .flat_map(|items| items.borrow().clone())
        .chain(self.show_apps.borrow().clone())
        .chain(self.trash.borrow().clone())
        .collect()
    }

    fn app_at(&self, x: f64) -> Option<Rc<Item>> {
        self.lay_out(self.row.width())
            .slots
            .iter()
            .filter(|slot| {
                !slot.separator
                    && (slot.x..slot.x + f64::from(slot.width) * slot.scale).contains(&x)
            })
            .find_map(|slot| self.item_of(&slot.widget))
            .filter(|item| item.kind == Kind::App && item.app.borrow().is_some())
    }

    fn open_with(self: &Rc<Self>, item: &Rc<Item>, files: &[gio::File]) {
        let Some(app) = item.app.borrow().clone() else {
            return;
        };
        self.hop(item);
        apps::open_with(&app, files, &WidgetExt::display(&self.window));
    }

    fn item_of(&self, widget: &gtk::Widget) -> Option<Rc<Item>> {
        self.all_items()
            .into_iter()
            .find(|item| item.button.upcast_ref::<gtk::Widget>() == widget)
    }

    fn lay_out(&self, width: i32) -> Layout {
        let rest = self.rest_scale();
        let mut layout = Layout {
            slots: Vec::new(),
            rest_width: 0.0,
            rest_height: 0,
            headroom: 0,
            trailing_gap: 0.0,
            widest: 0.0,
        };
        let mut tallest = 0;
        let gap_width = if self.gaps.borrow().is_empty() {
            0.0
        } else {
            self.items.borrow().first().map_or(0.0, |item| {
                let (_, width, _, _) = item.button.measure(gtk::Orientation::Horizontal, -1);
                f64::from(width) * rest + SPACING
            })
        };
        for child in self.row.children() {
            if child == *self.plate.upcast_ref::<gtk::Widget>() || !child.should_layout() {
                continue;
            }
            let separator = child.is::<gtk::Separator>();
            let (_, width, _, _) = child.measure(gtk::Orientation::Horizontal, -1);
            let (_, height, _, _) = child.measure(gtk::Orientation::Vertical, -1);
            let presence = self.presence(&child);
            let scale = if separator { presence } else { rest * presence };
            if !separator {
                tallest = tallest.max(height);
                layout.widest = layout.widest.max(f64::from(width));
            }
            if !layout.slots.is_empty() {
                layout.rest_width += SPACING * presence;
            }
            let gap = gap_width * self.gap_before(&child);
            layout.rest_width += gap;
            let x = layout.rest_width;
            layout.rest_width += f64::from(width) * scale;
            layout.slots.push(Slot {
                widget: child,
                separator,
                width,
                height,
                scale,
                x,
                lift: 0.0,
                gap,
            });
        }
        layout.trailing_gap = gap_width * self.gap_before(self.plate.upcast_ref());
        layout.rest_width += layout.trailing_gap;
        layout.rest_height = (f64::from(tallest) * rest).ceil() as i32;
        // Room for an icon grown under the pointer to bounce too.
        layout.headroom = tallest - layout.rest_height + self.bounce_height();
        // With nothing pinned or open, or the one icon there dragged away,
        // the plate stays an icon's size, for apps to be dropped on.
        layout.rest_width = layout.rest_width.max(f64::from(self.icon_size()));
        if layout.slots.is_empty() {
            layout.rest_height = self.icon_size();
        }
        if self.zoom.value() > 0.0 && rest < self.fit.get() {
            self.magnify(&mut layout, rest);
        }
        let left = (f64::from(width) - layout.rest_width) / 2.0;
        let now = glib::monotonic_time();
        let leap = f64::from(motion::at_speed(BOUNCE_MSEC)) * 1000.0;
        for slot in &mut layout.slots {
            slot.x += left;
            if let Some(launched) = self
                .item_of(&slot.widget)
                .and_then(|item| item.launched_at.get())
            {
                let along = (now - launched) as f64 / leap;
                let bounce = along - along.floor();
                // Up and down as a thrown thing goes.
                slot.lift = f64::from(self.bounce_height()) * 4.0 * bounce * (1.0 - bounce);
            }
        }
        layout
    }

    fn magnify(&self, layout: &mut Layout, rest: f64) {
        let pointer =
            (self.pointer_x.get() + layout.rest_width / 2.0).clamp(0.0, layout.rest_width);
        let mut x = 0.0;
        let mut offset = None;
        for slot in &mut layout.slots {
            x += slot.gap;
            let rest_width = f64::from(slot.width) * slot.scale;
            if !slot.separator {
                let reach = REACH * rest_width;
                let distance = (pointer - (slot.x + rest_width / 2.0)).abs();
                if distance < reach {
                    slot.scale += (self.fit.get() - rest)
                        * self.zoom.value()
                        * ((std::f64::consts::PI * distance / reach).cos() + 1.0)
                        / 2.0;
                }
            }
            let shown = f64::from(slot.width) * slot.scale;
            if offset.is_none() && pointer <= slot.x + rest_width {
                let along = ((pointer - slot.x) / rest_width).clamp(0.0, 1.0);
                offset = Some(pointer - (x + along * shown));
            }
            slot.x = x;
            x += shown + SPACING;
        }
        let offset = offset.unwrap_or(pointer - (x - SPACING));
        for slot in &mut layout.slots {
            slot.x += offset;
        }
    }

    fn measure(&self, orientation: gtk::Orientation) -> (i32, i32) {
        if orientation == gtk::Orientation::Horizontal {
            (0, self.wanted_width())
        } else {
            let layout = self.lay_out(0);
            let height = layout.headroom + layout.rest_height + 2 * PLATE_PADDING;
            (height, height)
        }
    }

    /// As wide as the plate gets at most, whichever end the pointer is at,
    /// so that magnifying never resizes the window.
    fn wanted_width(&self) -> i32 {
        let layout = self.lay_out(0);
        let spread = (REACH + 1.0) * (self.fit.get() - self.rest_scale()) * layout.widest;
        (layout.rest_width + 2.0 * spread).ceil() as i32 + 2 * PLATE_PADDING
    }

    fn fit_into(&self, width: i32) -> bool {
        let before = self.fit.replace(1.0);
        if self.wanted_width() > width {
            // The plate is not quite in proportion to its icons, its spacing
            // and padding staying as they are: found by halving.
            let (mut fits, mut over) = (0.0, 1.0);
            for _ in 0..12 {
                let middle = f64::midpoint(fits, over);
                self.fit.set(middle);
                if self.wanted_width() > width {
                    over = middle;
                } else {
                    fits = middle;
                }
            }
            self.fit.set(fits);
        }
        (self.fit.get() - before).abs() > 1e-3
    }

    fn allocate(self: &Rc<Self>, width: i32, height: i32) {
        if self.fit_into(width) {
            // Icons shrunk or grown take less or more of the height too.
            glib::idle_add_local_once(glib::clone!(
                #[weak(rename_to = dock)]
                self,
                move || dock.row.queue_resize()
            ));
        }
        let layout = self.lay_out(width);
        let bottom = height - PLATE_PADDING;
        let top = bottom - layout.rest_height;
        let sunk = self.sunk.value();
        let at = |x: f64, y: f64| {
            Some(
                gsk::Transform::new().translate(&graphene::Point::new(x as f32, (y + sunk) as f32)),
            )
        };
        let (left, right) = if let (Some(first), Some(last)) =
            (layout.slots.first(), layout.slots.last())
        {
            (
                (first.x - first.gap).floor() as i32 - PLATE_PADDING,
                (last.x + f64::from(last.width) * last.scale + layout.trailing_gap).ceil() as i32
                    + PLATE_PADDING,
            )
        } else {
            let left = ((f64::from(width) - layout.rest_width) / 2.0) as i32 - PLATE_PADDING;
            (left, left + layout.rest_width as i32 + 2 * PLATE_PADDING)
        };
        let least = layout.rest_width.ceil() as i32 + 2 * PLATE_PADDING;
        let (left, right) = if right - left < least {
            let left = (width - least) / 2;
            (left, left + least)
        } else {
            (left, right)
        };
        self.plate.allocate(
            right - left,
            layout.rest_height + 2 * PLATE_PADDING,
            -1,
            at(f64::from(left), f64::from(top - PLATE_PADDING)),
        );
        for slot in &layout.slots {
            if slot.separator {
                slot.widget.allocate(
                    slot.width,
                    layout.rest_height,
                    -1,
                    at(slot.x.round(), f64::from(top)),
                );
                continue;
            }
            let y = f64::from(bottom) - f64::from(slot.height) * slot.scale - slot.lift;
            let (dx, dy) = self.landing_offset(slot, y);
            let transform = at(slot.x + dx, y + dy)
                .map(|moved| moved.scale(slot.scale as f32, slot.scale as f32));
            slot.widget.allocate(slot.width, slot.height, -1, transform);
            // Buttons do not move their popovers along with them.
            for child in std::iter::successors(slot.widget.first_child(), gtk::Widget::next_sibling)
            {
                if let Some(popover) = child.downcast_ref::<gtk::Popover>()
                    && popover.is_visible()
                {
                    popover.present();
                }
            }
        }
    }

    fn zoom_to(self: &Rc<Self>, magnified: bool) {
        if magnified == self.zoom_in.get() {
            return;
        }
        self.zoom_in.set(magnified);
        self.zoom
            .to(if magnified { 1.0 } else { 0.0 }, Spring::QUICK, || ());
    }

    fn tell_reach(&self, height: i32) {
        let Some(plate) = self.plate.compute_bounds(&self.window) else {
            return;
        };
        let resting = f64::from(plate.y()) - self.sunk.value();
        let reach = (f64::from(height) - resting).round().max(0.0) as i32;
        if self.told_reach.replace(Some(reach)) != Some(reach) {
            session::tell_meridian(&format!("dock-reach {reach}"));
        }
    }

    fn settle(&self) {
        let Some(surface) = self.window.surface() else {
            return;
        };
        let (width, height) = (self.window.width(), self.window.height());
        self.tell_reach(height);
        let exclusive = if self.visibility.get() == Visibility::Always {
            let margin = self
                .row
                .compute_bounds(&self.window)
                .map_or(0, |bounds| bounds.y().round() as i32);
            height - self.lay_out(self.row.width()).headroom - room::given_to_tiles(margin)
        } else {
            0
        };
        if self.exclusive.replace(Some(exclusive)) != Some(exclusive) {
            self.window.set_exclusive_zone(exclusive);
        }
        let mut area = (0, 0, width, height);
        if self.pointer_inside.get() || self.gap.borrow().is_some() {
            // As wide as the plate gets while icons grow under the pointer,
            // or move apart for one dragged.
            let span = self.wanted_width().min(width);
            area = ((width - span) / 2, 0, span, height);
        } else if let Some(plate) = self.plate.compute_bounds(&self.window) {
            // A hidden dock leaves the bottom row of the display for the
            // pointer to find.
            let top = (plate.y().floor() as i32).clamp(0, (height - 1).max(0));
            area = (
                plate.x().floor() as i32,
                top,
                plate.width().ceil() as i32,
                height - top,
            );
        }
        if self.input_area.replace(Some(area)) != Some(area) {
            let region = gtk::cairo::Region::create_rectangle(&gtk::cairo::RectangleInt::new(
                area.0, area.1, area.2, area.3,
            ));
            surface.set_input_region(Some(&region));
            // The region goes out with the next frame drawn, and sliding
            // draws none.
            self.window.queue_draw();
        }
    }

    /// The apps to show, pinned ones first, then the ones with windows in
    /// the order they came; and the minimized windows, in the order they
    /// were minimized. As set, only the windows on the workspace shown
    /// count, and an app that cannot have another window goes while all
    /// its windows are minimized, pinned or not, when their pictures are on
    /// the dock to stand for it.
    fn wanted(&self, windows: &[Window]) -> (Vec<Wanted>, Vec<u32>) {
        let shown_here = here(windows);
        let windows: Vec<&Window> = if self.setting_flag("current-workspace-only", false) {
            windows
                .iter()
                .filter(|window| shown_here.contains(&window.id))
                .collect()
        } else {
            windows.iter().collect()
        };
        self.shown_here.replace(shown_here);
        let mut wanted: Vec<Wanted> = Vec::new();
        for id in self.pinned() {
            if wanted.iter().any(|entry| entry.key == id) {
                continue;
            }
            if let Some(app) = gio_unix::DesktopAppInfo::new(&id) {
                wanted.push(Wanted {
                    key: id,
                    app: Some(app),
                    pinned: true,
                    windows: Vec::new(),
                });
            }
        }
        let mut minimized: Vec<u32> = self
            .minimized_order
            .borrow()
            .iter()
            .copied()
            .filter(|id| {
                windows
                    .iter()
                    .any(|window| window.id == *id && window.minimized)
            })
            .collect();
        // A dialog goes under the icon of the window it is over.
        let dialog = |window: &&Window| {
            window
                .parent
                .is_some_and(|parent| windows.iter().any(|other| other.id == parent))
        };
        for window in windows.iter().copied().filter(|window| !dialog(window)) {
            let app = self.apps().for_app_id(&window.app_id);
            let mut key = app
                .as_ref()
                .and_then(gio::prelude::AppInfoExt::id)
                .map_or_else(
                    || format!("{WINDOW_KEY}{}", window.app_id),
                    |id| id.to_string(),
                );
            if app.is_none() && window.app_id.is_empty() {
                let _ = write!(key, "#{}", window.id);
            }
            let index = if let Some(index) = wanted.iter().position(|entry| entry.key == key) {
                index
            } else {
                wanted.push(Wanted {
                    key,
                    app,
                    pinned: false,
                    windows: Vec::new(),
                });
                wanted.len() - 1
            };
            wanted[index].windows.push(window.id);
            if window.minimized && !minimized.contains(&window.id) {
                minimized.push(window.id);
            }
        }
        if self.has_applet("minimized") && self.setting_flag("hide-minimized-apps", true) {
            wanted.retain(|entry| {
                entry.windows.is_empty()
                    || !entry.windows.iter().all(|id| minimized.contains(id))
                    || entry
                        .app
                        .as_ref()
                        .is_some_and(crate::apps::opens_more_windows)
            });
        }
        (wanted, minimized)
    }

    fn refresh(self: &Rc<Self>) {
        let windows = self.shell.wayland.windows();
        let (mut wanted, mut minimized) = self.wanted(&windows);
        self.minimized_order.replace(minimized.clone());
        let placed = self.applets();
        let has = |kind: &str| placed.iter().any(|instance| instance == kind);
        if !has("apps") {
            wanted.clear();
        }
        // Without their pictures, minimized windows stay in their apps' icons.
        if !has("minimized") {
            minimized.clear();
        }

        let factor = f64::from(self.image_size()) / f64::from(self.icon_size());
        if (factor - self.sizes_factor.replace(factor)).abs() > f64::EPSILON {
            self.sizes.load_from_string(&sized_style(factor));
        }

        let mut arrived = Vec::new();
        let mut shown_items = self.items.take();
        let mut items = Vec::new();
        for entry in wanted {
            let item = self.reuse(&mut shown_items, entry.key, Kind::App, &mut arrived);
            item.app.replace(entry.app);
            item.pinned.set(entry.pinned);
            item.windows.replace(entry.windows);
            if item.launched_at.get().is_some()
                && item.windows.borrow().len() > item.windows_at_launch.get()
            {
                item.land();
            }
            self.update_item(&item);
            items.push(item);
        }
        let mut shown_minimized = self.minimized.take();
        let mut pictures = Vec::new();
        for id in minimized {
            let item = self.reuse(
                &mut shown_minimized,
                format!("{MINIMIZED_KEY}{id}"),
                Kind::Minimized,
                &mut arrived,
            );
            let app_id = windows
                .iter()
                .find(|window| window.id == id)
                .map(|window| window.app_id.clone())
                .unwrap_or_default();
            item.app.replace(self.apps().for_app_id(&app_id));
            item.windows.replace(vec![id]);
            self.update_item(&item);
            pictures.push(item);
        }
        let (stacks, shown_stacks) = self.reuse_stacks(&mut arrived);
        let (devices, shown_devices) = self.reuse_devices(&mut arrived);
        let (programs, shown_programs) = self.reuse_programs(&mut arrived);
        let (built_ins, shown_built_ins) = self.reuse_built_ins(&mut arrived);
        self.reuse_separators(&placed);
        // A window coming back out of its picture leaves it in place a
        // moment, and the line before it; a closed one takes it along.
        let mut line_kept = false;
        for gone in shown_items
            .into_iter()
            .chain(shown_minimized)
            .chain(shown_stacks)
            .chain(shown_devices)
            .chain(shown_programs)
            .chain(shown_built_ins)
        {
            let restored = gone.kind == Kind::Minimized
                && gone
                    .windows
                    .borrow()
                    .iter()
                    .any(|id| windows.iter().any(|window| window.id == *id));
            line_kept |= restored;
            let button = gone.button.clone().upcast();
            self.move_in_or_out(&button, false, restored, move || gone.remove());
        }
        self.items.replace(items);
        self.minimized.replace(pictures);
        self.stacks.replace(stacks);
        self.devices.replace(devices);
        self.programs.replace(programs);
        self.built_ins.replace(built_ins);
        self.order_row();
        for item in arrived {
            self.arrive(item.button.upcast_ref());
        }

        let drawn = self.lines_drawn(&placed);
        for (_, line) in self.separators.borrow().iter() {
            self.show_line(line, drawn.contains(line), line_kept);
        }
        if let Some(item) = self.show_apps.borrow().as_ref() {
            item.button.set_visible(has("show-apps"));
        }
        self.show_launcher_icon();
        if let Some(item) = self.trash.borrow().as_ref() {
            item.button.set_visible(has("trash"));
        }
        self.show_trash();
        // Windows can join an icon without anything on it changing.
        self.window.queue_draw();
        self.row.queue_resize();
    }

    fn reuse(
        self: &Rc<Self>,
        shown: &mut Vec<Rc<Item>>,
        key: String,
        kind: Kind,
        arrived: &mut Vec<Rc<Item>>,
    ) -> Rc<Item> {
        if let Some(index) = shown.iter().position(|item| item.key == key) {
            return shown.remove(index);
        }
        let item = self.make_item(key, kind);
        arrived.push(Rc::clone(&item));
        item
    }

    fn reuse_separators(self: &Rc<Self>, placed: &[String]) {
        let mut shown = self.separators.take();
        let mut lines = Vec::new();
        for instance in placed
            .iter()
            .filter(|instance| meridian_applets::kind(instance) == "separator")
        {
            let line = match shown.iter().position(|(kept, _)| kept == instance) {
                Some(index) => shown.remove(index).1,
                None => gtk::Separator::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .css_classes(["dock-separator"])
                    .visible(false)
                    .build(),
            };
            lines.push((instance.clone(), line));
        }
        self.separators.replace(lines);
        for (_, line) in shown {
            if line.is_visible() {
                let gone = line.clone();
                self.move_in_or_out(line.upcast_ref(), false, false, move || gone.unparent());
            } else {
                line.unparent();
            }
        }
    }

    fn lines_drawn(&self, placed: &[String]) -> Vec<gtk::Separator> {
        let shows = |instance: &str| match instance {
            "show-apps" | "trash" => true,
            "apps" => !self.items.borrow().is_empty(),
            "minimized" => !self.minimized.borrow().is_empty(),
            "folders" => !self.stacks.borrow().is_empty(),
            "drives" => !self.devices.borrow().is_empty(),
            instance if built_ins::KINDS.contains(&meridian_applets::kind(instance)) => self
                .built_in(instance)
                .is_some_and(|item| item.button.is_visible()),
            instance => self
                .programs
                .borrow()
                .iter()
                .any(|item| item.key.strip_prefix(PROGRAM_KEY) == Some(instance)),
        };
        let separators = self.separators.borrow();
        let (mut after_one, mut waiting, mut drawn) = (false, None, Vec::new());
        for instance in placed {
            if meridian_applets::kind(instance) == "separator" {
                if after_one && waiting.is_none() {
                    waiting = separators
                        .iter()
                        .find(|(kept, _)| kept == instance)
                        .map(|(_, line)| line.clone());
                }
            } else if shows(instance) {
                drawn.extend(waiting.take());
                after_one = true;
            }
        }
        drawn
    }

    fn order_row(&self) {
        // Going ones stay where they are, among the others, as they shrink:
        // each after the one it followed, put back first when that went too.
        let going: Vec<(gtk::Widget, Option<gtk::Widget>)> =
            std::iter::successors(self.row.first_child(), gtk::Widget::next_sibling)
                .filter(|widget| {
                    self.arrivals.borrow().contains_key(widget)
                        && self.item_of(widget).is_none()
                        && !self
                            .separators
                            .borrow()
                            .iter()
                            .any(|(_, line)| line.upcast_ref::<gtk::Widget>() == widget)
                })
                .map(|widget| {
                    let previous = widget.prev_sibling();
                    (widget, previous)
                })
                .collect();
        let mut order: Vec<gtk::Widget> = Vec::new();
        let mut apps_end = None;
        for applet in self.applets() {
            let items = match applet.as_str() {
                "show-apps" => self.show_apps.borrow().iter().cloned().collect(),
                "apps" => self.items.borrow().clone(),
                "minimized" => self.minimized.borrow().clone(),
                "folders" => self.stacks.borrow().clone(),
                "drives" => self.devices.borrow().clone(),
                "trash" => self.trash.borrow().iter().cloned().collect(),
                instance if built_ins::KINDS.contains(&meridian_applets::kind(instance)) => {
                    self.built_in(instance).into_iter().collect()
                }
                instance if meridian_applets::kind(instance) == "separator" => {
                    order.extend(
                        self.separators
                            .borrow()
                            .iter()
                            .filter(|(kept, _)| kept == instance)
                            .map(|(_, line)| line.clone().upcast()),
                    );
                    Vec::new()
                }
                instance => self
                    .programs
                    .borrow()
                    .iter()
                    .filter(|item| item.key.strip_prefix(PROGRAM_KEY) == Some(instance))
                    .cloned()
                    .collect(),
            };
            order.extend(items.iter().map(|item| item.button.clone().upcast()));
            if applet == "apps" {
                apps_end = Some(order.len());
            }
        }
        let mut previous: gtk::Widget = self.plate.clone().upcast();
        for widget in &order {
            self.row.place(widget, Some(&previous));
            previous = widget.clone();
        }
        self.apps_end.replace(apps_end.map(|placed| {
            placed
                .checked_sub(1)
                .map_or_else(|| self.plate.clone().upcast(), |last| order[last].clone())
        }));
        for (widget, previous) in going {
            let previous = previous.filter(|previous| {
                previous.parent().as_ref() == Some(self.row.upcast_ref::<gtk::Widget>())
            });
            self.row.place(&widget, previous.as_ref());
        }
    }

    fn presence(&self, widget: &gtk::Widget) -> f64 {
        self.arrivals
            .borrow()
            .get(widget)
            .map_or(1.0, |arrival| place(arrival.shown.value()).0)
            * self.left_in_place(widget)
    }

    fn arrive(self: &Rc<Self>, widget: &gtk::Widget) {
        self.move_in_or_out(widget, true, false, || {});
    }

    fn show_line(self: &Rc<Self>, line: &gtk::Separator, shown: bool, kept: bool) {
        let widget: &gtk::Widget = line.upcast_ref();
        let going = self
            .arrivals
            .borrow()
            .get(widget)
            .is_some_and(|arrival| !arrival.coming);
        if shown && (!line.is_visible() || going) {
            line.set_visible(true);
            self.arrive(widget);
        } else if !shown && line.is_visible() && !going {
            let line = line.clone();
            self.move_in_or_out(widget, false, kept, move || line.set_visible(false));
        }
    }

    fn move_in_or_out(
        self: &Rc<Self>,
        widget: &gtk::Widget,
        coming: bool,
        kept: bool,
        gone: impl FnOnce() + 'static,
    ) {
        let shown = {
            let mut arrivals = self.arrivals.borrow_mut();
            let arrival = arrivals.entry(widget.clone()).or_insert_with(|| {
                let (row, faded) = (self.row.clone(), widget.clone());
                let shown = Sprung::new(widget, 1.0, move |shown| {
                    faded.set_opacity(place(shown).1);
                    row.queue_allocate();
                });
                if coming {
                    shown.set(0.0);
                }
                Arrival { shown, coming }
            });
            arrival.coming = coming;
            arrival.shown.clone()
        };
        let (weak, key) = (Rc::downgrade(self), widget.clone());
        let arrived = move || {
            if let Some(dock) = weak.upgrade() {
                dock.arrivals.borrow_mut().remove(&key);
                dock.row.queue_allocate();
            }
            gone();
        };
        if coming {
            shown.to(1.0, Spring::SWIFT, arrived);
        } else if kept || shown.value() > 1.0 {
            let closing = shown.clone();
            shown.to(EMPTIED, Spring::QUICK, move || {
                closing.to(CLOSED, Spring::SWIFT, arrived);
            });
        } else {
            shown.to(0.0, Spring::SWIFT, arrived);
        }
    }

    fn stack_uris(&self) -> Vec<String> {
        let Some(settings) = self
            .settings
            .as_ref()
            .filter(|_| self.has_applet("folders"))
        else {
            return Vec::new();
        };
        let mut uris: Vec<String> = Vec::new();
        for uri in settings.strv("folders") {
            if !uris.iter().any(|kept| kept == uri.as_str()) {
                uris.push(uri.to_string());
            }
        }
        if settings.boolean("show-downloads")
            && let Some(downloads) = glib::user_special_dir(glib::UserDirectory::Downloads)
            && let Ok(uri) = glib::filename_to_uri(&downloads, None)
            && !uris.iter().any(|kept| kept == uri.as_str())
        {
            uris.push(uri.to_string());
        }
        uris
    }

    fn windows_of(&self, item: &Item) -> Vec<crate::wayland::Window> {
        let mut windows: Vec<_> = item
            .windows
            .borrow()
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

    fn show_pictures(&self) {
        let size = self.image_size();
        for item in self.minimized.borrow().iter() {
            let window = self.windows_of(item).into_iter().next();
            item.show_preview(window.and_then(|window| window.preview).as_ref(), size);
        }
    }

    fn update_item(self: &Rc<Self>, item: &Rc<Item>) {
        if item.kind == Kind::Stack {
            self.show_stack(item);
            return;
        }
        let windows = self.windows_of(item);
        let size = self.image_size();
        item.show_icon(item.app.borrow().as_ref(), &windows, size);
        let app_name = item
            .app
            .borrow()
            .as_ref()
            .map(|app| gio::prelude::AppInfoExt::name(app).to_string());
        let name = if item.kind == Kind::Minimized {
            let window = windows.first();
            item.show_preview(window.and_then(|window| window.preview.as_ref()), size);
            window
                .map(|window| window.title.clone())
                .filter(|title| !title.is_empty())
                .or(app_name)
                .or_else(|| window.map(|window| window.app_id.clone()))
                .unwrap_or_default()
        } else {
            app_name
                .or_else(|| {
                    windows.first().map(|window| {
                        if window.title.is_empty() {
                            window.app_id.clone()
                        } else {
                            window.title.clone()
                        }
                    })
                })
                .unwrap_or_default()
        };
        item.set_name(&name);
        let running = !windows.is_empty() && item.kind != Kind::Minimized;
        set_class(&item.dot, "running", running);
        let focused = windows.iter().any(|window| window.activated);
        set_class(&item.dot, "focused", focused);
        let attention = windows.iter().any(|window| window.attention);
        set_class(&item.dot, "attention", attention);
        item.dot.set_long(running && focused);
    }

    fn on_clicked(self: &Rc<Self>, item: &Rc<Item>) {
        match item.kind {
            Kind::Trash => {
                self.hop(item);
                self.app_grid.close();
                apps::open_uri(&self.window, "trash:///");
                return;
            }
            Kind::Stack => {
                self.open_stack(item);
                return;
            }
            Kind::Device => {
                self.app_grid.close();
                self.open_device(item);
                return;
            }
            Kind::Launcher => {
                item.name.popdown();
                self.toggle_apps();
                return;
            }
            Kind::Program => {
                item.name.popdown();
                if let Some(popups) = item.popups.borrow().as_ref() {
                    popups.press(1);
                }
                return;
            }
            Kind::Applet => {
                item.open_card();
                return;
            }
            Kind::App | Kind::Minimized => {}
        }
        self.app_grid.close();
        let windows = self.windows_of(item);
        let wayland = &self.shell.wayland;
        if item.kind == Kind::Minimized {
            if let Some(window) = windows.first() {
                wayland.activate(window.id);
            }
            return;
        }
        if windows.is_empty() {
            self.launch(item, false);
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

    fn show_launcher_icon(&self) {
        let Some(item) = self.show_apps.borrow().clone() else {
            return;
        };
        let icon = self.settings.as_ref().map_or_else(
            || "view-app-grid-symbolic".to_owned(),
            |settings| settings.string("launcher-icon").to_string(),
        );
        if *self.launcher_icon.borrow() != icon {
            // An image of the user's, else a name from the icon theme.
            if glib::Uri::is_valid(&icon, glib::UriFlags::NONE).is_ok() {
                let file = gio::File::for_uri(&icon);
                item.image.set_from_gicon(&gio::FileIcon::new(&file));
            } else {
                item.image.set_icon_name(Some(&icon));
            }
            self.launcher_icon.replace(icon.clone());
        }
        let size = self.image_size();
        item.image.set_size_request(size, size);
        item.image.set_pixel_size(if icon.ends_with("-symbolic") {
            (f64::from(size) * GLYPH_SIZE).round() as i32
        } else {
            size
        });
    }

    fn toggle_apps(&self) {
        let monitor = self
            .window
            .surface()
            .and_then(|surface| WidgetExt::display(&self.window).monitor_at_surface(&surface));
        self.app_grid.toggle(monitor.as_ref());
    }

    fn launch(self: &Rc<Self>, item: &Rc<Item>, new_window: bool) {
        let Some(app) = item.app.borrow().clone() else {
            return;
        };
        if self.window.settings().is_gtk_enable_animations() {
            item.launched_at.set(Some(glib::monotonic_time()));
            item.lands_at.set(None);
            item.windows_at_launch.set(item.windows.borrow().len());
            self.bounce();
        }
        apps::launch(&app, new_window, &WidgetExt::display(&self.window));
    }

    fn hop(self: &Rc<Self>, item: &Item) {
        if self.window.settings().is_gtk_enable_animations() {
            let now = glib::monotonic_time();
            item.launched_at.set(Some(now));
            item.lands_at
                .set(Some(now + i64::from(motion::at_speed(BOUNCE_MSEC)) * 1000));
            self.bounce();
        }
    }

    fn bounce(self: &Rc<Self>) {
        if self.bouncing.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let tick = self.row.add_tick_callback(move |_, _| {
            let Some(dock) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let now = glib::monotonic_time();
            let mut waiting = false;
            for item in dock.all_items() {
                if item
                    .launched_at
                    .get()
                    .is_some_and(|launched| now - launched > LAUNCH_USEC)
                {
                    item.land();
                }
                if item.lands_at.get().is_some_and(|lands| now >= lands) {
                    item.launched_at.set(None);
                    item.lands_at.set(None);
                }
                waiting |= item.launched_at.get().is_some();
            }
            dock.row.queue_allocate();
            if waiting {
                glib::ControlFlow::Continue
            } else {
                dock.bouncing.replace(None);
                glib::ControlFlow::Break
            }
        });
        self.bouncing.replace(Some(tick));
    }

    fn show_menu(self: &Rc<Self>, item: &Rc<Item>) {
        let mut menu = gio::Menu::new();
        let windows = self.windows_of(item);
        match item.kind {
            Kind::Launcher => return,
            Kind::Program => {
                item.name.popdown();
                if let Some(popups) = item.popups.borrow().as_ref() {
                    popups.press(3);
                }
                return;
            }
            Kind::Applet => {
                item.open_card();
                return;
            }
            Kind::Trash => {
                menu.append(Some(&gettext("Open")), Some("dock.open-trash"));
                menu.append(Some(&gettext("Empty Trash…")), Some("dock.empty-trash"));
            }
            Kind::Stack => {
                menu.append_item(&menu_item(
                    &gettext("Open"),
                    "dock.open-stack",
                    &item.key.to_variant(),
                ));
                menu.append_item(&menu_item(
                    &gettext("Remove from Dock"),
                    "dock.remove-stack",
                    &item.key.to_variant(),
                ));
            }
            Kind::Device => {
                let key = item.key.to_variant();
                menu.append_item(&menu_item(&gettext("Open"), "dock.open-device", &key));
                match devices::ejects(&item.key) {
                    Some(true) => {
                        menu.append_item(&menu_item(&gettext("Eject"), "dock.eject-device", &key));
                    }
                    Some(false) => {
                        menu.append_item(&menu_item(
                            &gettext("Unmount"),
                            "dock.eject-device",
                            &key,
                        ));
                    }
                    None => {}
                }
            }
            Kind::Minimized => {
                let Some(window) = windows.first() else {
                    return;
                };
                menu.append_item(&menu_item(
                    &gettext("Restore"),
                    "dock.focus",
                    &window.id.to_variant(),
                ));
                menu.append_item(&menu_item(
                    &gettext("Close"),
                    "dock.close-window",
                    &window.id.to_variant(),
                ));
            }
            Kind::App => menu = self.app_menu(item, &windows),
        }
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        menu::cut_short(popover.upcast_ref(), MENU_CHARS);
        self.show_popover(item, popover.upcast_ref());
    }

    fn app_menu(&self, item: &Item, windows: &[crate::wayland::Window]) -> gio::Menu {
        let focusing: Vec<gio::MenuItem> = windows
            .iter()
            .map(|window| {
                let title = if window.title.is_empty() {
                    &window.app_id
                } else {
                    &window.title
                };
                menu_item(title, "dock.focus", &window.id.to_variant())
            })
            .collect();
        let quit = if windows.len() > 1 {
            gettext("Quit All Windows")
        } else {
            gettext("Quit")
        };
        let quitting: Vec<gio::MenuItem> = (!windows.is_empty())
            .then(|| menu_item(&quit, "dock.quit", &item.key.to_variant()))
            .into_iter()
            .collect();
        let Some(app) = item.app.borrow().clone() else {
            return menu::sections(&[&focusing, &quitting]);
        };
        let pinned = if item.pinned.get() {
            Some(true)
        } else {
            self.settings.as_ref().map(|_| false)
        };
        apps::app_menu(&app, &item.key, "dock", &focusing, pinned, &quitting)
    }

    fn show_popover(self: &Rc<Self>, item: &Item, popover: &gtk::Popover) {
        popover.set_parent(&item.button);
        popover.set_position(gtk::PositionType::Top);
        self.hold_while_open(item, popover);
        // Unparented once closed, after the item it chose has run, unless
        // its icon went away first.
        popover.connect_closed(|popover| {
            let popover = popover.clone();
            glib::idle_add_local_once(move || {
                if popover.parent().is_some() {
                    popover.unparent();
                }
            });
        });
        menu::dress(&self.shell, popover, menu::Opens::Upward);
        popover.popup();
    }

    fn hold_while_open(self: &Rc<Self>, item: &Item, popover: &gtk::Popover) {
        let (dock, name) = (Rc::downgrade(self), item.name.clone());
        popover.connect_show(move |_| {
            if let Some(dock) = dock.upgrade() {
                dock.menu_open.set(true);
            }
            name.popdown();
        });
        let dock = Rc::downgrade(self);
        popover.connect_closed(move |_| {
            if let Some(dock) = dock.upgrade() {
                dock.menu_open.set(false);
                dock.zoom_to(dock.pointer_inside.get());
                dock.hide_soon();
            }
        });
    }

    fn apply_visibility(self: &Rc<Self>) {
        let wanted = match self
            .settings
            .as_ref()
            .map(|settings| settings.string("visibility"))
            .as_deref()
        {
            Some("autohide") => Visibility::Autohide,
            Some("dodge") => Visibility::Dodge,
            _ => Visibility::Always,
        };
        if self.visibility.replace(wanted) == wanted {
            return;
        }
        self.window.queue_draw();
        if wanted == Visibility::Always {
            self.reveal(true);
        } else {
            self.keep_clear();
        }
    }

    /// Out as two fingers rising from the bottom of the touchscreen ask,
    /// then hidden again as it hides otherwise, unless held.
    fn reveal_a_while(self: &Rc<Self>) {
        self.reveal(true);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(REVEALED_MSEC), move || {
            if let Some(dock) = weak.upgrade() {
                dock.keep_clear();
            }
        });
    }

    fn follow_finger(&self, rise: f64) {
        if self.revealed.get() {
            return;
        }
        if let Some(timeout) = self.hide_timeout.take() {
            timeout.remove();
        }
        // From the layout rather than the plate's bounds, which lag the
        // spring until it is laid out again. The plate stands on the row's
        // bottom.
        let Some(row) = self.row.compute_bounds(&self.window) else {
            return;
        };
        let plate = self.lay_out(self.row.width()).rest_height + 2 * PLATE_PADDING;
        let height = f64::from(self.window.height());
        let reach = height - f64::from(row.y() + row.height()) + f64::from(plate);
        self.sunk.set((reach - rise).clamp(0.0, height));
    }

    fn keep_clear(self: &Rc<Self>) {
        match self.visibility.get() {
            Visibility::Dodge if !self.covered() => self.reveal(true),
            Visibility::Always => {}
            _ => self.hide_soon(),
        }
    }

    fn covered(&self) -> bool {
        let Some(monitor) = self
            .window
            .surface()
            .and_then(|surface| WidgetExt::display(&self.window).monitor_at_surface(&surface))
        else {
            return false;
        };
        let Some(plate) = self.plate.compute_bounds(&self.window) else {
            return false;
        };
        let area = monitor.geometry();
        // Where the plate is when the dock is out, whether or not it is now:
        // a dock hidden has it sunk out of the display.
        let resting = Rect {
            x: area.x() + (area.width() - self.window.width()) / 2 + plate.x() as i32,
            y: area.y() + area.height() - self.window.height()
                + (f64::from(plate.y()) - self.sunk.value()) as i32,
            width: plate.width() as i32,
            height: plate.height() as i32,
        };
        // The window in use, and the tiled ones, which share the room
        // between them: a window floating beside the one in use, under the
        // dock, is not what the user is looking at.
        self.shell.wayland.windows().iter().any(|window| {
            (window.activated || window.tiled)
                && !window.minimized
                && window.frame.is_some_and(|frame| frame.intersects(&resting))
        })
    }

    fn hide_soon(self: &Rc<Self>) {
        // Windows moving over the dock ask again every frame.
        if self.hide_timeout.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let timeout = glib::timeout_add_local_once(
            std::time::Duration::from_millis(HIDE_DELAY_MSEC),
            move || {
                let Some(dock) = weak.upgrade() else {
                    return;
                };
                dock.hide_timeout.replace(None);
                let hide = match dock.visibility.get() {
                    Visibility::Autohide => true,
                    Visibility::Dodge => dock.covered(),
                    Visibility::Always => false,
                };
                // An icon dragged from the dock leaves it for the drag,
                // which may yet come back to it.
                let held = dock.pointer_inside.get()
                    || dock.drag_inside.get()
                    || dock.menu_open.get()
                    || dock.in_overview.get()
                    || dock.over_app_grid.get()
                    || dock.dragging();
                if hide && !held {
                    dock.reveal(false);
                }
            },
        );
        self.hide_timeout.replace(Some(timeout));
    }

    fn reveal(self: &Rc<Self>, shown: bool) {
        if let Some(timeout) = self.hide_timeout.take() {
            timeout.remove();
        }
        if self.revealed.replace(shown) == shown {
            return;
        }
        self.settle();
        // Down within its window, out of the display, rather than moving
        // the window, which the compositor would have to place anew each
        // frame.
        let target = if shown {
            0.0
        } else {
            f64::from(self.window.height())
        };
        let weak = Rc::downgrade(self);
        self.sunk
            .to(target, motion::travelling(Spring::SWIFT), move || {
                if let Some(dock) = weak.upgrade() {
                    dock.settle();
                }
            });
    }

    /// Pins the app at the place among the pinned ones that `x`, across the
    /// row, falls on; one running and not pinned, let go past them, stays
    /// so.
    fn drop_app(&self, id: &str, x: f64) {
        if !self.has_applet("apps") {
            return;
        }
        let mut ids = self.pinned();
        ids.retain(|kept| kept != id);
        if let Some((before, _)) = self.drop_place(x, id) {
            ids.insert(before.min(ids.len()), id.to_owned());
        }
        self.set_pinned(&ids);
    }

    fn add_folder(&self, folder: &gio::File) {
        let Some(settings) = &self.settings else {
            return;
        };
        let uri = folder.uri();
        let mut folders: Vec<String> = settings
            .strv("folders")
            .iter()
            .map(ToString::to_string)
            .collect();
        if !folders.iter().any(|kept| *kept == uri) {
            folders.push(uri.to_string());
            let folders: Vec<&str> = folders.iter().map(String::as_str).collect();
            let _ = settings.set_strv("folders", folders);
        }
    }

    fn middle_place(&self) -> Option<graphene::Rect> {
        let plate = self.plate.compute_bounds(&self.window)?;
        let size = self.image_size() as f32;
        Some(graphene::Rect::new(
            plate.x() + (plate.width() - size) / 2.0,
            plate.y() + (plate.height() - size) / 2.0,
            size,
            size,
        ))
    }

    fn send_rectangles(&self) {
        let Some(surface) = self
            .window
            .surface()
            .and_downcast::<gdk_wayland::WaylandSurface>()
            .and_then(|surface| surface.wl_surface())
        else {
            return;
        };
        let own_places: Vec<u32> = self
            .minimized
            .borrow()
            .iter()
            .filter_map(|item| item.windows.borrow().first().copied())
            .collect();
        let mut shown = Vec::new();
        let mut sent = self.sent.borrow_mut();
        let items: Vec<Rc<Item>> = self
            .items
            .borrow()
            .iter()
            .chain(self.minimized.borrow().iter())
            .cloned()
            .collect();
        for item in items {
            let Some(bounds) = item.window_place(&self.window) else {
                continue;
            };
            let rect = Rect {
                x: bounds.x().round() as i32,
                y: bounds.y().round() as i32,
                width: bounds.width().round() as i32,
                height: bounds.height().round() as i32,
            };
            for window in self.windows_of(&item) {
                // A minimized window goes to its own place, not to its app's.
                if item.kind == Kind::App && own_places.contains(&window.id) {
                    continue;
                }
                shown.push(window.id);
                if sent.get(&window.id) != Some(&rect) {
                    self.shell.wayland.set_rectangle(window.id, &surface, rect);
                    sent.insert(window.id, rect);
                }
            }
        }
        // Without the apps, the others go where a picture of them would, or
        // toward the middle of the dock.
        if !self.has_applet("apps")
            && let Some(bounds) = self
                .minimized
                .borrow()
                .last()
                .and_then(|item| item.window_place(&self.window))
                .or_else(|| self.middle_place())
        {
            let rect = Rect {
                x: bounds.x().round() as i32,
                y: bounds.y().round() as i32,
                width: bounds.width().round() as i32,
                height: bounds.height().round() as i32,
            };
            for window in self.shell.wayland.windows() {
                if shown.contains(&window.id) {
                    continue;
                }
                shown.push(window.id);
                if sent.get(&window.id) != Some(&rect) {
                    self.shell.wayland.set_rectangle(window.id, &surface, rect);
                    sent.insert(window.id, rect);
                }
            }
        }
        // Those it no longer shows go nowhere of its own.
        sent.retain(|&id, _| {
            let kept = shown.contains(&id);
            if !kept {
                self.shell
                    .wayland
                    .set_rectangle(id, &surface, Rect::default());
            }
            kept
        });
    }
}

impl Drop for Dock {
    fn drop(&mut self) {
        let listeners = self.listeners.take();
        if let Some(id) = listeners.wayland {
            self.shell.wayland.disconnect(id);
        }
        if let Some(id) = listeners.apps {
            self.shell.apps.disconnect(id);
        }
        if let (Some(settings), Some(handler)) = (&self.settings, listeners.settings) {
            settings.disconnect(handler);
        }
        if let Some((behaviour, handler)) = listeners.behaviour {
            behaviour.disconnect(handler);
        }
        if let Some((panel, handler)) = listeners.panel {
            panel.disconnect(handler);
        }
        if let Some((monitor, handlers)) = listeners.devices {
            for handler in handlers {
                monitor.disconnect(handler);
            }
        }
        if let Some((clock, handler)) = listeners.clock {
            clock.disconnect(handler);
        }
        if let Some(timeout) = self.hide_timeout.take() {
            timeout.remove();
        }
        if let Some(tick) = self.bouncing.take() {
            tick.remove();
        }
        for item in self
            .items
            .take()
            .into_iter()
            .chain(self.minimized.take())
            .chain(self.stacks.take())
            .chain(self.devices.take())
        {
            item.forget();
        }
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_remove_provider_for_display(&display, &self.sizes);
        }
        self.window.destroy();
    }
}

/// What is around an icon, drawn as large as the icon is and scaled down
/// with it at rest, so that it looks the same whether or not icons grow.
fn sized_style(factor: f64) -> String {
    let px = |size: f64| format!("{}px", size * factor);
    format!(
        "button.dock-item {{ padding: {} {} {} {}; }}\n\
         .dock-dot {{ margin-top: {}; min-width: {}; min-height: {}; }}\n",
        px(4.0),
        px(4.0),
        px(2.0),
        px(4.0),
        px(2.0),
        px(12.0),
        px(4.0)
    )
}

fn menu_item(label: &str, action: &str, target: &glib::Variant) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some(action), Some(target));
    item
}

fn here(windows: &[Window]) -> Vec<u32> {
    windows
        .iter()
        .filter(|window| {
            window
                .frame
                .is_none_or(|frame| frame.width > 0 && frame.height > 0)
        })
        .map(|window| window.id)
        .collect()
}

fn laid_out_anew(row: &DockRow, moving: &impl IsA<gtk::Widget>) -> Sprung {
    let row = row.clone();
    Sprung::new(moving, 0.0, move |_| row.queue_allocate())
}

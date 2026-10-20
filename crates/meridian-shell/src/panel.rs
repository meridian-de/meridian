//! The bar across the top of the display, its applets in three lanes as
//! the layout in `org.meridian.panel` places them: out of the box Search,
//! the workspaces and the focused window, whose app's menu it opens, on the
//! left; the clock in the middle, and beside it what apps listen to or
//! watch; the tray, the keyboard layout and the Control Center on the
//! right.

mod applets;
mod calendar;
mod layout;
mod on_screen_keyboard;
mod privacy;
mod tray;
pub mod workspaces;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use self::{
    applets::{Applet, Clock, FocusedWindow, PanelNowPlaying, Record},
    layout::KeyboardLayout,
    on_screen_keyboard::OnScreenKeyboard,
    privacy::Privacy,
    tray::Tray,
    workspaces::Dots,
};
use crate::{
    Shell, apps,
    control_center::ControlCenter,
    menu,
    motion::{self, has_key, settings_if_installed},
    now_playing::Look,
    program::{self, Enabled, PanelButton, Program},
    question::{Answer, Question, Typed},
    room, session,
    system_monitor::{Choice, PanelMonitor},
    wayland::{Change, ListenerId, Window},
};
use meridian_applets::{BuiltIn, Lane, Placement};
use meridian_glass::{Corners, Glass, Tier};
use meridian_i18n::gettext;

const STYLE: &str = include_str!("panel/panel.css");
const FLOATING_PADDING: i32 = 4;
const FLOATING: [&str; 2] = ["floating", "floating-bar"];
const CASTING: [&str; 3] = ["floating", "floating-bar", "attached"];
/// Under a bar that casts a shadow, for the bar tier's (0 2px 8px in
/// glass.css) to fade out in rather than end at the window's edge.
const SHADOW_ROOM: i32 = 10;
const GLASS: [&str; 4] = ["scheme", "floating", "floating-bar", "attached"];
const ATTACHED_RADIUS: i32 = 12;

const ACTIONS: &[&str] = &[
    "new-window",
    "quit-app",
    "settings",
    "lock",
    "suspend",
    "restart",
    "power-off",
    "log-out",
];

/// The bars of every display, and what they share: the app actions their
/// menus run, the one tray and the one Control Center, and the clock.
pub struct Panels {
    shell: Rc<Shell>,
    application: adw::Application,
    settings: Option<gio::Settings>,
    interface: Option<gio::Settings>,
    solid: gtk::CssProvider,
    tray: Rc<Tray>,
    control_center: Rc<ControlCenter>,
    panels: RefCell<Vec<Rc<Panel>>>,
    tick: RefCell<Option<glib::SourceId>>,
    listener: RefCell<Option<ListenerId>>,
    apps_listener: RefCell<Option<u64>>,
    enabled: RefCell<Option<Rc<Enabled>>>,
}

impl Panels {
    pub fn new(shell: &Rc<Shell>, application: &adw::Application) -> Rc<Self> {
        motion::add_timed_style(STYLE);
        let control_center = ControlCenter::new(shell, application);
        let tray = Tray::new(shell);
        let parts: [&gtk::Widget; 2] =
            [tray.widget.upcast_ref(), control_center.button.upcast_ref()];
        for widget in parts {
            menu::glass_tooltips(&shell.glass, widget);
        }
        let panels = Rc::new(Self {
            shell: Rc::clone(shell),
            application: application.clone(),
            settings: settings_if_installed("org.meridian.panel"),
            interface: settings_if_installed("org.gnome.desktop.interface"),
            solid: gtk::CssProvider::new(),
            tray,
            control_center,
            panels: RefCell::default(),
            tick: RefCell::default(),
            listener: RefCell::default(),
            apps_listener: RefCell::default(),
            enabled: RefCell::default(),
        });
        if let Some(settings) = &panels.settings {
            let weak = Rc::downgrade(&panels);
            panels.enabled.replace(Some(Enabled::new(settings, move || {
                if let Some(panels) = weak.upgrade() {
                    panels.apply_settings();
                }
            })));
        }
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &panels.solid,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        panels.add_actions();
        panels.follow();
        panels.follow_displays();
        panels.tick_clock();
        panels
    }

    fn follow_displays(self: &Rc<Self>) {
        let Some(display) = gdk::Display::default() else {
            return;
        };
        let weak = Rc::downgrade(self);
        display.monitors().connect_items_changed(move |_, _, _, _| {
            if let Some(panels) = weak.upgrade() {
                panels.match_displays();
            }
        });
        self.match_displays();
    }

    fn match_displays(self: &Rc<Self>) {
        let monitors: Vec<gdk::Monitor> = gdk::Display::default()
            .map(|display| {
                display
                    .monitors()
                    .iter::<gdk::Monitor>()
                    .flatten()
                    .collect()
            })
            .unwrap_or_default();
        let mut old = self.panels.take();
        let panels = monitors
            .iter()
            .map(
                |monitor| match old.iter().position(|panel| panel.monitor == *monitor) {
                    Some(at) => old.remove(at),
                    None => Panel::new(self, monitor),
                },
            )
            .collect();
        // The ones of displays gone give up what they had before the others
        // are placed.
        for panel in &old {
            panel.clear_lanes();
        }
        drop(old);
        self.panels.replace(panels);
        self.apply_settings();
    }

    fn add_actions(self: &Rc<Self>) {
        for &name in ACTIONS {
            let action = gio::SimpleAction::new(name, None);
            let panels = Rc::downgrade(self);
            action.connect_activate(move |action, _| {
                if let Some(panels) = panels.upgrade() {
                    panels.run_action(&action.name(), false);
                }
            });
            self.application.add_action(&action);
        }
    }

    fn follow(self: &Rc<Self>) {
        let panels = Rc::downgrade(self);
        self.listener
            .replace(Some(self.shell.wayland.connect_changed(move |change| {
                let Some(panels) = panels.upgrade() else {
                    return;
                };
                match change {
                    Change::Windows => panels.show_app(),
                    Change::Workspaces => panels.show_workspaces(),
                    Change::Moved | Change::Pictures | Change::Copied => {}
                }
            })));
        let panels = Rc::downgrade(self);
        self.apps_listener
            .replace(Some(self.shell.apps.connect_changed(move || {
                if let Some(panels) = panels.upgrade() {
                    panels.show_app();
                }
            })));
        if let Some(interface) = &self.interface {
            let panels = Rc::downgrade(self);
            interface.connect_changed(None, move |_, _| {
                if let Some(panels) = panels.upgrade() {
                    if let Some(tick) = panels.tick.take() {
                        tick.remove();
                    }
                    panels.tick_clock();
                }
            });
        }
        let apply = |settings: &gio::Settings, key: Option<&str>| {
            let panels = Rc::downgrade(self);
            settings.connect_changed(key, move |_, _| {
                if let Some(panels) = panels.upgrade() {
                    panels.apply_settings();
                }
            });
        };
        if let Some(settings) = &self.settings {
            apply(settings, None);
        }
        // Only the room kept around tiles: laid out again, the bar closes
        // its menus.
        if let Some(behaviour) = room::behaviour() {
            for key in room::KEYS {
                apply(&behaviour, Some(key));
            }
        }
    }

    fn program(&self, kind: &str) -> Option<meridian_applets::program::Manifest> {
        self.enabled.borrow().as_ref()?.get(kind)
    }

    fn string(&self, key: &str, fallback: &str) -> String {
        self.settings.as_ref().map_or_else(
            || fallback.to_owned(),
            |settings| settings.string(key).into(),
        )
    }

    fn flag(&self, key: &str, fallback: bool) -> bool {
        self.settings
            .as_ref()
            .map_or(fallback, |settings| settings.boolean(key))
    }

    fn layout(&self, connector: &str) -> Vec<Placement> {
        self.settings
            .as_ref()
            .map_or_else(meridian_applets::default_layout, |settings| {
                meridian_applets::layout(settings, connector)
            })
    }

    fn apply_settings(&self) {
        let color = gdk::RGBA::parse(self.string("solid-color", "#000000").as_str())
            .unwrap_or(gdk::RGBA::BLACK);
        self.solid.load_from_string(&format!(
            "window.panel.solid {{ background-color: {color}; color: {}; }}",
            text_on(&color)
        ));
        let panels = self.panels.borrow();
        for panel in panels.iter() {
            panel.clear_lanes();
        }
        let mut placed_once: Vec<String> = Vec::new();
        for panel in panels.iter() {
            let layout: Vec<Placement> = self
                .layout(&panel.connector)
                .into_iter()
                .filter(|placement| match BuiltIn::find(placement.kind()) {
                    Some(built_in) => {
                        !built_in.once || !placed_once.iter().any(|kind| kind == built_in.id)
                    }
                    // A program goes once it is no longer enabled.
                    None => self.program(placement.kind()).is_some(),
                })
                .collect();
            for placement in &layout {
                if BuiltIn::find(placement.kind()).is_some_and(|built_in| built_in.once) {
                    placed_once.push(placement.kind().to_owned());
                }
            }
            panel.apply_settings(self, layout);
        }
        if let Some(settings) = &self.settings {
            for panel in panels.iter() {
                for (placement, applet) in panel.placed.borrow().iter() {
                    match applet {
                        Applet::Program(button) => button.program.take_settings(settings),
                        Applet::NowPlaying(playing) => playing
                            .now_playing
                            .set_look(Look::for_instance(Some(settings), &placement.instance)),
                        Applet::SystemMonitor(monitor) => {
                            monitor
                                .choose(Choice::for_instance(Some(settings), &placement.instance));
                        }
                        _ => {}
                    }
                }
            }
        }
        drop(panels);
        if let Ok(now) = glib::DateTime::now_local() {
            self.show_clock(&now);
        }
        self.show_workspaces();
        self.show_app();
    }

    fn show_app(&self) {
        let focused = self.focused();
        let label = self.string("window-label", "title");
        let with_icon = self.flag("window-icon", true);
        for panel in self.panels.borrow().iter() {
            for (_, applet) in panel.placed.borrow().iter() {
                if let Applet::Window(window) = applet {
                    window.show(&self.shell, focused.as_ref(), &label, with_icon);
                }
            }
        }
    }

    fn show_workspaces(&self) {
        let shown = self.shell.wayland.has_workspaces();
        for panel in self.panels.borrow().iter() {
            for (_, applet) in panel.placed.borrow().iter() {
                if let Applet::Workspaces(dots) = applet {
                    dots.show();
                    dots.widget.set_visible(shown);
                }
            }
        }
    }

    fn clock_flag(&self, key: &str, fallback: bool) -> bool {
        self.interface
            .as_ref()
            .filter(|interface| has_key(interface, key))
            .map_or(fallback, |interface| interface.boolean(key))
    }

    fn show_clock(&self, now: &glib::DateTime) {
        let twelve_hour = self.interface.as_ref().is_some_and(|interface| {
            has_key(interface, "clock-format") && interface.enum_("clock-format") == 1
        });
        let mut format = String::new();
        if self.clock_flag("clock-show-weekday", false) {
            format.push_str("%a ");
        }
        if self.clock_flag("clock-show-date", true) {
            format.push_str("%b %-d ");
        }
        format.push_str(if twelve_hour { "%-l:%M" } else { "%H:%M" });
        if self.clock_flag("clock-show-seconds", false) {
            format.push_str(":%S");
        }
        if twelve_hour {
            format.push_str(" %p");
        }
        for panel in self.panels.borrow().iter() {
            for (placement, applet) in panel.placed.borrow().iter() {
                if let Applet::Clock(clock) = applet {
                    clock.tick(&self.clock_text(&placement.instance, now, &format), now);
                }
            }
        }
    }

    fn clock_text(&self, instance: &str, now: &glib::DateTime, format: &str) -> String {
        let zone = self
            .settings
            .as_ref()
            .and_then(|settings| {
                meridian_applets::settings::values(
                    settings,
                    instance,
                    &meridian_applets::settings::built_in("clock"),
                )
                .into_iter()
                .next()
            })
            .and_then(|(_, zone)| zone.str().map(str::to_owned))
            .filter(|zone| !zone.is_empty());
        let Some(zone) = zone else {
            return now.format(format).unwrap_or_default().into();
        };
        let city = zone.rsplit('/').next().unwrap_or(&zone).replace('_', " ");
        glib::TimeZone::from_identifier(Some(&zone))
            .and_then(|there| now.to_timezone(&there).ok())
            .and_then(|there| there.format(format).ok())
            .map_or_else(
                || now.format(format).unwrap_or_default().into(),
                |time| format!("{city} {time}"),
            )
    }

    fn tick_clock(self: &Rc<Self>) {
        let Ok(now) = glib::DateTime::now_local() else {
            return;
        };
        self.show_clock(&now);
        let into_second = u64::try_from(now.microsecond() / 1000).unwrap_or(0);
        let left = if self.clock_flag("clock-show-seconds", false) {
            1000 - into_second
        } else {
            u64::try_from(60 - now.second()).unwrap_or(0) * 1000 - into_second
        };
        let panels = Rc::downgrade(self);
        // A little past the turn, so that it has turned when the time is
        // read.
        let tick = glib::timeout_add_local_once(Duration::from_millis(left + 10), move || {
            if let Some(panels) = panels.upgrade() {
                panels.tick.replace(None);
                panels.tick_clock();
            }
        });
        self.tick.replace(Some(tick));
    }

    fn focused(&self) -> Option<Window> {
        self.shell
            .wayland
            .windows()
            .into_iter()
            .find(|window| window.activated)
    }

    /// Restart, Shut Down and Log Out close every window, so they ask
    /// first, then run again confirmed.
    fn run_action(self: &Rc<Self>, name: &str, confirmed: bool) {
        match (name, confirmed) {
            ("new-window", _) => self.new_window(),
            ("quit-app", _) => self.quit_app(),
            ("settings", _) => open_settings(),
            ("lock", _) => session::lock(),
            ("suspend", _) => session::call_logind("Suspend"),
            ("restart", true) => session::call_logind("Reboot"),
            ("power-off", true) => session::call_logind("PowerOff"),
            // Ending meridian ends the session it is.
            ("log-out", true) => session::tell_meridian("quit"),
            ("restart", false) => self.confirm(name, &gettext("Restart?"), &gettext("_Restart")),
            ("power-off", false) => {
                self.confirm(name, &gettext("Shut Down?"), &gettext("_Shut Down"));
            }
            ("log-out", false) => self.confirm(name, &gettext("Log Out?"), &gettext("_Log Out")),
            _ => {}
        }
    }

    fn new_window(&self) {
        if let (Some(app), Some(display)) = (
            self.focused()
                .and_then(|window| self.shell.apps.for_app_id(&window.app_id)),
            gdk::Display::default(),
        ) {
            apps::launch(&app, true, &display);
        }
    }

    fn quit_app(&self) {
        let Some(focused) = self.focused() else {
            return;
        };
        for window in self.shell.wayland.windows() {
            // A window without an app id stands for itself alone.
            let of_app = if focused.app_id.is_empty() {
                window.id == focused.id
            } else {
                window.app_id == focused.app_id
            };
            if of_app {
                self.shell.wayland.close(window.id);
            }
        }
    }

    fn confirm(self: &Rc<Self>, action: &str, heading: &str, confirm_label: &str) {
        let question = Question {
            heading: heading.to_owned(),
            body: gettext("Open windows close, and whatever is unsaved in them is lost."),
            answer: confirm_label.to_owned(),
            kind: Answer::Destructive,
            answer_by_default: true,
            typed: Typed::Nothing,
        };
        let (panels, action) = (Rc::downgrade(self), action.to_owned());
        question.ask(&self.shell.questions, move |_| {
            if let Some(panels) = panels.upgrade() {
                panels.run_action(&action, true);
            }
        });
    }
}

impl Drop for Panels {
    fn drop(&mut self) {
        if let Some(tick) = self.tick.take() {
            tick.remove();
        }
        if let Some(listener) = self.listener.take() {
            self.shell.wayland.disconnect(listener);
        }
        if let Some(listener) = self.apps_listener.take() {
            self.shell.apps.disconnect(listener);
        }
        for name in ACTIONS {
            self.application.remove_action(name);
        }
    }
}

struct Panel {
    shell: Rc<Shell>,
    settings: Option<gio::Settings>,
    monitor: gdk::Monitor,
    connector: String,
    window: gtk::Window,
    bar: gtk::CenterBox,
    body: gtk::Overlay,
    flares: Flares,
    lanes: [gtk::Box; 3],
    placed: RefCell<Vec<(Placement, Applet)>>,
    hovered: RefCell<Option<gtk::Widget>>,
    lensed: RefCell<Vec<(gtk::Widget, glib::SignalHandlerId)>>,
    tray: Rc<Tray>,
}

impl Panel {
    fn new(panels: &Panels, monitor: &gdk::Monitor) -> Rc<Self> {
        let connector = monitor.connector().map(String::from).unwrap_or_default();
        let window = gtk::Window::builder()
            .application(&panels.application)
            .title(gettext("Panel"))
            .css_classes(["panel"])
            .name(css_name(&connector))
            .build();
        window.init_layer_shell();
        window.set_namespace(Some("panel"));
        window.set_layer(Layer::Top);
        window.set_monitor(Some(monitor));
        for edge in [Edge::Top, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.auto_exclusive_zone_enable();
        // The app menu is for the window that has the focus, so clicking
        // the bar must leave it there.
        window.set_keyboard_mode(KeyboardMode::None);
        let lanes = Lane::ALL.map(|_| gtk::Box::builder().css_classes(["panel-island"]).build());
        let bar = gtk::CenterBox::builder()
            .css_classes(["panel-bar"])
            .start_widget(&lanes[0])
            .center_widget(&lanes[1])
            .end_widget(&lanes[2])
            .build();
        menu::glass_tooltips(&panels.shell.glass, bar.upcast_ref());
        let panel = Rc::new(Self {
            shell: Rc::clone(&panels.shell),
            settings: panels.settings.clone(),
            monitor: monitor.clone(),
            flares: Flares::new(&window, &connector),
            connector,
            body: framed(&window, &bar),
            window,
            bar,
            lanes,
            placed: RefCell::default(),
            hovered: RefCell::default(),
            lensed: RefCell::default(),
            tray: Rc::clone(&panels.tray),
        });
        panel.follow();
        panel.window.present();
        panel.fit_on_layout();
        panel
    }

    fn fit_on_layout(self: &Rc<Self>) {
        if let Some(surface) = self.window.surface() {
            let weak = Rc::downgrade(self);
            surface.connect_layout(move |_, _, _| {
                if let Some(panel) = weak.upgrade() {
                    panel.fit_zone();
                    panel.fit_width();
                }
            });
        }
    }

    fn follow(self: &Rc<Self>) {
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| {
            if let Some(panel) = weak.upgrade() {
                let picked = panel.bar.pick(x, y, gtk::PickFlags::DEFAULT);
                panel
                    .hovered
                    .replace(picked.and_then(|picked| applet(&picked)));
                panel.lens();
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            if let Some(panel) = weak.upgrade() {
                panel.hovered.replace(None);
                panel.lens();
            }
        });
        self.bar.add_controller(motion);
        let panel = Rc::downgrade(self);
        menu::click_through(&self.window, move |picked, closed, button| {
            if let Some(panel) = panel.upgrade() {
                panel.open_through(picked, closed, button);
            }
        });
    }

    fn lens(self: &Rc<Self>) {
        let glass = &self.shell.glass;
        let has_glass = GLASS.contains(&self.string("style", "scheme").as_str());
        let hovered = self.hovered.borrow().clone();
        let wanted = |applet: &gtk::Widget| {
            has_glass
                && (hovered.as_ref() == Some(applet)
                    || applet.state_flags().contains(gtk::StateFlags::CHECKED))
        };
        let (kept, gone): (Vec<_>, Vec<_>) = self
            .lensed
            .take()
            .into_iter()
            .partition(|(applet, _)| wanted(applet));
        for (applet, handler) in gone {
            applet.disconnect(handler);
            glass.unmake(&applet);
        }
        self.lensed.replace(kept);
        let Some(hovered) = hovered.clone().filter(|hovered| {
            wanted(hovered) && !self.lensed.borrow().iter().any(|(kept, _)| kept == hovered)
        }) else {
            return;
        };
        hovered.add_css_class(meridian_glass::TRANSIENT);
        glass.make(&hovered, Corners::Pill, Tier::Inset);
        let weak = Rc::downgrade(self);
        let handler = hovered.connect_state_flags_changed(move |_, _| {
            if let Some(panel) = weak.upgrade() {
                panel.lens();
            }
        });
        self.lensed.borrow_mut().push((hovered, handler));
    }

    fn fit_zone(&self) {
        let styled = |styles: &[&str]| styles.iter().any(|&style| self.window.has_css_class(style));
        let surface = self.window.surface();
        if !styled(&CASTING) {
            self.window.auto_exclusive_zone_enable();
            if let Some(surface) = surface {
                surface.set_input_region(None);
            }
            return;
        }
        let (width, height) = (self.window.width(), self.window.height());
        if height <= 0 {
            return;
        }
        let clear = if styled(&FLOATING) {
            room::given_to_tiles(FLOATING_PADDING)
        } else {
            0
        };
        self.window.set_exclusive_zone(height - SHADOW_ROOM - clear);
        if let Some(surface) = surface {
            let bar = gtk::cairo::RectangleInt::new(0, 0, width, height - SHADOW_ROOM);
            surface.set_input_region(Some(&gtk::cairo::Region::create_rectangle(&bar)));
        }
    }

    fn fit_width(&self) {
        let style = self.string("style", "scheme");
        let narrowed = if style == "attached" {
            Some(self.body.upcast_ref::<gtk::Widget>())
        } else if FLOATING.contains(&style.as_str()) {
            Some(self.bar.upcast_ref())
        } else {
            None
        };
        let width = self.window.width();
        let side = narrowed.filter(|_| width > 0).map_or(0, |_| {
            let gap = room::outer_gap();
            let percent = self
                .settings
                .as_ref()
                .filter(|settings| has_key(settings, "width"))
                .map_or(100, |settings| settings.int("width").clamp(30, 100));
            gap + (width - 2 * gap).max(0) * (100 - percent) / 200
        });
        for widget in [self.body.upcast_ref::<gtk::Widget>(), self.bar.upcast_ref()] {
            let margin = if narrowed == Some(widget) { side } else { 0 };
            widget.set_margin_start(margin);
            widget.set_margin_end(margin);
        }
        if style == "attached" && width > 0 {
            self.flares
                .fit(&self.shell.glass, &self.body, side.min(ATTACHED_RADIUS));
        }
    }

    fn open_through(&self, picked: &gtk::Widget, closed: &gtk::Widget, button: u32) {
        if picked == closed || picked.is_ancestor(closed) {
            return;
        }
        let mut ancestors = std::iter::successors(Some(picked.clone()), gtk::Widget::parent);
        if button == gdk::BUTTON_PRIMARY
            && let Some(opener) = ancestors.find(|widget| {
                widget.is::<gtk::MenuButton>()
                    || widget.has_css_class("panel-search")
                    || widget.has_css_class("panel-program")
            })
        {
            match opener.downcast::<gtk::MenuButton>() {
                Ok(menu_button) => menu_button.popup(),
                Err(search) => {
                    if let Some(search) = search.downcast_ref::<gtk::Button>() {
                        search.emit_clicked();
                    }
                }
            }
            return;
        }
        self.tray.open_through(picked, button);
    }

    fn string(&self, key: &str, fallback: &str) -> String {
        self.settings.as_ref().map_or_else(
            || fallback.to_owned(),
            |settings| settings.string(key).into(),
        )
    }

    fn clear_lanes(&self) {
        for lane in &self.lanes {
            while let Some(child) = lane.first_child() {
                lane.remove(&child);
            }
        }
    }

    fn place_applets(&self, panels: &Panels, layout: Vec<Placement>) {
        let mut old = self.placed.take();
        let mut placed: Vec<(Placement, Applet)> = Vec::new();
        for placement in layout {
            if placed
                .iter()
                .any(|(other, _)| other.instance == placement.instance)
            {
                continue;
            }
            let kept = old
                .iter()
                .position(|(other, _)| other.instance == placement.instance)
                .map(|at| old.remove(at).1)
                .filter(|applet| runs_as_enabled(panels, &placement, applet));
            let Some(applet) = kept.or_else(|| make_applet(panels, &placement)) else {
                tracing::warn!("no applet {:?} to place", placement.instance);
                continue;
            };
            placed.push((placement, applet));
        }
        for (placement, applet) in &placed {
            let lane = &self.lanes[placement.lane.index()];
            if placement.lane == Lane::Center
                && let Some(balance) = applet.balance()
            {
                lane.prepend(&balance);
            }
            lane.append(&applet.widget());
        }
        for (index, lane) in Lane::ALL.into_iter().enumerate() {
            self.lanes[index]
                .set_visible(placed.iter().any(|(placement, _)| placement.lane == lane));
        }
        let records = placed
            .iter()
            .any(|(_, applet)| matches!(applet, Applet::Record(_)));
        for (_, applet) in &placed {
            if let Applet::Privacy(privacy) = applet {
                privacy.leave_recording(records);
            }
        }
        self.placed.replace(placed);
    }

    fn apply_settings(&self, panels: &Panels, layout: Vec<Placement>) {
        let style = self.string("style", "scheme");
        for name in ["scheme", "solid", "floating", "floating-bar", "attached"] {
            if style == name {
                self.window.add_css_class(name);
            } else {
                self.window.remove_css_class(name);
            }
        }
        for island in &self.lanes {
            if style == "floating" {
                self.shell.glass.make(island, Corners::Pill, Tier::Bar);
            } else {
                self.shell.glass.unmake(island);
            }
        }
        if style == "floating-bar" {
            self.shell.glass.make(&self.bar, Corners::Pill, Tier::Bar);
        } else {
            self.shell.glass.unmake(&self.bar);
        }
        if style != "attached" {
            self.flares.width.set(None);
            self.shell.glass.unmake(&self.body);
        }
        if style == "scheme" {
            self.shell
                .glass
                .make(&self.window, Corners::Radius(0), Tier::Bar);
        } else {
            self.shell.glass.unmake(&self.window);
        }
        self.body
            .set_margin_bottom(if CASTING.contains(&style.as_str()) {
                SHADOW_ROOM
            } else {
                0
            });
        self.place_applets(panels, layout);
        // A window keeps the size it had, and the bar gets shorter too.
        self.window.set_default_size(1, 1);
        self.fit_zone();
        self.fit_width();
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.window.destroy();
    }
}

fn open_settings() {
    let (Some(settings), Some(display)) = (
        gio_unix::DesktopAppInfo::new("org.meridian.Settings.desktop"),
        gdk::Display::default(),
    ) else {
        tracing::warn!("meridian-settings is not installed");
        return;
    };
    apps::launch(&settings, false, &display);
}

fn runs_as_enabled(panels: &Panels, placement: &Placement, applet: &Applet) -> bool {
    let Applet::Program(button) = applet else {
        return true;
    };
    panels
        .program(placement.kind())
        .is_some_and(|manifest| manifest.folder == button.program.folder())
}

fn make_applet(panels: &Panels, placement: &Placement) -> Option<Applet> {
    let shell = &panels.shell;
    let applet = match placement.kind() {
        "search" => Applet::Search(applets::search()),
        "workspaces" => Applet::Workspaces(Dots::new(&shell.wayland)),
        "window" => Applet::Window(FocusedWindow::new()),
        "clock" => Applet::Clock(Clock::new(shell, panels.settings.as_ref())),
        "privacy" => Applet::Privacy(Privacy::new(shell)),
        "keyboard-layout" => Applet::KeyboardLayout(KeyboardLayout::new(shell)),
        "on-screen-keyboard" => Applet::OnScreenKeyboard(OnScreenKeyboard::new()),
        "tray" => return Some(Applet::Tray(Rc::clone(&panels.tray))),
        "control-center" => {
            return Some(Applet::ControlCenter(Rc::clone(&panels.control_center)));
        }
        "now-playing" => Applet::NowPlaying(PanelNowPlaying::new(
            shell,
            Look::for_instance(panels.settings.as_ref(), &placement.instance),
        )),
        "record" => Applet::Record(Record::new(shell)),
        "clipboard" => Applet::Clipboard(applets::clipboard()),
        "keep-awake" => Applet::Toggle(applets::toggle(
            panels.control_center.keep_awake(),
            "preferences-desktop-screensaver-symbolic",
            "preferences-desktop-screensaver-symbolic",
            &gettext("Keep the Screen On"),
        )),
        "do-not-disturb" => Applet::Toggle(applets::toggle(
            panels.control_center.do_not_disturb(),
            "preferences-system-notifications-symbolic",
            "notifications-disabled-symbolic",
            &gettext("Do Not Disturb"),
        )),
        "system-monitor" => Applet::SystemMonitor(PanelMonitor::new(
            shell,
            Choice::for_instance(panels.settings.as_ref(), &placement.instance),
        )),
        kind => {
            let panel = panels.settings.as_ref()?;
            let manifest = panels.program(kind)?;
            let settings = program::settings_json(&meridian_applets::settings::values(
                panel,
                &placement.instance,
                &manifest.settings,
            ));
            let program = Program::start(manifest, &placement.instance, "panel", settings);
            Applet::Program(PanelButton::new(shell, &program))
        }
    };
    menu::glass_tooltips(&shell.glass, &applet.widget());
    Some(applet)
}

fn css_name(connector: &str) -> String {
    let name: String = connector
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect();
    format!("panel-{name}")
}

fn style_provider(window: &gtk::Window) -> gtk::CssProvider {
    let provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &WidgetExt::display(window),
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    provider
}

struct Flares {
    style: gtk::CssProvider,
    window: String,
    width: Cell<Option<i32>>,
}

impl Flares {
    fn new(window: &gtk::Window, connector: &str) -> Self {
        Self {
            style: style_provider(window),
            window: css_name(connector),
            width: Cell::default(),
        }
    }

    fn fit(&self, glass: &Rc<Glass>, body: &gtk::Overlay, width: i32) {
        if self.width.replace(Some(width)) == Some(width) {
            return;
        }
        glass.make(
            body,
            Corners::Each([-width, -width, ATTACHED_RADIUS, ATTACHED_RADIUS]),
            Tier::Bar,
        );
        let fill = "var(--glass-fill, var(--window-bg-color))";
        let side = |at: &str| {
            format!(
                "window#{}.panel.attached .panel-flare.{at} {{ min-width: {width}px; \
                 min-height: {width}px; background-image: radial-gradient(circle {width}px \
                 at {} 100%, transparent {}px, {fill} {}px); }}",
                self.window,
                if at == "start" { "0" } else { "100%" },
                f64::from(width) - 0.5,
                f64::from(width) + 0.5,
            )
        };
        self.style.load_from_string(&if width > 0 {
            side("start") + &side("end")
        } else {
            String::new()
        });
    }
}

fn text_on(background: &gdk::RGBA) -> &'static str {
    let linear = |channel: f32| {
        if channel <= 0.040_45 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = 0.2126 * linear(background.red())
        + 0.7152 * linear(background.green())
        + 0.0722 * linear(background.blue());
    if 1.05 / (luminance + 0.05) >= (luminance + 0.05) / 0.05 {
        "white"
    } else {
        "black"
    }
}

/// `bar` in the child of `window`, with the curves an attached bar meets the
/// edge with past its ends, empty in the other styles. They are in it, so
/// that they take its color, glass or not.
fn framed(window: &gtk::Window, bar: &gtk::CenterBox) -> gtk::Overlay {
    let body = gtk::Overlay::builder()
        .child(bar)
        .overflow(gtk::Overflow::Visible)
        .css_classes(["panel-body"])
        .build();
    for side in ["start", "end"] {
        body.add_overlay(
            &gtk::Box::builder()
                .css_classes(["panel-flare", side])
                .can_target(false)
                .build(),
        );
    }
    body.connect_get_child_position(|body, flare| {
        let (_, size, _, _) = flare.measure(gtk::Orientation::Horizontal, -1);
        let x = if flare.has_css_class("start") {
            -size
        } else {
            body.width()
        };
        Some(gdk::Rectangle::new(x, 0, size, size))
    });
    window.set_child(Some(&body));
    body
}

fn applet(picked: &gtk::Widget) -> Option<gtk::Widget> {
    let ancestors = || std::iter::successors(Some(picked.clone()), gtk::Widget::parent);
    ancestors()
        .find(|widget| widget.has_css_class("workspaces"))
        .or_else(|| ancestors().find(ObjectExt::is::<gtk::Button>))
}

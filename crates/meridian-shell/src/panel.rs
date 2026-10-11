//! The bar across the top of the display: Search, the workspaces and the
//! focused window, whose app's menu it opens, on the left; the clock in the
//! middle, and beside it what apps listen to or watch; the tray, the
//! keyboard layout and the Control Center on the right.

mod calendar;
mod layout;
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
    calendar::Calendar, layout::KeyboardLayout, privacy::Privacy, tray::Tray, workspaces::Dots,
};
use crate::{
    Shell, apps,
    control_center::ControlCenter,
    menu::{self, Opens},
    motion::{self, has_key, settings_if_installed},
    question::{Answer, Question},
    room, search_card, session,
    wayland::{Change, ListenerId, Window},
};
use meridian_glass::{Corners, Glass, Tier};
use meridian_i18n::{gettext, gettext_f};

const STYLE: &str = include_str!("panel/panel.css");
const FLOATING_PADDING: i32 = 4;
const FLOATING: [&str; 2] = ["floating", "floating-bar"];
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

pub struct Panel {
    shell: Rc<Shell>,
    application: adw::Application,
    settings: Option<gio::Settings>,
    interface: Option<gio::Settings>,
    window: gtk::Window,
    bar: gtk::CenterBox,
    body: gtk::Overlay,
    solid: gtk::CssProvider,
    flares: Flares,
    start: gtk::Box,
    middle: gtk::Box,
    end: gtk::Box,
    app: gtk::MenuButton,
    app_icon: gtk::Image,
    app_name: gtk::Label,
    dots: Rc<Dots>,
    time: gtk::Label,
    calendar: Rc<Calendar>,
    tick: RefCell<Option<glib::SourceId>>,
    focused: RefCell<Option<Window>>,
    hovered: RefCell<Option<gtk::Widget>>,
    lensed: RefCell<Vec<(gtk::Widget, glib::SignalHandlerId)>>,
    listener: RefCell<Option<ListenerId>>,
    apps_listener: RefCell<Option<u64>>,
    _privacy: Rc<Privacy>,
    _keyboard_layout: Rc<KeyboardLayout>,
    tray: Rc<Tray>,
    _control_center: Rc<ControlCenter>,
}

impl Panel {
    pub fn new(shell: &Rc<Shell>, application: &adw::Application) -> Rc<Self> {
        motion::add_timed_style(STYLE);
        let window = gtk::Window::builder()
            .application(application)
            .title(gettext("Panel"))
            .css_classes(["panel"])
            .build();
        window.init_layer_shell();
        window.set_namespace(Some("panel"));
        window.set_layer(Layer::Top);
        for edge in [Edge::Top, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.auto_exclusive_zone_enable();
        // The app menu is for the window that has the focus, so clicking
        // the bar must leave it there.
        window.set_keyboard_mode(KeyboardMode::None);

        let dots = Dots::new(&shell.wayland);
        let app_icon = gtk::Image::new();
        let app_name = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(48)
            .build();
        // A child rather than a label, which would come with an arrow.
        let app_content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        app_content.append(&app_icon);
        app_content.append(&app_name);
        let app = gtk::MenuButton::builder()
            .has_frame(false)
            .child(&app_content)
            .css_classes(["panel-app"])
            .build();
        let start = start_island(&dots.widget, &app);

        let time = gtk::Label::new(None);
        let settings = settings_if_installed("org.meridian.panel");
        let calendar = Calendar::new(shell, settings.as_ref());
        let clock = gtk::MenuButton::builder()
            .has_frame(false)
            .child(&time)
            .popover(&calendar.popover)
            .build();
        let control_center = ControlCenter::new(shell, application, &window);
        let middle = gtk::Box::builder().css_classes(["panel-island"]).build();
        let privacy = Privacy::new(shell);
        middle.append(&privacy.balance);
        middle.append(&clock);
        middle.append(&privacy.widget);
        let keyboard_layout = KeyboardLayout::new(shell);
        let tray = Tray::new(shell);
        let end = gtk::Box::builder().css_classes(["panel-island"]).build();
        end.append(&tray.widget);
        end.append(&keyboard_layout.widget);
        end.append(&control_center.button);

        let bar = gtk::CenterBox::builder()
            .css_classes(["panel-bar"])
            .start_widget(&start)
            .center_widget(&middle)
            .end_widget(&end)
            .build();
        menu::glass_tooltips(&shell.glass, bar.upcast_ref());

        let panel = Rc::new(Self {
            shell: Rc::clone(shell),
            application: application.clone(),
            settings,
            interface: settings_if_installed("org.gnome.desktop.interface"),
            solid: style_provider(&window),
            flares: Flares::new(&window),
            body: framed(&window, &bar),
            window,
            bar,
            start,
            middle,
            end,
            app,
            app_icon,
            app_name,
            dots,
            time,
            calendar,
            tick: RefCell::default(),
            focused: RefCell::default(),
            hovered: RefCell::default(),
            lensed: RefCell::default(),
            listener: RefCell::default(),
            apps_listener: RefCell::default(),
            _privacy: privacy,
            _keyboard_layout: keyboard_layout,
            tray,
            _control_center: control_center,
        });
        panel.add_actions();
        panel.follow();
        panel.tick_clock();
        panel.apply_settings();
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

    fn follow_pointer(self: &Rc<Self>) {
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
        if !FLOATING
            .iter()
            .any(|&style| self.window.has_css_class(style))
        {
            self.window.auto_exclusive_zone_enable();
            return;
        }
        let height = self.window.height();
        if height > 0 {
            self.window
                .set_exclusive_zone(height - room::given_to_tiles(FLOATING_PADDING));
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

    fn add_actions(self: &Rc<Self>) {
        for &name in ACTIONS {
            let action = gio::SimpleAction::new(name, None);
            let panel = Rc::downgrade(self);
            action.connect_activate(move |action, _| {
                if let Some(panel) = panel.upgrade() {
                    panel.run_action(&action.name(), false);
                }
            });
            self.application.add_action(&action);
        }
    }

    fn follow(self: &Rc<Self>) {
        self.follow_pointer();
        let panel = Rc::downgrade(self);
        menu::click_through(&self.window, move |picked, closed, button| {
            if let Some(panel) = panel.upgrade() {
                panel.open_through(picked, closed, button);
            }
        });
        let panel = Rc::downgrade(self);
        self.listener
            .replace(Some(self.shell.wayland.connect_changed(move |change| {
                let Some(panel) = panel.upgrade() else {
                    return;
                };
                match change {
                    Change::Windows => panel.show_app(),
                    Change::Workspaces => panel.show_workspaces(),
                    Change::Moved | Change::Pictures | Change::Copied => {}
                }
            })));
        let panel = Rc::downgrade(self);
        self.apps_listener
            .replace(Some(self.shell.apps.connect_changed(move || {
                if let Some(panel) = panel.upgrade() {
                    panel.show_app();
                }
            })));
        if let Some(interface) = &self.interface {
            let panel = Rc::downgrade(self);
            interface.connect_changed(None, move |_, _| {
                if let Some(panel) = panel.upgrade() {
                    if let Some(tick) = panel.tick.take() {
                        tick.remove();
                    }
                    panel.tick_clock();
                }
            });
        }
        for settings in self.settings.iter().chain(room::behaviour().as_ref()) {
            let panel = Rc::downgrade(self);
            settings.connect_changed(None, move |_, _| {
                if let Some(panel) = panel.upgrade() {
                    panel.apply_settings();
                }
            });
        }
    }

    fn open_through(&self, picked: &gtk::Widget, closed: &gtk::Widget, button: u32) {
        if picked == closed || picked.is_ancestor(closed) {
            return;
        }
        let mut ancestors = std::iter::successors(Some(picked.clone()), gtk::Widget::parent);
        if button == gdk::BUTTON_PRIMARY
            && let Some(opener) = ancestors.find(|widget| {
                widget.is::<gtk::MenuButton>() || widget.has_css_class("panel-search")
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

    fn flag(&self, key: &str, fallback: bool) -> bool {
        self.settings
            .as_ref()
            .map_or(fallback, |settings| settings.boolean(key))
    }

    fn show_app(&self) {
        let focused = self
            .shell
            .wayland
            .windows()
            .into_iter()
            .find(|window| window.activated);
        let Some(window) = &focused else {
            self.focused.replace(None);
            self.app.set_visible(false);
            return;
        };
        let app = self.shell.apps.for_app_id(&window.app_id);
        let name = app.as_ref().map_or_else(
            || {
                if window.app_id.is_empty() {
                    window.title.clone()
                } else {
                    window.app_id.clone()
                }
            },
            |app| gio::prelude::AppInfoExt::name(app).to_string(),
        );
        let label = self.string("window-label", "title");
        self.app_name.set_text(if label == "title" {
            &window.title
        } else {
            &name
        });
        self.app_name.set_visible(label != "none");
        // The installed app's icon first, as the dock shows it.
        if let Some(icon) = app.as_ref().and_then(gio::prelude::AppInfoExt::icon) {
            self.app_icon.set_from_gicon(&icon);
        } else if let Some(image) = &window.icon_image {
            self.app_icon.set_paintable(Some(image));
        } else {
            self.app_icon.set_icon_name(Some(
                window
                    .icon_name
                    .as_deref()
                    .unwrap_or("application-x-executable"),
            ));
        }
        self.app_icon.set_visible(self.flag("window-icon", true));
        let menu = gio::Menu::new();
        if app.is_some() {
            menu.append(Some(&gettext("New Window")), Some("app.new-window"));
        }
        menu.append(
            Some(&gettext_f("Quit {app}", &[("app", &name)])),
            Some("app.quit-app"),
        );
        self.app.set_menu_model(Some(&menu));
        if let Some(popover) = self.app.popover() {
            menu::dress(&self.shell, &popover, Opens::Downward);
        }
        self.app.set_visible(true);
        self.focused.replace(focused);
    }

    fn show_workspaces(&self) {
        self.dots.show();
        self.dots
            .widget
            .set_visible(self.shell.wayland.has_workspaces() && self.flag("show-workspaces", true));
    }

    fn apply_settings(&self) {
        let style = self.string("style", "scheme");
        for name in ["scheme", "solid", "floating", "floating-bar", "attached"] {
            if style == name {
                self.window.add_css_class(name);
            } else {
                self.window.remove_css_class(name);
            }
        }
        let color = gdk::RGBA::parse(self.string("solid-color", "#000000").as_str())
            .unwrap_or(gdk::RGBA::BLACK);
        self.solid.load_from_string(&format!(
            "window.panel.solid {{ background-color: {color}; color: {}; }}",
            text_on(&color)
        ));
        for island in [&self.start, &self.middle, &self.end] {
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
        // A window keeps the size it had, and the bar gets shorter too.
        self.window.set_default_size(1, 1);
        self.fit_zone();
        self.fit_width();
        self.show_workspaces();
        self.show_app();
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
        if let Ok(text) = now.format(&format) {
            self.time.set_text(&text);
        }
    }

    fn tick_clock(self: &Rc<Self>) {
        let Ok(now) = glib::DateTime::now_local() else {
            return;
        };
        self.show_clock(&now);
        self.calendar.tick(&now);
        let into_second = u64::try_from(now.microsecond() / 1000).unwrap_or(0);
        let left = if self.clock_flag("clock-show-seconds", false) {
            1000 - into_second
        } else {
            u64::try_from(60 - now.second()).unwrap_or(0) * 1000 - into_second
        };
        let panel = Rc::downgrade(self);
        // A little past the turn, so that it has turned when the time is
        // read.
        let tick = glib::timeout_add_local_once(Duration::from_millis(left + 10), move || {
            if let Some(panel) = panel.upgrade() {
                panel.tick.replace(None);
                panel.tick_clock();
            }
        });
        self.tick.replace(Some(tick));
    }

    /// Restart, Shut Down and Log Out close every window, so they ask
    /// first, then run again confirmed.
    fn run_action(self: &Rc<Self>, name: &str, confirmed: bool) {
        match (name, confirmed) {
            ("new-window", _) => self.new_window(),
            ("quit-app", _) => self.quit_app(),
            ("settings", _) => self.open_settings(),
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

    fn open_settings(&self) {
        if let Some(settings) = gio_unix::DesktopAppInfo::new("org.meridian.Settings.desktop") {
            apps::launch(&settings, false, &WidgetExt::display(&self.window));
        } else {
            tracing::warn!("meridian-settings is not installed");
        }
    }

    fn new_window(&self) {
        let focused = self.focused.borrow();
        if let Some(app) = focused
            .as_ref()
            .and_then(|window| self.shell.apps.for_app_id(&window.app_id))
        {
            apps::launch(&app, true, &WidgetExt::display(&self.window));
        }
    }

    fn quit_app(&self) {
        let Some(focused) = self.focused.borrow().clone() else {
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
            extra: None,
        };
        let (panel, action) = (Rc::downgrade(self), action.to_owned());
        question.ask(&self.shell, move || {
            if let Some(panel) = panel.upgrade() {
                panel.run_action(&action, true);
            }
        });
    }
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
    width: Cell<Option<i32>>,
}

impl Flares {
    fn new(window: &gtk::Window) -> Self {
        Self {
            style: style_provider(window),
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
                "window.panel.attached .panel-flare.{at} {{ min-width: {width}px; \
                 min-height: {width}px; background-image: radial-gradient(circle {width}px \
                 at {} 100%, transparent {}px, {fill} {}px); }}",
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

fn start_island(workspaces: &impl IsA<gtk::Widget>, app: &gtk::MenuButton) -> gtk::Box {
    let search = gtk::Button::builder()
        .icon_name("system-search-symbolic")
        .tooltip_text(gettext("Search"))
        .action_name(format!("app.{}", search_card::ACTION))
        .css_classes(["panel-search"])
        .build();
    let start = gtk::Box::builder().css_classes(["panel-island"]).build();
    start.append(&search);
    start.append(workspaces);
    start.append(app);
    start
}

impl Drop for Panel {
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
        self.window.destroy();
    }
}

fn applet(picked: &gtk::Widget) -> Option<gtk::Widget> {
    let ancestors = || std::iter::successors(Some(picked.clone()), gtk::Widget::parent);
    ancestors()
        .find(|widget| widget.has_css_class("workspaces"))
        .or_else(|| ancestors().find(ObjectExt::is::<gtk::Button>))
}

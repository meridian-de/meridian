//! The bar across the top of each display, its applets in three lanes as
//! the layout in `org.meridian.panel` places them: out of the box Search,
//! the workspaces and the focused window, whose app's menu it opens, on the
//! left; the clock in the middle, and beside it what apps listen to or
//! watch; the tray, the keyboard layout and the Control Center on the
//! right.

mod applets;
mod calendar;
mod clock;
pub(crate) mod control_center;
pub(crate) mod dots;
pub(crate) mod events;
mod header;
mod look;
mod privacy;
mod switcher;
mod tray;

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use gio::prelude::*;
use meridian_applets::{BuiltIn, Lane, Placement};
use meridian_config::groups;
use meridian_i18n::gettext;
use meridian_toolkit::{
    App, Component, Context, Output, Placed, Sender, Surface, Timer, canvas::Color, style::Choices,
};
use wayland_client::protocol::wl_surface::WlSurface;

use self::{
    applets::{Choice, Layouts},
    calendar::Calendar,
    control_center::Center,
    privacy::Privacy,
    tray::Tray,
};
use crate::{
    Shell,
    app_grid::Pull,
    apps, config,
    kept_settings::KeptSettings,
    monitor, motion, now_playing,
    program::{self, Enabled},
    question::{Answer, Question, Typed},
    room, session, system_monitor,
    wayland::{Change, ListenerId},
};

const ACTIONS: &[&str] = &[
    "control-center",
    "new-window",
    "quit-app",
    "settings",
    "lock",
    "suspend",
    "restart",
    "power-off",
    "log-out",
    "volume-up",
    "volume-down",
    "volume-mute",
    "mic-mute",
    "brightness-up",
    "brightness-down",
    "play-pause",
    "next-track",
    "previous-track",
];
const BRIGHTNESS_OSD: &str = "brightness-osd";
const CENTER_PULL: &str = "control-center-pull";

pub struct Bar {
    app: App<Bars>,
    listeners: Listeners,
    shell: Rc<Shell>,
    application: gio::Application,
}

struct Listeners {
    wayland: ListenerId,
    apps: u64,
    settings: Vec<(gio::Settings, glib::SignalHandlerId)>,
    _enabled: Option<Rc<Enabled>>,
    meridian: Vec<glib::JoinHandle<()>>,
    _recording: crate::screenshot::Following,
    _mobile: config::Following,
}

impl Bar {
    /// A bar on each display, made as one is plugged in and gone as it is
    /// unplugged, with the app actions its menus run.
    pub fn install(shell: &Rc<Shell>, application: &gio::Application) -> Self {
        let app = App::new(&shell.display, |sender| {
            Bars::new(sender, shell, application)
        });
        let sender = app.sender();
        add_actions(application, &sender);
        let listeners = follow(shell, &sender);
        Self {
            app,
            listeners,
            shell: Rc::clone(shell),
            application: application.clone(),
        }
    }
}

impl Drop for Bar {
    fn drop(&mut self) {
        self.shell.wayland.disconnect(self.listeners.wayland);
        self.shell.apps.disconnect(self.listeners.apps);
        for (settings, handler) in self.listeners.settings.drain(..) {
            settings.disconnect(handler);
        }
        for heard in self.listeners.meridian.drain(..) {
            heard.abort();
        }
        for name in ACTIONS.iter().chain([&BRIGHTNESS_OSD, &CENTER_PULL]) {
            self.application.remove_action(name);
        }
        self.app.with(|bars| bars.shell.wayland.keep_awake(false));
    }
}

fn add_actions(application: &gio::Application, sender: &Sender<Message>) {
    for &name in ACTIONS {
        let action = gio::SimpleAction::new(name, None);
        let told = sender.clone();
        action.connect_activate(move |action, _| {
            told.send(Message::Action(action.name().to_string(), false));
        });
        application.add_action(&action);
    }
    let action = gio::SimpleAction::new(BRIGHTNESS_OSD, Some(glib::VariantTy::DOUBLE));
    let told = sender.clone();
    action.connect_activate(move |_, level| {
        if let Some(level) = level.and_then(glib::Variant::get::<f64>) {
            told.send(Message::BrightnessShown(level.clamp(0.0, 1.0)));
        }
    });
    application.add_action(&action);
    let action = gio::SimpleAction::new(CENTER_PULL, Some(glib::VariantTy::STRING));
    let told = sender.clone();
    action.connect_activate(move |_, word| {
        if let Some(pull) = word.and_then(|word| word.str()).and_then(Pull::parse) {
            told.send(Message::PullCenter(pull));
        }
    });
    application.add_action(&action);
}

fn follow(shell: &Rc<Shell>, sender: &Sender<Message>) -> Listeners {
    let told = sender.clone();
    let wayland = shell.wayland.connect_changed(move |change| match change {
        Change::Windows => told.send(Message::Windows),
        Change::Workspaces => told.send(Message::Workspaces),
        Change::Moved | Change::Pictures | Change::Copied => {}
    });
    let told = sender.clone();
    let apps = shell
        .apps
        .connect_changed(move || told.send(Message::Windows));
    let told = sender.clone();
    shell
        .display
        .on_outputs(move |outputs| told.send(Message::Outputs(outputs.to_vec())));
    let mut settings = Vec::new();
    let mut watch = |schema: Option<gio::Settings>, key: Option<&str>, message: Message| {
        if let Some(watched) = schema {
            let told = sender.clone();
            let handler = watched.connect_changed(key, move |_, _| told.send(message.clone()));
            settings.push((watched, handler));
        }
    };
    let panel = motion::settings_if_installed(meridian_applets::PANEL_SCHEMA);
    watch(panel.clone(), None, Message::Settings);
    watch(
        motion::settings_if_installed("org.gnome.desktop.interface"),
        None,
        Message::Clock,
    );
    watch(
        motion::settings_if_installed("org.gnome.desktop.notifications"),
        Some("show-banners"),
        Message::Quiet,
    );
    watch(
        motion::settings_if_installed("org.gnome.desktop.calendar"),
        Some(calendar::WEEK_NUMBERS),
        Message::Weeks,
    );
    // Only the room kept around tiles, and the battery's levels.
    for key in room::KEYS {
        watch(room::behaviour(), Some(key), Message::Room);
    }
    for key in ["low-battery-level", "critical-battery-level"] {
        watch(room::behaviour(), Some(key), Message::Room);
    }
    let device = meridian_device::behaviour_settings();
    watch(
        device.clone(),
        Some(meridian_device::DEVICE_TYPE),
        Message::Settings,
    );
    // Told only of keys read since connecting.
    meridian_device::of(device.as_ref());
    let enabled = panel.as_ref().map(|panel| {
        let told = sender.clone();
        Enabled::new(panel, move || told.send(Message::Settings))
    });
    if let Some(enabled) = &enabled {
        sender.send(Message::Enabled(Rc::clone(enabled)));
    }
    let told = sender.clone();
    let keyboard = session::follow_meridian(&["--state", "on-screen-keyboard"], move |event| {
        if event["event"] == "on-screen-keyboard" {
            told.send(Message::Keyboard(
                event["available"] == true,
                event["shown"] == true,
            ));
        }
    });
    let told = sender.clone();
    let layouts = session::follow_meridian(&["keyboard-layout"], move |event| {
        if event["event"] == "keyboard-layout" {
            told.send(Message::Layouts(Layouts::from(event)));
        }
    });
    let told = sender.clone();
    glib::spawn_future_local(async move {
        let answer = session::ask_meridian(&["keyboard-layout"]).await;
        if let Some(value) = answer
            .ok()
            .and_then(|answer| serde_json::from_str::<serde_json::Value>(&answer).ok())
        {
            told.send(Message::Layouts(Layouts::from(&value)));
        }
    });
    let told = sender.clone();
    let recording = shell
        .screenshots
        .follow_recording(move |recording| told.send(Message::Recording(recording)));
    privacy::follow(sender);
    let told = sender.clone();
    let mobile = config::follow::<groups::Mobile>(move |_| told.send(Message::Settings));
    Listeners {
        wayland,
        apps,
        settings,
        _enabled: enabled,
        meridian: vec![keyboard, layouts, follow_home(sender)],
        _recording: recording,
        _mobile: mobile,
    }
}

fn follow_home(sender: &Sender<Message>) -> glib::JoinHandle<()> {
    let told = sender.clone();
    session::follow_meridian(&["home"], move |event| {
        if event["event"] == "home" {
            told.send(Message::Center(control_center::Event::Home));
        }
    })
}

#[derive(Clone)]
enum Message {
    Windows,
    Workspaces,
    Settings,
    Room,
    Clock,
    Weeks,
    Tick,
    Quiet,
    Enabled(Rc<Enabled>),
    Outputs(Vec<Output>),
    Made(String, WlSurface),
    Shown,
    Covered(String, bool),
    Behind(String, f32),
    Tint(String, Option<Color>),
    ClockPlaced(String, Placed),
    Keyboard(bool, bool),
    Layouts(Layouts),
    Recording(bool),
    Recorded,
    Privacy(Privacy),
    Readings,
    NowPlaying(now_playing::Event),
    Program(String, program::Event),
    Pressed(String, String),
    Middle(String, String),
    Secondary(String, String),
    Beside(String),
    LeftOut(String, Lane, usize, Vec<String>),
    More(String, Lane),
    Wheel(String, f32),
    Rested(String, String),
    Switcher(switcher::Event),
    MenuClosed,
    Chose(Choice),
    Turn(i32),
    Today,
    Choose(i32),
    EventsRead(Vec<events::Event>),
    EventsChanged,
    Tray(tray::Event),
    Center(control_center::Event),
    Action(String, bool),
    BrightnessShown(f64),
    PullCenter(Pull),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Spot {
    output: String,
    instance: String,
}

impl Spot {
    fn more(output: &str, lane: Lane) -> Self {
        Self {
            output: output.to_owned(),
            instance: format!("#more-{}", lane.name()),
        }
    }
}

struct Bars {
    sender: Sender<Message>,
    shell: Rc<Shell>,
    application: gio::Application,
    settings: Option<KeptSettings>,
    interface: Option<KeptSettings>,
    notifications: Option<KeptSettings>,
    behaviour: Option<KeptSettings>,
    enabled: Option<Rc<Enabled>>,
    outputs: Vec<Output>,
    placed: HashMap<String, Vec<Placement>>,
    covered: HashSet<String>,
    shades: HashMap<String, crate::edge::Shade>,
    tints: HashMap<String, Color>,
    clocks: HashMap<String, Placed>,
    kept_on: Option<String>,
    now: Option<glib::DateTime>,
    tick: Option<Timer>,
    keyboard: (bool, bool),
    layouts: Layouts,
    recording: bool,
    recorded: Option<Timer>,
    privacy: Privacy,
    open: Option<Spot>,
    window_menu: Option<crate::wayland::Window>,
    left_out: HashMap<(String, Lane, usize), Vec<String>>,
    monitors: HashMap<String, system_monitor::Choice>,
    readings: Option<monitor::Following>,
    looks: HashMap<String, now_playing::Look>,
    playback: now_playing::Playback<Message>,
    programs: HashMap<String, program::Applet<Message>>,
    calendar: Calendar,
    tray: Tray,
    center: Center,
    switcher: switcher::Switcher,
}

impl Bars {
    fn new(sender: Sender<Message>, shell: &Rc<Shell>, application: &gio::Application) -> Self {
        sender.send(Message::Settings);
        sender.send(Message::Tick);
        let tray = Tray::new(&sender);
        let center = Center::new(&sender, &shell.display);
        let changed = sender.clone();
        shell
            .notifications
            .follow(move || changed.send(Message::Center(control_center::Event::Changed)));
        let changed = sender.clone();
        shell
            .streams
            .follow(move || changed.send(Message::Center(control_center::Event::Changed)));
        let playback =
            now_playing::Playback::new(&shell.media, &shell.display, &sender, Message::NowPlaying);
        let calendar = Calendar::default();
        let changed = sender.clone();
        calendar.follow_events(move || changed.send(Message::EventsChanged));
        Self {
            sender,
            shell: Rc::clone(shell),
            application: application.clone(),
            settings: motion::settings_if_installed(meridian_applets::PANEL_SCHEMA)
                .map(KeptSettings::new),
            interface: motion::settings_if_installed("org.gnome.desktop.interface")
                .map(KeptSettings::new),
            notifications: motion::settings_if_installed("org.gnome.desktop.notifications")
                .map(KeptSettings::new),
            behaviour: room::behaviour().map(KeptSettings::new),
            enabled: None,
            outputs: shell.display.outputs(),
            placed: HashMap::new(),
            covered: HashSet::new(),
            shades: HashMap::new(),
            tints: HashMap::new(),
            clocks: HashMap::new(),
            kept_on: None,
            now: None,
            tick: None,
            keyboard: (false, false),
            layouts: Layouts::default(),
            recording: shell.screenshots.recording(),
            recorded: None,
            privacy: Privacy::default(),
            open: None,
            window_menu: None,
            left_out: HashMap::new(),
            monitors: HashMap::new(),
            readings: None,
            looks: HashMap::new(),
            playback,
            programs: HashMap::new(),
            calendar,
            tray,
            center,
            switcher: switcher::Switcher::default(),
        }
    }

    fn string(&self, key: &str, fallback: &str) -> String {
        self.settings
            .as_ref()
            .filter(|settings| settings.has_key(key))
            .map_or_else(
                || fallback.to_owned(),
                |settings| settings.string(key).into(),
            )
    }

    fn flag(&self, key: &str, fallback: bool) -> bool {
        self.settings
            .as_ref()
            .filter(|settings| settings.has_key(key))
            .map_or(fallback, |settings| settings.boolean(key))
    }

    fn program(&self, kind: &str) -> Option<meridian_applets::program::Manifest> {
        self.enabled.as_ref()?.get(kind)
    }

    fn place(&mut self) {
        let mut placed_once: Vec<String> = Vec::new();
        let mut placed = HashMap::new();
        for output in &self.outputs {
            let layout = if self.mobile_bar(&output.name) {
                crate::mobile::bar_layout()
            } else {
                self.settings.as_ref().map_or_else(
                    || meridian_applets::default_layout(None),
                    |settings| meridian_applets::layout(settings, &output.name),
                )
            };
            let mut shown: Vec<Placement> = Vec::new();
            for placement in layout {
                let once = BuiltIn::find(placement.kind()).map(|built_in| built_in.once);
                let wanted = match once {
                    Some(once) => !once || !placed_once.iter().any(|kind| kind == placement.kind()),
                    None => self.program(placement.kind()).is_some(),
                };
                if !wanted
                    || shown
                        .iter()
                        .any(|other| other.instance == placement.instance)
                {
                    continue;
                }
                if once == Some(true) {
                    placed_once.push(placement.kind().to_owned());
                }
                shown.push(placement);
            }
            placed.insert(output.name.clone(), shown);
        }
        self.placed = placed;
        #[expect(clippy::cast_possible_truncation, reason = "the height of a bar")]
        let bars = self
            .outputs
            .iter()
            .map(|output| {
                let height = self.height(&output.name);
                let thickness = look::thickness(self.look_on(&output.name), height);
                (output.name.clone(), thickness as i32)
            })
            .collect();
        self.shell.screenshots.bars_show(bars);
        let instances: Vec<String> = self
            .placed
            .values()
            .flatten()
            .map(|placement| placement.instance.clone())
            .collect();
        self.follow_built_ins(&instances);
        self.follow_programs(&instances);
        self.tell_visible();
        if self.open.as_ref().is_some_and(|open| !self.places(open)) {
            self.menu_closed();
        }
    }

    fn tell_visible(&self) {
        for (instance, applet) in &self.programs {
            let visible = self.placed.iter().any(|(output, placements)| {
                !self.covered.contains(output)
                    && placements
                        .iter()
                        .any(|placement| placement.instance == *instance)
            });
            applet.program().set_visible(visible);
        }
    }

    fn places(&self, spot: &Spot) -> bool {
        self.placed.get(&spot.output).is_some_and(|placed| {
            placed.iter().any(|placement| {
                placement.instance == spot.instance
                    || Spot::more(&spot.output, placement.lane) == *spot
            })
        })
    }

    fn left_out(&mut self, output: &str, lane: Lane, run: usize, left: Vec<String>) {
        if left.is_empty() {
            self.left_out.remove(&(output.to_owned(), lane, run));
        } else {
            self.left_out.insert((output.to_owned(), lane, run), left);
        }
        let none_left = !self
            .left_out
            .keys()
            .any(|(of, of_lane, _)| of == output && *of_lane == lane);
        if none_left && self.open.as_ref() == Some(&Spot::more(output, lane)) {
            self.menu_closed();
        }
    }

    fn more(&mut self, output: &str, lane: Lane) {
        let spot = Spot::more(output, lane);
        if self.open.as_ref() == Some(&spot) {
            self.menu_closed();
        } else {
            self.open(spot);
        }
    }

    fn follow_built_ins(&mut self, placed: &[String]) {
        let of = |kind: &'static str| {
            placed
                .iter()
                .filter(move |instance| meridian_applets::kind(instance) == kind)
        };
        let settings = self.settings.as_deref();
        self.monitors = of("system-monitor")
            .map(|instance| {
                (
                    instance.clone(),
                    system_monitor::Choice::for_instance(settings, instance),
                )
            })
            .collect();
        self.looks = of("now-playing")
            .map(|instance| {
                (
                    instance.clone(),
                    now_playing::Look::for_instance(settings, instance),
                )
            })
            .collect();
        if self.monitors.is_empty() {
            self.readings = None;
        } else if self.readings.is_none() {
            let sender = self.sender.clone();
            self.readings = Some(
                self.shell
                    .monitor
                    .follow(move || sender.send(Message::Readings)),
            );
        }
        self.playback
            .set_tinted(self.looks.values().any(|look| look.cover_color));
    }

    fn follow_programs(&mut self, placed: &[String]) {
        let mut running = std::mem::take(&mut self.programs);
        for instance in placed {
            let kind = meridian_applets::kind(instance);
            if BuiltIn::find(kind).is_some() {
                continue;
            }
            let Some(manifest) = self.program(kind) else {
                continue;
            };
            // One approved at another commit, or whose manifest was edited,
            // is started again.
            if let Some(applet) = running
                .remove(instance)
                .filter(|applet| *applet.program().manifest() == manifest)
            {
                self.programs.insert(instance.clone(), applet);
                continue;
            }
            let settings = self.settings.as_ref().map_or_else(
                || serde_json::json!({}),
                |panel| {
                    meridian_applets::settings::json(&meridian_applets::settings::values(
                        panel,
                        instance,
                        &manifest.settings,
                    ))
                },
            );
            let program = program::Program::start(manifest, instance, "panel", settings);
            let told = instance.clone();
            let applet =
                program::Applet::new(program, &self.shell.display, &self.sender, move |event| {
                    Message::Program(told.clone(), event)
                });
            self.programs.insert(instance.clone(), applet);
        }
    }

    fn tick(&mut self) {
        let Ok(now) = glib::DateTime::now_local() else {
            return;
        };
        let into_second = u64::try_from(now.microsecond() / 1000).unwrap_or(0);
        let left = if self.clock_flag("clock-show-seconds", false) {
            1000 - into_second
        } else {
            u64::try_from(60 - now.second()).unwrap_or(0) * 1000 - into_second
        };
        // A little past the turn, so that it has turned when the time is
        // read.
        self.tick = Some(
            self.sender
                .after(std::time::Duration::from_millis(left + 10), Message::Tick),
        );
        if self.calendar.past(&now) {
            self.day_turned();
        }
        self.now = Some(now);
    }

    fn clock_flag(&self, key: &str, fallback: bool) -> bool {
        self.interface
            .as_ref()
            .filter(|interface| interface.has_key(key))
            .and_then(|interface| meridian_device::value(interface, key).get::<bool>())
            .unwrap_or(fallback)
    }

    fn quiet(&self) -> Option<bool> {
        self.notifications
            .as_ref()
            .map(|settings| !settings.boolean("show-banners"))
    }

    fn set_quiet(&self, quiet: bool) {
        if let Some(settings) = &self.notifications {
            let _ = settings.set_boolean("show-banners", !quiet);
        }
    }

    fn recording(&mut self, recording: bool) {
        self.recording = recording;
        self.recorded = recording.then(|| {
            self.sender
                .every(std::time::Duration::from_secs(1), Message::Recorded)
        });
    }

    fn made(&mut self, output: String, surface: &WlSurface) {
        if self
            .kept_on
            .as_ref()
            .is_none_or(|kept| !self.outputs.iter().any(|shown| shown.name == *kept))
            || self.kept_on.as_ref() == Some(&output)
        {
            self.shell.wayland.always_shows(Some(surface.clone()));
            self.kept_on = Some(output);
        }
    }

    fn outputs(&mut self, outputs: Vec<Output>) {
        self.outputs = outputs;
        if self
            .kept_on
            .as_ref()
            .is_some_and(|kept| !self.outputs.iter().any(|shown| shown.name == *kept))
        {
            self.kept_on = None;
            self.shell.wayland.always_shows(None);
        }
        self.place();
    }

    fn menu_closed(&mut self) {
        if !self.slides_center_out() {
            self.menu_gone();
        }
    }

    fn menu_gone(&mut self) {
        self.window_menu = None;
        let Some(open) = self.open.take() else {
            return;
        };
        self.tray.closed();
        self.center_closed();
        if self.looks.contains_key(&open.instance) {
            self.playback.closed();
        }
        if let Some(applet) = self.programs.get_mut(&open.instance) {
            applet.closed();
        }
    }

    fn open(&mut self, spot: Spot) {
        self.menu_gone();
        if self.looks.contains_key(&spot.instance) {
            self.playback.opened();
        }
        if meridian_applets::kind(&spot.instance) == "window" {
            self.window_menu = self.focused();
        }
        self.open = Some(spot);
        if self.center_open() {
            self.check_made();
            self.refresh_torch();
            // Out of the card's way while it is open.
            self.shell.notifications.hide_banners(true);
        }
    }

    fn now_playing(&mut self, event: now_playing::Event) {
        if let Some(song) = self.playback.update(event) {
            self.song_went_on(song);
        }
        if self
            .open
            .as_ref()
            .is_some_and(|open| self.looks.contains_key(&open.instance) && !self.shows_playing())
        {
            self.menu_closed();
        }
    }

    fn shows_playing(&self) -> bool {
        self.looks.values().any(|look| self.playback.shows(*look))
    }

    fn program_heard(&mut self, instance: &str, event: program::Event) {
        if matches!(event, program::Event::Show) {
            if let Some(spot) = self.program_spot(instance) {
                self.press_program(spot, 1);
            }
            return;
        }
        let Some(applet) = self.programs.get_mut(instance) else {
            return;
        };
        if !applet.update(event)
            && self
                .open
                .as_ref()
                .is_some_and(|open| open.instance == instance)
        {
            self.menu_closed();
        }
    }

    /// Restart, Shut Down and Log Out close every window, so they ask
    /// first, then run again confirmed.
    fn run_action(&mut self, name: &str, confirmed: bool) {
        match (name, confirmed) {
            ("control-center", _) => self.open_center(None, false),
            ("new-window", _) => {
                if let Some(window) = self.focused() {
                    self.new_window(&window);
                }
            }
            ("quit-app", _) => {
                if let Some(window) = self.focused() {
                    self.quit_app(&window);
                }
            }
            ("settings", _) => apps::open_settings(),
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
            (key, _) => self.run_key(key),
        }
    }

    fn confirm(&self, action: &str, heading: &str, confirm_label: &str) {
        let question = Question {
            heading: heading.to_owned(),
            body: gettext("Open windows close, and whatever is unsaved in them is lost."),
            answer: confirm_label.to_owned(),
            kind: Answer::Destructive,
            answer_by_default: true,
            typed: Typed::Nothing,
        };
        let (sender, action) = (self.sender.clone(), action.to_owned());
        question.ask(&self.shell.questions, move |_| {
            sender.send(Message::Action(action, true));
        });
    }

    fn focused(&self) -> Option<crate::wayland::Window> {
        self.shell
            .wayland
            .windows()
            .into_iter()
            .find(|window| window.activated)
    }

    fn new_window(&self, window: &crate::wayland::Window) {
        if let Some(app) = self.shell.apps.for_app_id(&window.app_id) {
            apps::launch(&app, true);
        }
    }

    fn quit_app(&self, quit: &crate::wayland::Window) {
        for window in self.shell.wayland.windows() {
            // A window without an app id stands for itself alone.
            let of_app = if quit.app_id.is_empty() {
                window.id == quit.id
            } else {
                window.app_id == quit.app_id
            };
            if of_app {
                self.shell.wayland.close(window.id);
            }
        }
    }
}

impl Component for Bars {
    type Message = Message;

    fn choices(&self, session: Choices) -> Choices {
        session.for_shell()
    }

    fn update(&mut self, message: Message) {
        match message {
            Message::Windows
            | Message::Workspaces
            | Message::Room
            | Message::Quiet
            | Message::Weeks
            | Message::Recorded
            | Message::Readings => {}
            Message::Settings => {
                if let Some(settings) = &self.settings {
                    for applet in self.programs.values() {
                        applet.program().take_settings(settings);
                    }
                }
                self.place();
            }
            Message::Clock | Message::Tick => self.tick(),
            Message::Enabled(enabled) => {
                self.enabled = Some(enabled);
                self.place();
            }
            Message::Outputs(outputs) => self.outputs(outputs),
            Message::Made(output, surface) => self.made(output, &surface),
            Message::Shown => program::shell_shown(),
            Message::Behind(output, light) => {
                let shade = self.shades.entry(output).or_default();
                *shade = shade.after(light);
            }
            Message::Tint(output, Some(color)) => {
                self.tints.insert(output, color);
            }
            Message::Tint(output, None) => {
                self.tints.remove(&output);
            }
            Message::ClockPlaced(output, placed) => {
                self.clocks.insert(output, placed);
            }
            Message::Covered(output, covered) => {
                if covered {
                    self.covered.insert(output);
                } else {
                    self.covered.remove(&output);
                }
                self.tell_visible();
            }
            Message::Keyboard(available, shown) => self.keyboard = (available, shown),
            Message::Layouts(layouts) => self.layouts = layouts,
            Message::Recording(recording) => self.recording(recording),
            Message::Privacy(privacy) => {
                self.privacy = privacy;
                if !self.privacy.stoppable()
                    && self
                        .open
                        .as_ref()
                        .is_some_and(|open| meridian_applets::kind(&open.instance) == "privacy")
                {
                    self.menu_closed();
                }
            }
            Message::NowPlaying(event) => self.now_playing(event),
            Message::Program(instance, event) => self.program_heard(&instance, event),
            Message::Pressed(output, instance) => self.pressed(Spot { output, instance }),
            Message::Middle(output, instance) => self.middle(Spot { output, instance }),
            Message::Secondary(output, instance) => {
                self.press_program(Spot { output, instance }, 3);
            }
            Message::Wheel(output, by) => {
                dots::step_on(&self.shell.wayland, Some(&output), by);
            }
            Message::Rested(output, name) => dots::go_to(&self.shell.wayland, &output, &name),
            Message::Beside(output) => self.open_center(Some(&output), false),
            Message::LeftOut(output, lane, run, left) => self.left_out(&output, lane, run, left),
            Message::More(output, lane) => self.more(&output, lane),
            Message::Switcher(event) => self.switcher_heard(event),
            Message::MenuClosed => self.menu_closed(),
            Message::Chose(choice) => self.chose(choice),
            Message::Turn(months) => self.turn(months),
            Message::Today => self.show_today(),
            Message::Choose(index) => self.choose(index),
            Message::EventsRead(events) => self.events_read(events),
            Message::EventsChanged => self.show_month(),
            Message::Tray(event) => self.tray_heard(event),
            Message::Center(event) => self.center_heard(event),
            Message::Action(name, confirmed) => self.run_action(&name, confirmed),
            Message::BrightnessShown(level) => {
                self.show_level("display-brightness-symbolic", level, 1.0);
            }
            Message::PullCenter(pull) => self.center_pulled(pull),
        }
    }

    fn view(&self, cx: &Context) -> Vec<Surface<Message>> {
        let style = cx.style();
        let chips = self
            .outputs
            .iter()
            .filter(|output| self.covered.contains(&output.name))
            .filter_map(|output| self.privacy_chip(output));
        self.outputs
            .iter()
            .map(|output| self.strip(style, output))
            .chain(chips)
            .chain(self.whole_center(style))
            .chain(self.edge_volume())
            .chain(self.sound_card(style))
            .collect()
    }
}

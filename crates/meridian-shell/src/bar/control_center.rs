//! The Control Center: the status icons at the end of the bar and the card
//! they open, of the battery, a screenshot, Settings, locking and the power
//! menu over the controls. The volume comes from meridian-daemon, the power
//! mode from power-profiles-daemon and the battery from `UPower`, all over
//! D-Bus; each part is left out while its service is missing. A button can
//! open a page of its own in place of the card: what is shown fades out,
//! the card takes the page's height, and the page grows out of what opened
//! it as it fades in; going back, it shrinks into it as it fades out.

mod bluetooth;
mod controls;
mod custom;
mod editing;
mod hdr;
mod media;
mod network;
mod notices;
mod parts;
mod shelf;
mod sound;

use std::{collections::HashMap, rc::Rc};

use gio::prelude::*;

use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Charge, Drag, Keysym, Placed, Sender, Side, Sides, Spring, Timer, Tint, View, battery,
    column, empty, icon, label, overlay, row,
    style::{Style, Tier},
    symbol,
};

use self::{
    controls::{AUTO_BRIGHTNESS, AUTO_BRIGHTNESS_PLACED},
    parts::{choice, circle, page, pill},
    sound::{KeyStep, Slider, volume_icon},
};
use super::{
    Bars, Message, Spot,
    applets::{FONT, ICON, MENU_GAP},
};
use crate::{
    apps,
    control_center::{bus, layout::Size, osd::Osd},
    kept_settings::KeptSettings,
    motion,
};

/// The card: how far it keeps from the bar and the display's sides and
/// bottom, which leaves its shadow room, how far in its content is, how
/// wide that is, and how round it is.
const CARD_MARGIN: Sides = Sides {
    top: 8.0,
    right: 12.0,
    bottom: 16.0,
    left: 12.0,
};
const CARD_PADDING: f32 = 16.0;
const CARD_WIDTH: f32 = 368.0;
const CARD_RADIUS: f32 = 36.0;
const SPACING: f32 = 12.0;
const TOP_SPACING: f32 = 8.0;
const BATTERY_PADDING: Sides = Sides {
    top: 4.0,
    right: 12.0,
    bottom: 4.0,
    left: 12.0,
};
const BATTERY_FONT: &str = "Adwaita Sans Bold 11";
/// The day at the start of the shelf's top.
const DAY_FONT: &str = "Adwaita Sans Bold 11.5";
const INDICATOR_SPACING: f32 = 8.0;
const BATTERY_SPACING: f32 = 4.0;
const SIDES: f32 = 12.0;
const TURN: Spring = Spring::QUICK;
const GLIDE: Spring = Spring::SWIFT;
const CARD_FADE: Spring = Spring::SWIFT;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Page {
    Card,
    Power,
    Outputs,
    Inputs,
    Gallery,
    Network,
    Bluetooth,
    Hdr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Service {
    Audio,
    Privacy,
    Backlight,
    Power,
    Profiles,
    Sensors,
}

#[derive(Clone)]
pub(super) enum Event {
    Connected(Service, gio::DBusProxy),
    Changed,
    ButtonPlaced(String, Placed),
    Open(Page),
    Back,
    Faded,
    Screenshot,
    Shoot(String),
    Run(&'static str),
    Close,
    Raise,
    Pressed(String),
    Held(&'static str),
    Slide(Slider, f64, bool),
    Wheel(Slider, f32),
    Mute,
    InputMute,
    Output(String),
    Input(String),
    Edit,
    Step(String),
    Dragged(String, Drag),
    TakeOff(String),
    ControlPlaced(String, Placed),
    GridPlaced(Placed),
    AddPlaced(Placed),
    ResetPlaced(Placed),
    Reset,
    Disarm,
    PressedAt(f32, f32),
    PutBack(String),
    Network(network::Heard),
    Bluetooth(bluetooth::Heard),
    HdrSwitch(String),
    HdrLost,
    Custom(custom::Heard),
    Notices(notices::Heard),
    Chassis(String),
    ShelfTurned(usize),
}

struct Settings {
    sound: Option<KeptSettings>,
    displays: Option<KeptSettings>,
    layout: Option<KeptSettings>,
    behaviour: Option<KeptSettings>,
    appearance: Option<KeptSettings>,
}

#[derive(Default)]
struct Services {
    audio: Option<gio::DBusProxy>,
    privacy: Option<gio::DBusProxy>,
    backlight: Option<gio::DBusProxy>,
    power: Option<gio::DBusProxy>,
    profiles: Option<gio::DBusProxy>,
    sensors: Option<gio::DBusProxy>,
}

impl Services {
    fn of(&mut self, service: Service) -> &mut Option<gio::DBusProxy> {
        match service {
            Service::Audio => &mut self.audio,
            Service::Privacy => &mut self.privacy,
            Service::Backlight => &mut self.backlight,
            Service::Power => &mut self.power,
            Service::Profiles => &mut self.profiles,
            Service::Sensors => &mut self.sensors,
        }
    }
}

pub(super) struct Center {
    services: Services,
    page: Page,
    leaving: Option<Page>,
    faded: Option<Timer>,
    buttons: HashMap<String, Placed>,
    shooting: Option<Timer>,
    connecting: Vec<glib::JoinHandle<()>>,
    settings: Settings,
    followed: Vec<(gio::Settings, glib::SignalHandlerId)>,
    held: Option<(Slider, f64)>,
    asking_for_light: bool,
    key_volume: KeyStep,
    key_brightness: KeyStep,
    osd: Rc<Osd>,
    editing: editing::Editing,
    network: network::Network,
    bluetooth: bluetooth::Bluetooth,
    hdr: Option<hdr::Hdr>,
    custom: custom::Custom,
    notices: notices::Notices,
    chassis: Option<String>,
    shelf_page: usize,
}

impl Center {
    pub(super) fn new(sender: &Sender<Message>, display: &meridian_toolkit::Display) -> Self {
        let connecting = connect(sender);
        let settings = Settings {
            sound: motion::settings_if_installed("org.meridian.sound").map(KeptSettings::new),
            displays: motion::settings_if_installed("org.meridian.displays").map(KeptSettings::new),
            layout: motion::settings_if_installed("org.meridian.control-center")
                .map(KeptSettings::new),
            behaviour: motion::settings_if_installed("org.meridian.behaviour")
                .map(KeptSettings::new),
            appearance: motion::appearance().map(KeptSettings::new),
        };
        let followed = [
            &settings.sound,
            &settings.displays,
            &settings.layout,
            &settings.behaviour,
            &settings.appearance,
        ]
        .into_iter()
        .flatten()
        .map(|followed| {
            let sender = sender.clone();
            let handler = followed.connect_changed(None, move |_, _| {
                sender.send(Message::Center(Event::Changed));
            });
            (gio::Settings::clone(followed), handler)
        })
        .collect();
        Self {
            services: Services::default(),
            page: Page::Card,
            leaving: None,
            faded: None,
            buttons: HashMap::new(),
            shooting: None,
            connecting,
            settings,
            followed,
            held: None,
            asking_for_light: false,
            key_volume: KeyStep::default(),
            key_brightness: KeyStep::default(),
            osd: Osd::new(display),
            editing: editing::Editing::default(),
            network: network::Network::new(sender),
            bluetooth: bluetooth::Bluetooth::new(sender),
            hdr: hdr::Hdr::new(sender),
            custom: custom::Custom::new(sender),
            notices: notices::Notices::default(),
            chassis: None,
            shelf_page: 0,
        }
    }

    fn reset(&mut self) {
        self.page = Page::Card;
        self.leaving = None;
        self.faded = None;
        self.held = None;
        self.shelf_page = 0;
        self.notices.fold();
        self.editing.end();
    }

    fn shelf(&self) -> bool {
        let style = self
            .settings
            .layout
            .as_ref()
            .filter(|layout| layout.has_key("style"))
            .map(|layout| layout.string("style"));
        match style.as_deref() {
            Some("shelf") => true,
            Some("card") => false,
            _ => matches!(self.chassis.as_deref(), Some("tablet" | "convertible")),
        }
    }

    fn light_sensor(&self) -> bool {
        let sensors = self.services.sensors.as_ref();
        bus::owned(sensors) && bus::flag(sensors, "HasAmbientLight")
    }

    fn place_auto_brightness(&self) {
        let Some(settings) = self
            .settings
            .layout
            .as_ref()
            .filter(|settings| settings.has_key(AUTO_BRIGHTNESS_PLACED))
        else {
            return;
        };
        if settings.boolean(AUTO_BRIGHTNESS_PLACED) || !self.light_sensor() {
            return;
        }
        let mut layout = self.layout();
        if settings.user_value("layout").is_some()
            && !layout.iter().any(|(id, _)| id == AUTO_BRIGHTNESS)
        {
            let at = layout
                .iter()
                .position(|(id, _)| id == "display" || id == "sound")
                .unwrap_or(layout.len());
            layout.insert(at, (AUTO_BRIGHTNESS.to_owned(), Size::Medium));
            self.keep(&layout);
        }
        if let Err(error) = settings.set_boolean(AUTO_BRIGHTNESS_PLACED, true) {
            tracing::warn!("cannot keep that Automatic Brightness was placed: {error}");
        }
    }

    fn battery(&self) -> Option<(f64, u32)> {
        let power = self.services.power.as_ref();
        let percentage: f64 = bus::cached(power, "Percentage")?;
        bus::flag(power, "IsPresent")
            .then(|| (percentage, bus::cached(power, "State").unwrap_or_default()))
    }

    fn time_left(&self) -> Option<String> {
        let power = self.services.power.as_ref();
        let (_, state) = self.battery()?;
        let seconds: i64 = match state {
            CHARGING => bus::cached(power, "TimeToFull"),
            DISCHARGING | PENDING_DISCHARGE => bus::cached(power, "TimeToEmpty"),
            _ => None,
        }
        .filter(|&seconds| seconds > 0)?;
        let minutes = (seconds + 30) / 60;
        Some(format!("{}:{:02}", minutes / 60, minutes % 60))
    }

    fn saving(&self) -> bool {
        bus::cached::<String>(self.services.profiles.as_ref(), "ActiveProfile").as_deref()
            == Some("power-saver")
    }

    fn volume(&self) -> Option<(f64, bool)> {
        let audio = self.services.audio.as_ref();
        if !(bus::owned(audio) && bus::flag(audio, "Available")) {
            return None;
        }
        let volume: f64 = bus::cached(audio, "Volume")?;
        let muted: bool = bus::cached(audio, "Muted")?;
        Some((volume, muted || volume <= 0.0))
    }
}

impl Drop for Center {
    fn drop(&mut self) {
        for connecting in self.connecting.drain(..) {
            connecting.abort();
        }
        for (followed, handler) in self.followed.drain(..) {
            followed.disconnect(handler);
        }
    }
}

fn connect(sender: &Sender<Message>) -> Vec<glib::JoinHandle<()>> {
    let wanted = [
        (
            Service::Audio,
            gio::BusType::Session,
            "org.meridian.Daemon",
            "/org/meridian/Audio",
            "org.meridian.Audio",
            true,
        ),
        (
            Service::Privacy,
            gio::BusType::Session,
            "org.meridian.Daemon",
            "/org/meridian/Privacy",
            "org.meridian.Privacy",
            true,
        ),
        (
            Service::Backlight,
            gio::BusType::Session,
            "org.meridian.Daemon",
            "/org/meridian/Brightness",
            "org.meridian.Brightness",
            true,
        ),
        (
            Service::Power,
            gio::BusType::System,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower/devices/DisplayDevice",
            "org.freedesktop.UPower.Device",
            false,
        ),
        (
            Service::Profiles,
            gio::BusType::System,
            "org.freedesktop.UPower.PowerProfiles",
            "/org/freedesktop/UPower/PowerProfiles",
            "org.freedesktop.UPower.PowerProfiles",
            true,
        ),
        (
            Service::Sensors,
            gio::BusType::System,
            "net.hadess.SensorProxy",
            "/net/hadess/SensorProxy",
            "net.hadess.SensorProxy",
            false,
        ),
    ];
    wanted
        .into_iter()
        .map(|(service, bus_type, name, path, interface, start)| {
            let sender = sender.clone();
            glib::spawn_future_local(async move {
                if let Some(proxy) = bus::proxy(bus_type, name, path, interface, start).await {
                    sender.send(Message::Center(Event::Connected(service, proxy)));
                }
            })
        })
        .chain([ask_chassis(sender)])
        .collect()
}

fn ask_chassis(sender: &Sender<Message>) -> glib::JoinHandle<()> {
    let sender = sender.clone();
    glib::spawn_future_local(async move {
        let Ok(bus) = gio::bus_get_future(gio::BusType::System).await else {
            return;
        };
        let asked = bus
            .call_future(
                Some("org.freedesktop.hostname1"),
                "/org/freedesktop/hostname1",
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(&("org.freedesktop.hostname1", "Chassis").to_variant()),
                Some(glib::VariantTy::new("(v)").expect("a reply's type")),
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await;
        if let Some(chassis) = asked
            .ok()
            .and_then(|reply| reply.get::<(glib::Variant,)>())
            .and_then(|(chassis,)| chassis.get::<String>())
        {
            sender.send(Message::Center(Event::Chassis(chassis)));
        }
    })
}

fn percent(level: f64) -> String {
    format!("{} %", level.round())
}

const PERCENTAGE_PLACE: &str = "battery-percentage-place";
/// `UPower`'s states of a battery: charging, running the computer, full,
/// kept from charging while plugged in, as by a limit to its charge, and
/// about to run the computer.
const CHARGING: u32 = 1;
const DISCHARGING: u32 = 2;
const FULLY_CHARGED: u32 = 4;
const PENDING_CHARGE: u32 = 5;
const PENDING_DISCHARGE: u32 = 6;

impl Bars {
    fn ask_for_light_sensor(&mut self) {
        let Some(sensors) = self.center.services.sensors.clone() else {
            return;
        };
        if !bus::owned(Some(&sensors)) {
            self.center.asking_for_light = false;
            return;
        }
        let found = bus::flag(Some(&sensors), "HasAmbientLight");
        if found != self.center.asking_for_light {
            return;
        }
        self.center.asking_for_light = !found;
        if found {
            bus::call(&sensors, "ReleaseLight", None);
            return;
        }
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            if let Err(error) = sensors
                .call_future("ClaimLight", None, gio::DBusCallFlags::NONE, -1)
                .await
            {
                tracing::debug!("the light sensor was not claimed: {error}");
                return;
            }
            let read = sensors
                .connection()
                .call_future(
                    sensors.name().as_deref(),
                    &sensors.object_path(),
                    "org.freedesktop.DBus.Properties",
                    "Get",
                    Some(&(sensors.interface_name().as_str(), "HasAmbientLight").to_variant()),
                    Some(glib::VariantTy::new("(v)").expect("the reply's type")),
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await;
            if let Some(has) = read.ok().and_then(|read| read.child_value(0).as_variant()) {
                sensors.set_cached_property("HasAmbientLight", Some(&has));
                sender.send(Message::Center(Event::Changed));
            }
        });
    }

    fn charge(&self, written: bool) -> Option<(f64, Charge)> {
        let (percentage, state) = self.center.battery()?;
        let level = |key: &str, fallback: u32| {
            self.behaviour
                .as_ref()
                .filter(|behaviour| behaviour.has_key(key))
                .map_or(fallback, |behaviour| behaviour.uint(key))
        };
        let tint = Tint::of(
            percentage,
            matches!(state, CHARGING | FULLY_CHARGED | PENDING_CHARGE),
            self.center.saving(),
            f64::from(level("low-battery-level", 20)),
            f64::from(level("critical-battery-level", 5)),
        );
        let charge = Charge {
            level: (percentage / 100.0) as f32,
            charging: state == CHARGING,
            tint,
            written,
        };
        Some((percentage, charge))
    }

    pub(super) fn center_heard(&mut self, event: Event) {
        match event {
            Event::Connected(service, proxy) => {
                let sender = self.sender.clone();
                bus::follow(&proxy, move || {
                    sender.send(Message::Center(Event::Changed));
                });
                *self.center.services.of(service) = Some(proxy);
                self.ask_for_light_sensor();
                self.center.place_auto_brightness();
            }
            Event::Changed => {
                self.ask_for_light_sensor();
                self.center.place_auto_brightness();
            }
            Event::ButtonPlaced(output, placed) => {
                self.center.buttons.insert(output, placed);
            }
            Event::Open(page) => self.turn_to(page),
            Event::Back => self.turn_to(Page::Card),
            Event::Faded => self.page_faded(),
            Event::Screenshot => {
                let Some(open) = self.open.clone() else {
                    return;
                };
                self.menu_closed();
                // Of the display the bar is on once the card is gone, and
                // the picture of it the compositor fades out after it too.
                self.center.shooting = Some(self.sender.after(
                    motion::lingers(CARD_FADE),
                    Message::Center(Event::Shoot(open.output)),
                ));
            }
            Event::Shoot(output) => {
                self.center.shooting = None;
                self.shell.screenshots.open(Some(output));
            }
            Event::Run(action) => {
                self.menu_closed();
                self.run_action(action, false);
            }
            Event::Close => self.menu_closed(),
            Event::Raise => self.media_raised(),
            Event::Pressed(id) => self.control_pressed(&id),
            Event::Held(page) => {
                self.menu_closed();
                apps::open_settings_page(page);
            }
            Event::Slide(slider, value, held) => self.slide(slider, value, held),
            Event::Wheel(slider, notches) => self.wheel(&slider, notches),
            Event::Mute => self.toggle_mute(false),
            Event::InputMute => self.toggle_mute(true),
            Event::Output(name) => self.choose_device(&name, false),
            Event::Input(name) => self.choose_device(&name, true),
            Event::Edit => self.edit(),
            Event::Step(id) => self.step(&id),
            Event::Dragged(id, drag) => self.dragged(&id, drag),
            Event::TakeOff(id) => self.take_off(&id),
            Event::ControlPlaced(id, placed) => self.center.editing.placed(id, placed),
            Event::GridPlaced(placed) => self.center.editing.grid = Some(placed),
            Event::AddPlaced(placed) => self.center.editing.add = Some(placed),
            Event::ResetPlaced(placed) => self.center.editing.reset = Some(placed),
            Event::Reset => self.reset_pressed(),
            Event::Disarm => self.center.editing.armed = None,
            Event::PressedAt(x, y) => self.pressed_at(x, y),
            Event::PutBack(id) => self.put_back(&id),
            Event::Network(heard) => self.network_heard(heard),
            Event::Bluetooth(heard) => self.bluetooth_heard(heard),
            Event::HdrSwitch(name) => {
                if let Some(hdr) = &self.center.hdr {
                    hdr.switch(&name);
                }
            }
            Event::HdrLost => self.center.hdr = None,
            Event::Custom(heard) => self.custom_heard(heard),
            Event::Notices(heard) => self.notices_heard(heard),
            Event::Chassis(chassis) => self.center.chassis = Some(chassis),
            Event::ShelfTurned(page) => self.center.shelf_page = page,
        }
    }

    fn turn_to(&mut self, page: Page) {
        let center = &mut self.center;
        if page == center.page && center.leaving.is_none() {
            return;
        }
        center.leaving = Some(center.leaving.unwrap_or(center.page));
        center.page = page;
        center.faded = Some(
            self.sender
                .after(motion::lingers(TURN), Message::Center(Event::Faded)),
        );
    }

    fn page_faded(&mut self) {
        if self.center.leaving.take().is_some() {
            self.center.faded = None;
        }
    }

    pub(super) fn open_center(&mut self, output: Option<&str>) {
        let on = |name: &str| output.is_none_or(|output| output == name);
        let placed = self
            .outputs
            .iter()
            .filter(|shown| on(&shown.name))
            .find_map(|output| {
                self.placed.get(&output.name)?.iter().find_map(|placement| {
                    (placement.kind() == "control-center").then(|| Spot {
                        output: output.name.clone(),
                        instance: placement.instance.clone(),
                    })
                })
            });
        if let Some(spot) = placed
            && self.open.as_ref() != Some(&spot)
        {
            self.open(spot);
        }
    }

    pub(super) fn center_closed(&mut self) {
        self.center.reset();
        self.shell.notifications.hide_banners(false);
    }

    pub(super) fn center_view(&self, style: &Style, on_glass: bool, spot: &Spot) -> View<Message> {
        let center = &self.center;
        let mut indicators = self.network_indicators();
        indicators.extend(self.bluetooth_indicator());
        if let Some((level, silent)) = center.volume() {
            indicators
                .push(symbol(volume_icon(level, silent), ICON).align(Align::Center, Align::Center));
        }
        let written = self.clock_flag("show-battery-percentage", false);
        let inside = written
            && self.settings.as_ref().is_some_and(|panel| {
                panel.has_key(PERCENTAGE_PLACE) && panel.string(PERCENTAGE_PLACE) == "inside"
            });
        if let Some((level, charge)) = self.charge(inside) {
            let mut shown = vec![battery(style, &charge, ICON).align(Align::Center, Align::Center)];
            if written && !inside {
                shown.push(
                    label(percent(level))
                        .font(FONT)
                        .align(Align::Start, Align::Center),
                );
            }
            indicators.push(row(shown).spacing(BATTERY_SPACING));
        }
        indicators.push(icon("system-shutdown-symbolic", ICON).align(Align::Center, Align::Center));
        let output = spot.output.clone();
        let button = self
            .button(
                style,
                on_glass,
                spot,
                row(indicators).spacing(INDICATOR_SPACING),
                SIDES,
            )
            .opens_menu()
            .tooltip(gettext("Control Center"))
            .on_placed(move |placed| Message::Center(Event::ButtonPlaced(output.clone(), placed)));
        if self.open.as_ref() != Some(spot) {
            return button;
        }
        let frame = if self.center.shelf() {
            self.shelf_frame(style, &spot.output)
        } else {
            self.center_frame(style, &spot.output)
        };
        button
            .popover(Side::Bottom, frame)
            .popover_offset(0.0, MENU_GAP - CARD_MARGIN.top)
            .on_popover_dismissed(Message::MenuClosed)
    }

    /// The card, over the room under it down to the bottom of the display
    /// of `output`, keeping the layer surface fixed height across pages;
    /// clicking outside the card closes it.
    fn center_frame(&self, style: &Style, output: &str) -> View<Message> {
        let center = &self.center;
        let bottom = self
            .outputs
            .iter()
            .find(|shown| shown.name == output)
            .map_or(0.0, |shown| {
                #[expect(clippy::cast_precision_loss, reason = "heights of a display")]
                let height = shown.height as f32;
                height
            });
        let under = center
            .buttons
            .get(output)
            .map_or(0.0, |button| button.y + button.height)
            + MENU_GAP
            - CARD_MARGIN.top;
        let inside = overlay([self
            .pages_view(style, false)
            .margin(Sides::all(CARD_PADDING))])
        .radius(CARD_RADIUS)
        .clip()
        .animate(GLIDE);
        // As wide as it is whatever is on it, which is cut short.
        let width = CARD_WIDTH + 2.0 * CARD_PADDING;
        let card = overlay([inside])
            .least(width, 0.0)
            .most_across(width)
            .radius(CARD_RADIUS)
            .part(style, Tier::Card)
            .animate(GLIDE)
            .holds_presses()
            .on_press_within(|x, y| Message::Center(Event::PressedAt(x, y)))
            .margin(CARD_MARGIN)
            .align(Align::Fill, Align::Start);
        overlay([card])
            .least(0.0, (bottom - under).max(0.0))
            .focusable(false)
            .on_press(Message::Center(Event::Close))
            .on_key(|keystroke| {
                (keystroke.pressed && keystroke.keysym == Keysym::Escape)
                    .then_some(Message::Center(Event::Close))
            })
    }

    fn pages_view(&self, style: &Style, on_shelf: bool) -> View<Message> {
        let center = &self.center;
        let keyed = |page: Page| {
            self.page_view(style, page, on_shelf)
                .key(page)
                .animate(TURN)
        };
        let shown = match center.leaving {
            Some(leaving) => vec![
                keyed(center.page).opacity(0.0),
                keyed(leaving).cut_down(0.0).opacity(0.0),
            ],
            None => vec![keyed(center.page)],
        };
        overlay(shown)
    }

    fn page_view(&self, style: &Style, shown: Page, on_shelf: bool) -> View<Message> {
        match shown {
            Page::Card if on_shelf => self.shelf_switches(style),
            Page::Card => {
                let mut parts = vec![self.top_row(style, false)];
                parts.extend(self.controls_view(style));
                parts.extend(self.notices_view(style));
                column(parts).spacing(SPACING)
            }
            Page::Gallery => self.gallery_page(style),
            Page::Network => self.network_page(style),
            Page::Bluetooth => self.bluetooth_page(style),
            Page::Hdr => self.hdr_page(style),
            Page::Outputs => self.devices_page(style, false),
            Page::Inputs => self.devices_page(style, true),
            Page::Power => page(
                style,
                &gettext("Power"),
                None,
                Message::Center(Event::Back),
                [
                    (gettext("Suspend"), "suspend"),
                    (gettext("Restart…"), "restart"),
                    (gettext("Power Off…"), "power-off"),
                    (gettext("Log Out…"), "log-out"),
                ]
                .into_iter()
                .map(|(text, action)| {
                    choice(
                        style,
                        None,
                        &text,
                        false,
                        Message::Center(Event::Run(action)),
                    )
                })
                .collect(),
            ),
        }
    }

    fn top_row(&self, style: &Style, on_shelf: bool) -> View<Message> {
        let screenshot = || {
            circle(
                style,
                "camera-photo-symbolic",
                gettext("Take a Screenshot"),
                Message::Center(Event::Screenshot),
            )
        };
        let mut top = Vec::new();
        if on_shelf {
            let day = glib::DateTime::now_local()
                .and_then(|now| now.format(&gettext("%A %-d %B")))
                .map(String::from)
                .unwrap_or_default();
            top.push(
                label(day)
                    .font(DAY_FONT)
                    .ellipsize()
                    .align(Align::Start, Align::Center),
            );
        } else {
            top.push(screenshot());
        }
        if let Some((level, charge)) = self.charge(false) {
            top.push(
                pill(
                    style,
                    row([
                        battery(style, &charge, ICON).align(Align::Center, Align::Center),
                        label(
                            std::iter::once(percent(level))
                                .chain(self.center.time_left())
                                .collect::<Vec<_>>()
                                .join(" · "),
                        )
                        .font(BATTERY_FONT),
                    ])
                    .spacing(BATTERY_SPACING)
                    .margin(BATTERY_PADDING),
                )
                .align(Align::Start, Align::Center),
            );
        }
        top.push(empty().expand(true, false));
        if on_shelf {
            top.push(screenshot());
        } else {
            top.extend(self.edit_button(style));
        }
        top.push(circle(
            style,
            "emblem-system-symbolic",
            gettext("Settings"),
            Message::Center(Event::Run("settings")),
        ));
        top.push(circle(
            style,
            "system-lock-screen-symbolic",
            gettext("Lock Screen"),
            Message::Center(Event::Run("lock")),
        ));
        top.push(circle(
            style,
            "system-shutdown-symbolic",
            gettext("Power Off or Log Out"),
            Message::Center(Event::Open(Page::Power)),
        ));
        row(top).spacing(TOP_SPACING)
    }
}

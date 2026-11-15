//! The Control Center: the status icons at the end of the bar and the card
//! they open, of the battery, a screenshot, Settings, locking and the power
//! menu over the controls. The volume comes from meridian-daemon, the power
//! mode from power-profiles-daemon and the battery from `UPower`, all over
//! D-Bus; each part is left out while its service is missing. A button can
//! open a page of its own in place of the card: what is shown fades out,
//! the card takes the page's height, and the page grows out of what opened
//! it as it fades in; going back, it shrinks into it as it fades out. On a
//! Mobile display it is over the whole screen in place of a card.

mod airplane;
mod bluetooth;
pub(crate) mod controls;
mod custom;
mod edge_volume;
pub(crate) mod editing;
mod hdr;
mod media;
mod network;
mod notices;
mod parts;
mod sound;
mod sound_card;
mod stream;
mod torch;
mod whole;

use std::{collections::HashMap, rc::Rc};

use gio::prelude::*;

use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Charge, Drag, Font, Insets, Keysym, Placed, Sender, Side, Spring, Timer, Tint, View,
    Widget, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion,
    battery, column, empty, icon, label, overlay, paint, row,
    style::{Style, Tier},
    symbol,
};

use self::{
    airplane::{AIRPLANE_MODE, AIRPLANE_MODE_PLACED},
    controls::{AUTO_BRIGHTNESS, AUTO_BRIGHTNESS_PLACED, MOBILE_DATA, MOBILE_DATA_PLACED},
    parts::{TOP_BUTTON, TOP_SYMBOL, choice, page, top_button},
    sound::{KeyStep, Slider, volume_icon},
};
use meridian_applets::Placement;

use super::{
    Bars, Message, Spot,
    applets::{FONT, ICON, MENU_GAP},
    privacy::is_streamed,
};
use crate::{
    apps,
    control_center::{bus, layout::Size, osd::Osd},
    kept_settings::KeptSettings,
    motion,
    wayland::Rect,
};

/// The card: how far it keeps from the bar and the display's sides and
/// bottom, which leaves its shadow room, how far in its content is, how
/// wide it is, and how round.
const CARD_MARGIN: Insets = Insets {
    top: 8.0,
    right: 12.0,
    bottom: 16.0,
    left: 12.0,
};
const CARD_PADDING: Insets = Insets {
    top: 13.0,
    right: 16.0,
    bottom: 15.0,
    left: 16.0,
};
pub(crate) const CARD_ACROSS: f32 = 380.0;
pub(crate) const CARD_RADIUS: f32 = 32.0;
const SPACING: f32 = 10.0;
const TOP_SPACING: f32 = 7.0;
const BATTERY_FONT: Font = Font::BODY.size(11.25);
const BATTERY_OPACITY: f32 = 0.8;
const BATTERY_SIDES: f32 = 12.0;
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
    Mobile,
    Bluetooth,
    Stream,
    Hdr,
    Tray,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Service {
    Audio,
    Privacy,
    Backlight,
    Power,
    Supply,
    Profiles,
    Sensors,
}

#[derive(Clone)]
pub(super) enum Event {
    Connected(Service, gio::DBusProxy),
    Changed,
    ButtonPlaced(String, Placed),
    SurfacePlaced(Placed),
    CardPlaced(Placed),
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
    TilesRoom(f32),
    TilesEnd(f32),
    AddPlaced(Placed),
    ResetPlaced(Placed),
    Reset,
    Disarm,
    PressedAt(f32, f32),
    PutBack(String),
    TilesTurned(usize),
    EdgeTurn,
    Network(network::Heard),
    Bluetooth(bluetooth::Heard),
    Stream(stream::Heard),
    HdrSwitch(String),
    HdrLost,
    Custom(custom::Heard),
    Notices(notices::Heard),
    TorchSet,
    NotSlid(Option<String>),
    EdgeVolume(edge_volume::Asked),
    CloseSoundCard,
    Home,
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
    supply: Option<gio::DBusProxy>,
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
            Service::Supply => &mut self.supply,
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
    surface_placed: Option<Placed>,
    card_placed: Option<Placed>,
    shooting: Option<Timer>,
    connecting: Vec<glib::JoinHandle<()>>,
    settings: Settings,
    followed: Vec<(gio::Settings, glib::SignalHandlerId)>,
    held: Option<(Slider, f64)>,
    asking_for_light: bool,
    key_volume: KeyStep,
    osd: Rc<Osd>,
    edge: edge_volume::EdgeVolume,
    sound_card: sound_card::SoundCard,
    editing: editing::Editing,
    tile_page: usize,
    network: network::Network,
    bluetooth: bluetooth::Bluetooth,
    airplane: bool,
    hdr: Option<hdr::Hdr>,
    custom: custom::Custom,
    notices: notices::Notices,
    pulled: bool,
    tiles_room: Option<f32>,
    tiles_end: Option<f32>,
    torch: Option<torch::Torch>,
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
        let changed = sender.clone();
        display.on_touchscreen(move |_| changed.send(Message::Center(Event::Changed)));
        let airplane = (settings.behaviour.as_ref()).is_some_and(|behaviour| {
            behaviour.has_key(AIRPLANE_MODE) && behaviour.boolean(AIRPLANE_MODE)
        });
        Self {
            services: Services::default(),
            page: Page::Card,
            leaving: None,
            faded: None,
            buttons: HashMap::new(),
            surface_placed: None,
            card_placed: None,
            shooting: None,
            connecting,
            settings,
            followed,
            held: None,
            asking_for_light: false,
            key_volume: KeyStep::default(),
            osd: Osd::new(display),
            edge: edge_volume::EdgeVolume::default(),
            sound_card: sound_card::SoundCard::default(),
            editing: editing::Editing::default(),
            tile_page: 0,
            network: network::Network::new(sender),
            bluetooth: bluetooth::Bluetooth::new(sender),
            airplane,
            hdr: hdr::Hdr::new(sender),
            custom: custom::Custom::new(sender),
            notices: notices::Notices::default(),
            pulled: false,
            tiles_room: None,
            tiles_end: None,
            torch: torch::Torch::find(),
        }
    }

    fn reset(&mut self) {
        self.page = Page::Card;
        self.leaving = None;
        self.faded = None;
        self.held = None;
        self.surface_placed = None;
        self.card_placed = None;
        self.tile_page = 0;
        self.editing.end();
        self.pulled = false;
    }

    fn kept(&self, key: &str, fallback: bool) -> bool {
        self.settings
            .layout
            .as_ref()
            .filter(|settings| settings.has_key(key))
            .map_or(fallback, |settings| settings.boolean(key))
    }

    fn top_row_backed(&self) -> bool {
        self.kept("top-row-glass", false)
    }

    fn light_sensor(&self) -> bool {
        let sensors = self.services.sensors.as_ref();
        bus::owned(sensors) && bus::flag(sensors, "HasAmbientLight")
    }

    fn place_auto_brightness(&self) {
        self.place_once(
            AUTO_BRIGHTNESS,
            AUTO_BRIGHTNESS_PLACED,
            self.light_sensor(),
            |layout| (layout.iter()).position(|(id, _)| id == "display" || id == "sound"),
        );
    }

    /// Puts Mobile Data on the controls the first time a modem is seen, as
    /// Automatic Brightness is: after the sliders, which the default has at
    /// the end of its first page, so that nothing on that page moves.
    fn place_mobile_data(&self) {
        self.place_once(
            MOBILE_DATA,
            MOBILE_DATA_PLACED,
            self.network.mobile_shows(),
            |layout| {
                (layout.iter())
                    .rposition(|(id, _)| id == "display" || id == "sound")
                    .map(|at| at + 1)
            },
        );
    }

    fn place_airplane_mode(&self) {
        self.place_once(
            AIRPLANE_MODE,
            AIRPLANE_MODE_PLACED,
            self.network.mobile_shows(),
            |layout| {
                (layout.iter())
                    .position(|(id, _)| id == MOBILE_DATA)
                    .map(|at| at + 1)
            },
        );
    }

    fn place_once(
        &self,
        id: &str,
        placed: &str,
        seen: bool,
        before: impl Fn(&[(String, Size)]) -> Option<usize>,
    ) {
        let Some(settings) = self
            .settings
            .layout
            .as_ref()
            .filter(|settings| settings.has_key(placed))
        else {
            return;
        };
        if settings.boolean(placed) || !seen {
            return;
        }
        let mut layout = self.layout();
        if !layout.iter().any(|(kept, _)| kept == id) {
            let at = before(&layout).unwrap_or(layout.len());
            layout.insert(at, (id.to_owned(), Size::Medium));
            self.keep(&layout);
        }
        if let Err(error) = settings.set_boolean(placed, true) {
            tracing::warn!("cannot keep that {id} was placed: {error}");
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
        // Plugged in and held at a limit to its charge, a battery can be
        // told discharging at a trickle, with an estimate of months.
        let on_battery = bus::flag(self.services.supply.as_ref(), "OnBattery");
        let seconds: i64 = match state {
            CHARGING => bus::cached(power, "TimeToFull"),
            DISCHARGING | PENDING_DISCHARGE if on_battery => bus::cached(power, "TimeToEmpty"),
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
            Service::Supply,
            gio::BusType::System,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower",
            "org.freedesktop.UPower",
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
        .collect()
}

fn percent(level: f64) -> String {
    format!("{}%", level.round())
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
                self.follow_airplane_mode();
            }
            Event::ButtonPlaced(output, placed) => {
                self.center.buttons.insert(output, placed);
                self.tell_card_place();
            }
            Event::SurfacePlaced(placed) => {
                self.center.surface_placed = Some(placed);
                self.tell_card_place();
            }
            Event::CardPlaced(placed) => {
                self.center.card_placed = Some(placed);
                self.tell_card_place();
            }
            Event::Open(page) => self.open_page(page),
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
            Event::TilesRoom(height) => self.center.tiles_room = Some(height),
            Event::TilesEnd(end) => self.center.tiles_end = Some(end),
            Event::AddPlaced(placed) => self.center.editing.add = Some(placed),
            Event::ResetPlaced(placed) => self.center.editing.reset = Some(placed),
            Event::Reset => self.reset_pressed(),
            Event::Disarm => self.center.editing.armed = None,
            Event::PressedAt(x, y) => self.pressed_at(x, y),
            Event::PutBack(id) => self.put_back(&id),
            Event::TilesTurned(page) => self.center.tile_page = page,
            Event::EdgeTurn => self.edge_turn(),
            Event::Network(heard) => self.network_heard(heard),
            Event::Bluetooth(heard) => self.bluetooth_heard(heard),
            Event::Stream(heard) => self.stream_heard(heard),
            Event::HdrSwitch(name) => {
                if let Some(hdr) = &self.center.hdr {
                    hdr.switch(&name);
                }
            }
            Event::HdrLost => self.center.hdr = None,
            Event::Custom(heard) => self.custom_heard(heard),
            Event::Notices(heard) => self.notices_heard(heard),
            Event::TorchSet => self.refresh_torch(),
            Event::NotSlid(Some(output)) => {
                if let Some(spot) = self.center_spot(Some(&output)) {
                    self.open(spot);
                }
            }
            Event::NotSlid(None) => self.menu_gone(),
            Event::EdgeVolume(asked) => self.edge_volume_asked(asked),
            Event::CloseSoundCard | Event::Home => self.close_sound_card(),
        }
    }

    fn open_page(&mut self, page: Page) {
        if page == Page::Power && self.whole_on().is_some() {
            self.menu_closed();
            self.application
                .activate_action(crate::power_menu::ACTION, None);
        } else {
            self.turn_to(page);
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

    pub(super) fn open_center(&mut self, output: Option<&str>, posed: bool) {
        if let Some(spot) = self.center_spot(output)
            && self.open.as_ref() != Some(&spot)
        {
            if !posed && self.mobile_bar(&spot.output) {
                self.slide_center(Some(spot.output));
                return;
            }
            self.open(spot);
        }
        if posed {
            self.center.pulled = true;
        }
    }

    fn center_spot(&self, output: Option<&str>) -> Option<Spot> {
        let on = |name: &str| output.is_none_or(|output| output == name);
        self.outputs
            .iter()
            .filter(|shown| on(&shown.name))
            .find_map(|output| {
                self.placed.get(&output.name)?.iter().find_map(|placement| {
                    (placement.kind() == "control-center").then(|| Spot {
                        output: output.name.clone(),
                        instance: placement.instance.clone(),
                    })
                })
            })
    }

    pub(super) fn center_closed(&mut self) {
        self.center.reset();
        self.shell.notifications.hide_banners(false);
        self.shell.open_card.set(None);
    }

    #[expect(clippy::cast_possible_truncation, reason = "places on a display")]
    fn tell_card_place(&self) {
        let center = &self.center;
        let Some((spot, surface, card)) = self
            .open
            .as_ref()
            .filter(|_| self.center_open())
            .zip(center.surface_placed)
            .zip(center.card_placed)
            .map(|((spot, surface), card)| (spot, surface, card))
        else {
            return;
        };
        let Some(button) = center.buttons.get(&spot.output) else {
            return;
        };
        self.shell.open_card.set(Some((
            spot.output.clone(),
            Rect {
                x: (button.x + surface.x + card.x) as i32,
                y: (button.y + surface.y + card.y) as i32,
                width: card.width as i32,
                height: card.height as i32,
            },
        )));
    }

    pub(super) fn center_view(
        &self,
        style: &Style,
        on_glass: bool,
        spot: &Spot,
        placed: &[Placement],
    ) -> View<Message> {
        let center = &self.center;
        let mut indicators = Vec::new();
        if !placed.iter().any(|placement| placement.kind() == "privacy") {
            let streamed = is_streamed(&spot.output);
            indicators.extend(
                self.privacy_pill(streamed, self.stop_recording(placed))
                    .map(|pill| pill.align(Align::Start, Align::Center)),
            );
        }
        if center.airplane {
            indicators
                .push(symbol("airplane-mode-symbolic", ICON).align(Align::Center, Align::Center));
        }
        indicators.extend(self.network_indicators());
        indicators.extend(self.bluetooth_indicator());
        if self.quiet() == Some(true) {
            indicators.push(
                symbol("notifications-disabled-symbolic", ICON).align(Align::Center, Align::Center),
            );
        }
        // A Mobile display's bar takes no taps: the volume, which only
        // opens the card, and the power button are left to the Control
        // Center.
        let mobile = self.mobile_bar(&spot.output);
        if let Some((level, silent)) = center.volume().filter(|_| !mobile) {
            indicators
                .push(symbol(volume_icon(level, silent), ICON).align(Align::Center, Align::Center));
        }
        // A Mobile display's bar has its own word on the percentage, which
        // goes beside the battery there.
        let written = if mobile {
            self.mobile.as_ref().is_some_and(|settings| {
                settings.has_key("battery-percentage") && settings.boolean("battery-percentage")
            })
        } else {
            self.clock_flag("show-battery-percentage", false)
        };
        let inside = written
            && !mobile
            && self.settings.as_ref().is_some_and(|panel| {
                panel.has_key(PERCENTAGE_PLACE) && panel.string(PERCENTAGE_PLACE) == "inside"
            });
        if let Some((level, charge)) = self.charge(inside) {
            let mut shown = vec![battery(&charge, ICON).align(Align::Center, Align::Center)];
            if written && !inside {
                shown.push(
                    label(percent(level))
                        .font(FONT)
                        .align(Align::Start, Align::Center)
                        .into(),
                );
            }
            indicators.push(row(shown).spacing(BATTERY_SPACING).into());
        }
        if !mobile {
            indicators.push(
                icon("system-shutdown-symbolic", ICON)
                    .align(Align::Center, Align::Center)
                    .into(),
            );
        }
        let output = spot.output.clone();
        let button = self
            .button(
                on_glass,
                spot,
                row(indicators).spacing(INDICATOR_SPACING).into(),
                SIDES,
            )
            .opens_menu()
            .tooltip(gettext("Control Center"))
            .on_placed(move |placed| Message::Center(Event::ButtonPlaced(output.clone(), placed)));
        if self.open.as_ref() != Some(spot) || self.whole_on().is_some() {
            return button;
        }
        button
            .popover(Side::Bottom, self.center_frame(style, &spot.output))
            .popover_offset(0.0, MENU_GAP - CARD_MARGIN.top)
            .on_popover_placed(|placed| Message::Center(Event::SurfacePlaced(placed)))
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
        let inside = overlay![self.pages_view(style).margin(CARD_PADDING)]
            .radius(CARD_RADIUS)
            .clip()
            .animate(GLIDE);
        // As wide as it is whatever is on it, which is cut short.
        let width = self.card_across(output);
        let card = overlay![inside]
            .min_size(width, 0.0)
            .max_width(width)
            .radius(CARD_RADIUS)
            .part(Tier::Card)
            .animate(GLIDE)
            .absorbs_presses()
            .on_press_within(|x, y| Message::Center(Event::PressedAt(x, y)))
            .on_placed(|placed| Message::Center(Event::CardPlaced(placed)))
            .margin(CARD_MARGIN)
            .align(Align::Fill, Align::Start);
        overlay![card]
            .min_size(0.0, (bottom - under).max(0.0))
            .max_height((bottom - under).max(0.0))
            .focusable(false)
            .on_press(Message::Center(Event::Close))
            .on_key(|keystroke| {
                (keystroke.pressed && keystroke.keysym == Keysym::Escape)
                    .then_some(Message::Center(Event::Close))
            })
    }

    fn card_across(&self, output: &str) -> f32 {
        let whole = self.whole_on().map(|whole| whole.name.as_str());
        self.outputs
            .iter()
            .find(|shown| shown.name == output)
            .map_or(CARD_ACROSS, |shown| {
                #[expect(clippy::cast_precision_loss, reason = "widths of a display")]
                let width = shown.width as f32;
                if whole == Some(output) {
                    if Self::sideways(shown) {
                        width / 2.0
                    } else {
                        width
                    }
                } else {
                    CARD_ACROSS.min(width - CARD_MARGIN.left - CARD_MARGIN.right)
                }
            })
    }

    /// How far one page of tiles is from the next: the card's whole width,
    /// so adjacent pages align to the card edges outside its inner padding.
    fn tile_pitch(&self) -> f32 {
        self.card_inside() + CARD_PADDING.left + CARD_PADDING.right
    }

    fn card_inside(&self) -> f32 {
        let across = self
            .open
            .as_ref()
            .map_or(CARD_ACROSS, |spot| self.card_across(&spot.output));
        (across - CARD_PADDING.left - CARD_PADDING.right).max(0.0)
    }

    fn pages_view(&self, style: &Style) -> View<Message> {
        let center = &self.center;
        let keyed = |page: Page| {
            self.page_view(style, page)
                .margin(self.under_header(page))
                .key(page)
                .animate(TURN)
        };
        let shown = match center.leaving {
            Some(leaving) => vec![
                keyed(center.page).opacity(0.0),
                keyed(leaving).visible_height(0.0).opacity(0.0),
            ],
            None => vec![keyed(center.page)],
        };
        overlay(shown)
    }

    fn page_view(&self, style: &Style, shown: Page) -> View<Message> {
        match shown {
            Page::Card if let Some(output) = self.whole_on() => self.whole_card(style, output),
            Page::Card => {
                let mut parts = vec![self.top_row()];
                parts.extend(self.controls_view());
                parts.extend(self.notices_view(style));
                column(parts).spacing(SPACING).into()
            }
            Page::Gallery => self.gallery_page(style),
            Page::Network => self.network_page(style),
            Page::Mobile => self.mobile_page(style),
            Page::Bluetooth => self.bluetooth_page(style),
            Page::Stream => self.stream_page(style),
            Page::Hdr => self.hdr_page(style),
            Page::Tray => self.tray_page(),
            Page::Outputs => self.devices_page(style, false),
            Page::Inputs => self.devices_page(style, true),
            Page::Power => page(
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

    fn top_row(&self) -> View<Message> {
        let backed = self.center.top_row_backed();
        let button = |name: &str, tooltip: String, pressed: Event| {
            top_button(backed, name, tooltip, Message::Center(pressed))
        };
        let screenshot = button(
            "camera-photo-symbolic",
            gettext("Take a Screenshot"),
            Event::Screenshot,
        );
        let mut top = Vec::new();
        let mut after = Vec::new();
        if let Some(level) = self.battery_level() {
            top.extend(level);
            after.push(screenshot);
        } else {
            top.push(screenshot);
        }
        top.push(empty().expand_width());
        top.extend(after);
        top.extend(self.edit_button());
        top.push(button(
            "emblem-system-symbolic",
            gettext("Settings"),
            Event::Run("settings"),
        ));
        top.push(button(
            "system-lock-screen-symbolic",
            gettext("Lock Screen"),
            Event::Run("lock"),
        ));
        top.push(button(
            "system-shutdown-symbolic",
            gettext("Power Off or Log Out"),
            Event::Open(Page::Power),
        ));
        row(top).spacing(TOP_SPACING).into()
    }

    fn battery_level(&self) -> Option<Vec<View<Message>>> {
        let (level, charge) = self.charge(false)?;
        let shown = vec![
            battery(&charge, TOP_SYMBOL).align(Align::Center, Align::Center),
            label(
                std::iter::once(percent(level))
                    .chain(self.center.time_left())
                    .collect::<Vec<_>>()
                    .join(" · "),
            )
            .font(BATTERY_FONT)
            .opacity(BATTERY_OPACITY)
            .align(Align::Start, Align::Center)
            .into(),
        ];
        if !self.center.top_row_backed() {
            return Some(shown);
        }
        Some(vec![
            overlay![row(shown).spacing(TOP_SPACING).margin(Insets {
                top: 0.0,
                right: BATTERY_SIDES,
                bottom: 0.0,
                left: BATTERY_SIDES,
            })]
            .min_size(0.0, TOP_BUTTON)
            .radius(TOP_BUTTON / 2.0)
            .background(paint::GLASS_CONTROL)
            .inset(),
        ])
    }
}

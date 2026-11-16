//! org.meridian.Brightness: the brightness of every display, from 0 to 1,
//! for the top bar, the brightness keys and `meridian output brightness`. A
//! built-in display's backlight is read from sysfs and set through logind,
//! which lets the session's user set it; displays plugged in by cable are
//! set over DDC/CI, when the display settings allow; one in HDR with
//! neither is dimmed in the picture by the compositor. While a stream shows
//! the session on a device of its own, the display made for it is the only
//! one, as the others are dark, and its brightness is the device's screen's.
//! What changes, here or by the firmware's own keys, is announced by
//! `PropertiesChanged`.
//!
//! A display plugged in by cable tells nobody when its brightness moves, and
//! many keep one for HDR and another for SDR. So it is asked again before a
//! step, which is why steps are asked of the daemon and not worked out by
//! its callers, and after HDR is switched on it.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    env,
    fs::{self, File},
    io::{self, Read, Seek},
    os::fd::{AsFd, AsRawFd},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use gio::{
    BusType, DBusCallFlags, DBusConnection, DBusMethodInvocation, RegistrationId, prelude::*,
};
use glib::{ControlFlow, IOCondition, SourceId, Variant, VariantDict};
use meridian_config::{Group, Store, groups::Displays};

use crate::{
    bus,
    ddc::{self, Found},
    external::External,
    picture::Picture,
    streamed::Streamed,
};

const PATH: &str = "/org/meridian/Brightness";
const INTERFACE: &str = "org.meridian.Brightness";
const INTROSPECTION: &str = r#"
<node>
  <interface name="org.meridian.Brightness">
    <method name="SetBrightness"><arg name="brightness" type="d" direction="in"/></method>
    <method name="SetAutomaticBrightness">
      <arg name="brightness" type="d" direction="in"/>
      <arg name="times_set_by_hand" type="u" direction="in"/>
    </method>
    <method name="SetDisplayBrightness">
      <arg name="display" type="s" direction="in"/>
      <arg name="brightness" type="d" direction="in"/>
    </method>
    <method name="StepBrightness">
      <arg name="step" type="d" direction="in"/>
      <arg name="brightness" type="d" direction="out"/>
    </method>
    <method name="StepDisplayBrightness">
      <arg name="display" type="s" direction="in"/>
      <arg name="step" type="d" direction="in"/>
      <arg name="brightness" type="d" direction="out"/>
    </method>
    <property name="Available" type="b" access="read"/>
    <property name="Brightness" type="d" access="read"/>
    <property name="Displays" type="a(sdb)" access="read"/>
    <property name="SetByHand" type="(ud)" access="read"/>
  </interface>
</node>
"#;
const SCAN_INTERVAL: Duration = Duration::from_secs(3);
const BUILT_IN: &str = "built-in";
/// How many looks a display plugged in is asked at before it is taken to
/// have no brightness to set.
const PROBES: u32 = 3;
/// How long a display taken to have none is left before it is asked again:
/// one asleep as the session starts, or whose devices come or are opened to
/// the user later, answers then.
const ASK_AGAIN: Duration = Duration::from_mins(1);
/// How many looks a display HDR was switched on is asked at, at most, for
/// a level it says twice running: it may answer late or with the mode's
/// old level while it switches.
const SWITCH_LOOKS: u32 = 10;

enum Call {
    Main(f64),
    Automatic(f64, u32),
    Display(String, f64),
    Step(f64),
    StepDisplay(String, f64),
}

impl DBusMethodCall for Call {
    fn parse_call(
        _path: &str,
        _interface: Option<&str>,
        method: &str,
        parameters: Variant,
    ) -> Result<Self, glib::Error> {
        match method {
            "SetBrightness" => parameters.get().map(|(level,)| Self::Main(level)),
            "SetAutomaticBrightness" => parameters
                .get()
                .map(|(level, times)| Self::Automatic(level, times)),
            "SetDisplayBrightness" => parameters
                .get()
                .map(|(display, level)| Self::Display(display, level)),
            "StepBrightness" => parameters.get().map(|(step,)| Self::Step(step)),
            "StepDisplayBrightness" => parameters
                .get()
                .map(|(display, step)| Self::StepDisplay(display, step)),
            _ => None,
        }
        .ok_or_else(|| bus::invalid_call(method, &parameters))
    }
}

fn sysfs() -> PathBuf {
    env::var_os("MERIDIAN_SYSFS").map_or_else(|| PathBuf::from("/sys"), PathBuf::from)
}

fn devices() -> PathBuf {
    env::var_os("MERIDIAN_DEV").map_or_else(|| PathBuf::from("/dev"), PathBuf::from)
}

struct Backlight {
    name: String,
    max: u32,
    connector: String,
}

impl Backlight {
    fn find(sysfs: &Path) -> Option<Self> {
        const TYPES: [&str; 3] = ["firmware", "platform", "raw"];
        let backlights = sysfs.join("class/backlight");
        let name = fs::read_dir(&backlights)
            .ok()?
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let kind = read(&entry.path().join("type"))?;
                let rank = TYPES.iter().position(|known| *known == kind)?;
                Some((rank, entry.file_name().into_string().ok()?))
            })
            .min()?
            .1;
        let max = number(&backlights.join(&name).join("max_brightness"))?;
        (max > 0).then(|| Self {
            name,
            max,
            connector: built_in_connector(sysfs).unwrap_or_else(|| BUILT_IN.to_owned()),
        })
    }

    fn actual(&self, sysfs: &Path) -> PathBuf {
        sysfs
            .join("class/backlight")
            .join(&self.name)
            .join("actual_brightness")
    }
}

fn built_in_connector(sysfs: &Path) -> Option<String> {
    let mut connectors: Vec<String> = fs::read_dir(sysfs.join("class/drm"))
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| read(&entry.path().join("status")).as_deref() == Some("connected"))
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let (_, connector) = name.split_once('-')?;
            meridian_displays::is_built_in(connector).then(|| connector.to_owned())
        })
        .collect();
    connectors.sort();
    connectors.into_iter().next()
}

fn read(path: &Path) -> Option<String> {
    Some(fs::read_to_string(path).ok()?.trim().to_owned())
}

fn number(path: &Path) -> Option<u32> {
    read(path)?.parse().ok()
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Rules {
    same: bool,
    lowest: f64,
}

impl Rules {
    fn clamped(self, level: f64) -> f64 {
        level.clamp(self.lowest.clamp(0.0, 1.0), 1.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target<'a> {
    Main,
    All,
    Named(&'a str),
}

fn plan<'a>(
    names: &[&'a str],
    target: Target<'_>,
    level: f64,
    rules: Rules,
) -> Option<(Vec<&'a str>, f64)> {
    let level = rules.clamped(level);
    let displays = match target {
        _ if rules.same => names.to_vec(),
        Target::All => names.to_vec(),
        Target::Main => names.first().copied().into_iter().collect(),
        Target::Named(name) => vec![*names.iter().find(|known| **known == name)?],
    };
    Some((displays, level))
}

#[derive(Default)]
struct Switched {
    looks: u32,
    told: Option<f64>,
}

impl Switched {
    fn looked(&mut self, level: Option<f64>) -> (bool, bool) {
        self.looks += 1;
        let held = level.is_some() && level == self.told;
        let moved = level.is_some() && !held;
        if level.is_some() {
            self.told = level;
        }
        (moved, held || self.looks >= SWITCH_LOOKS)
    }
}

pub struct Brightness {
    shared: Rc<Shared>,
}

struct Shared {
    connection: DBusConnection,
    registration: Cell<Option<RegistrationId>>,
    sysfs: PathBuf,
    backlight: Option<Backlight>,
    value: Cell<u32>,
    /// The value the backlight was last set to and the level asked for,
    /// which that value rounds and is told as while the backlight stays
    /// there, so that a level is told back as it was asked for.
    set_to: Cell<Option<(u32, f64)>>,
    setting: Cell<u32>,
    /// How many times the main display's brightness was set otherwise than
    /// by the light, and the level last set so.
    set_by_hand: Cell<(u32, f64)>,
    watch: Cell<Option<SourceId>>,
    displays: RefCell<Displays>,
    following: Cell<Option<SourceId>>,
    externals: RefCell<Vec<Rc<External>>>,
    plugged: RefCell<Vec<Found>>,
    misses: RefCell<HashMap<String, u32>>,
    given_up: RefCell<HashMap<String, Instant>>,
    scan: Cell<Option<SourceId>>,
    picture: RefCell<Option<Rc<Picture>>>,
    in_hdr: RefCell<Option<Vec<String>>>,
    switched: RefCell<HashMap<String, Switched>>,
    streamed: RefCell<Option<Rc<Streamed>>>,
}

impl Brightness {
    pub fn new(connection: &DBusConnection) -> Result<Self, glib::Error> {
        let sysfs = sysfs();
        let backlight = Backlight::find(&sysfs);
        let value = backlight
            .as_ref()
            .and_then(|backlight| number(&backlight.actual(&sysfs)))
            .unwrap_or(0);
        let shared = Rc::new(Shared {
            connection: connection.clone(),
            registration: Cell::default(),
            sysfs,
            backlight,
            value: Cell::new(value),
            set_to: Cell::default(),
            setting: Cell::default(),
            set_by_hand: Cell::default(),
            watch: Cell::default(),
            displays: RefCell::new(Store::desktop().get::<Displays>()),
            following: Cell::default(),
            externals: RefCell::default(),
            plugged: RefCell::default(),
            misses: RefCell::default(),
            given_up: RefCell::default(),
            scan: Cell::default(),
            picture: RefCell::default(),
            in_hdr: RefCell::default(),
            switched: RefCell::default(),
            streamed: RefCell::default(),
        });
        let interface = bus::interface(INTROSPECTION, INTERFACE)?;
        let called = Rc::downgrade(&shared);
        let asked = Rc::downgrade(&shared);
        let registration = connection
            .register_object(PATH, &interface)
            .typed_method_call::<Call>()
            .invoke(move |_, _, call, invocation| {
                let Some(shared) = called.upgrade() else {
                    invocation.return_value(None);
                    return;
                };
                let (target, level) = match &call {
                    Call::Automatic(level, times) => {
                        // Set by hand since it went out, it comes too late.
                        if *times == shared.set_by_hand.get().0 {
                            shared.set(Target::Main, *level, false);
                        }
                        invocation.return_value(None);
                        return;
                    }
                    Call::Step(step) => {
                        shared.step(None, *step, invocation);
                        return;
                    }
                    Call::StepDisplay(name, step) => {
                        shared.step(Some(name.clone()), *step, invocation);
                        return;
                    }
                    Call::Main(level) => (Target::Main, *level),
                    Call::Display(name, level) if matches!(name.as_str(), "" | "*" | "all") => {
                        (Target::All, *level)
                    }
                    Call::Display(name, level) => (Target::Named(name), *level),
                };
                if shared.set(target, level, true) {
                    invocation.return_value(None);
                } else if let Call::Display(name, _) = &call {
                    invocation.return_gerror(no_display(name));
                }
            })
            .property(move |_, _, _, _, name| {
                let Some(shared) = asked.upgrade() else {
                    return false.to_variant();
                };
                match name {
                    "Available" => (!shared.displays().is_empty()).to_variant(),
                    "Displays" => shared.displays().to_variant(),
                    "SetByHand" => shared.set_by_hand.get().to_variant(),
                    _ => shared.main_level().to_variant(),
                }
            })
            .build()?;
        shared.registration.set(Some(registration));
        let streaming = Rc::downgrade(&shared);
        shared
            .streamed
            .replace(Some(Streamed::follow(connection, move || {
                if let Some(shared) = streaming.upgrade() {
                    shared.announce();
                }
            })));
        shared.watch.set(watch(&shared));
        shared.follow_settings();
        Ok(Self { shared })
    }
}

impl Drop for Brightness {
    fn drop(&mut self) {
        for source in [
            self.shared.watch.take(),
            self.shared.scan.take(),
            self.shared.following.take(),
        ]
        .into_iter()
        .flatten()
        {
            source.remove();
        }
        if let Some(registration) = self.shared.registration.take() {
            let _ = self.shared.connection.unregister_object(registration);
        }
    }
}

impl Shared {
    fn rules(&self) -> Rules {
        let displays = self.displays.borrow();
        Rules {
            same: displays.same_brightness,
            lowest: displays
                .lowest_brightness
                .clamp(0.0, Displays::MOST_LOWEST_BRIGHTNESS),
        }
    }

    fn left_alone(&self, connector: &str) -> bool {
        self.displays
            .borrow()
            .brightness_off
            .iter()
            .any(|off| off == connector)
    }

    fn backlight(&self) -> Option<&Backlight> {
        self.backlight
            .as_ref()
            .filter(|backlight| !self.left_alone(&backlight.connector))
    }

    fn backlight_level(&self, backlight: &Backlight) -> f64 {
        let value = self.value.get();
        match self.set_to.get() {
            Some((set, level)) if set == value => level,
            _ => f64::from(value) / f64::from(backlight.max),
        }
    }

    fn displays(&self) -> Vec<(String, f64, bool)> {
        let streamed = self
            .streamed
            .borrow()
            .as_ref()
            .and_then(|streamed| streamed.shown());
        if let Some((name, level)) = streamed {
            return vec![(name, level, false)];
        }
        let mut displays: Vec<(String, f64, bool)> = self
            .backlight()
            .map(|backlight| {
                (
                    backlight.connector.clone(),
                    self.backlight_level(backlight),
                    false,
                )
            })
            .into_iter()
            .chain(
                self.externals
                    .borrow()
                    .iter()
                    .map(|external| (external.connector.clone(), external.level(), true)),
            )
            .collect();
        for (name, level) in self.pictured() {
            if !displays.iter().any(|(listed, _, _)| *listed == name) {
                displays.push((name, level, true));
            }
        }
        displays
    }

    fn pictured(&self) -> Vec<(String, f64)> {
        let Some(picture) = self.picture.borrow().clone() else {
            return Vec::new();
        };
        let plugged = self.plugged.borrow();
        let given_up = self.given_up.borrow();
        picture
            .displays()
            .into_iter()
            .filter(|(name, _)| {
                let probing = plugged.iter().any(|found| found.connector == *name)
                    && !given_up.contains_key(name);
                !probing && !self.left_alone(name)
            })
            .collect()
    }

    fn follow_picture(self: &Rc<Self>) {
        if self
            .picture
            .borrow()
            .as_ref()
            .is_some_and(|picture| !picture.lost())
        {
            return;
        }
        let shared = Rc::downgrade(self);
        let picture = Picture::connect(move || {
            if let Some(shared) = shared.upgrade() {
                shared.note_hdr_switches();
                shared.announce();
            }
        });
        self.in_hdr.take();
        self.picture.replace(picture);
    }

    /// Marks the displays plugged in by cable whose HDR was switched since
    /// the last time told, for their level to be asked again. Nothing is
    /// written to them: each mode's level stays the display's own.
    fn note_hdr_switches(&self) {
        let now = self
            .picture
            .borrow()
            .as_ref()
            .filter(|picture| !picture.lost())
            .map(|picture| picture.in_hdr());
        let before = self.in_hdr.replace(now.clone());
        let (Some(now), Some(before)) = (now, before) else {
            return;
        };
        let externals = self.externals.borrow();
        for external in externals.iter() {
            let name = &external.connector;
            if now.contains(name) != before.contains(name) {
                external.switched();
                self.switched
                    .borrow_mut()
                    .insert(name.clone(), Switched::default());
            }
        }
    }

    fn ask_switched(self: &Rc<Self>) {
        let externals = self.externals.borrow().clone();
        self.switched
            .borrow_mut()
            .retain(|name, _| externals.iter().any(|external| external.connector == *name));
        let names: Vec<String> = self.switched.borrow().keys().cloned().collect();
        for name in names {
            let Some(external) = externals.iter().find(|external| external.connector == name)
            else {
                continue;
            };
            let asked = Rc::clone(external);
            let shared = Rc::downgrade(self);
            external.ask(move |answered| {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                let moved = {
                    let mut switched = shared.switched.borrow_mut();
                    // Set meanwhile, it is what it was set to.
                    let Some(state) = switched.get_mut(&name) else {
                        return;
                    };
                    let (moved, done) = state.looked(answered.then(|| asked.level()));
                    if done {
                        switched.remove(&name);
                    }
                    moved
                };
                if moved {
                    shared.announce();
                }
            });
        }
    }

    /// Where a step on `name` goes from: the level last asked of the
    /// backlight while logind has not answered, so that steps add up, else
    /// what it has.
    fn stepped_from(&self, name: &str) -> f64 {
        if self.setting.get() > 0
            && self
                .backlight()
                .is_some_and(|backlight| backlight.connector == name)
            && let Some((_, level)) = self.set_to.get()
        {
            return level;
        }
        self.displays()
            .iter()
            .find(|(listed, _, _)| listed == name)
            .map_or(0.0, |(_, level, _)| *level)
    }

    fn step(self: &Rc<Self>, display: Option<String>, step: f64, invocation: DBusMethodInvocation) {
        if self.setting.get() == 0 {
            self.refresh();
        }
        let displays = self.displays();
        let name = match &display {
            Some(name) if !displays.iter().any(|(listed, _, _)| listed == name) => {
                invocation.return_gerror(no_display(name));
                return;
            }
            Some(name) => name.clone(),
            None => {
                let Some((main, _, _)) = displays.first() else {
                    invocation.return_value(Some(&(0.0,).to_variant()));
                    return;
                };
                main.clone()
            }
        };
        let external = self
            .externals
            .borrow()
            .iter()
            .find(|external| external.connector == name)
            .cloned();
        let shared = Rc::clone(self);
        let apply = move || {
            let level = shared.rules().clamped(shared.stepped_from(&name) + step);
            let target = if display.is_some() {
                Target::Named(&name)
            } else {
                Target::Main
            };
            if shared.set(target, level, true) {
                invocation.return_value(Some(&(level,).to_variant()));
            } else {
                invocation.return_gerror(no_display(&name));
            }
        };
        match external {
            Some(external) => external.before_step(apply),
            None => apply(),
        }
    }

    fn main_level(&self) -> f64 {
        self.displays().first().map_or(0.0, |(_, level, _)| *level)
    }

    fn set(self: &Rc<Self>, target: Target<'_>, level: f64, by_hand: bool) -> bool {
        let displays = self.displays();
        let names: Vec<&str> = displays.iter().map(|(name, _, _)| name.as_str()).collect();
        let Some((chosen, level)) = plan(&names, target, level, self.rules()) else {
            return false;
        };
        if by_hand && names.first().is_some_and(|main| chosen.contains(main)) {
            self.tell_set_by_hand(level);
        }
        let externals = self.externals.borrow().clone();
        let built_in = self
            .backlight()
            .map(|backlight| backlight.connector.as_str());
        let streamed = self.streamed.borrow().clone();
        let mut told_later = false;
        for name in chosen {
            if streamed
                .as_ref()
                .is_some_and(|streamed| streamed.set(name, level))
            {
                continue;
            }
            if let Some(external) = externals.iter().find(|external| external.connector == name) {
                self.switched.borrow_mut().remove(name);
                external.set(level);
            } else if built_in == Some(name) {
                self.set_backlight(level);
                told_later = true;
            } else if let Some(picture) = self.picture.borrow().as_ref() {
                picture.set(name, level);
            }
        }
        if !told_later {
            self.announce();
        }
        true
    }

    fn set_backlight(self: &Rc<Self>, level: f64) {
        let Some(backlight) = self.backlight() else {
            return;
        };
        // Never quite off, which would leave the display black.
        let value = (level * f64::from(backlight.max))
            .round()
            .clamp(1.0, f64::from(backlight.max)) as u32;
        self.set_to.set(Some((value, level)));
        self.setting.set(self.setting.get() + 1);
        let parameters = ("backlight", backlight.name.as_str(), value).to_variant();
        let shared = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let reply = match gio::bus_get_future(BusType::System).await {
                Ok(system) => {
                    system
                        .call_future(
                            Some("org.freedesktop.login1"),
                            "/org/freedesktop/login1/session/auto",
                            "org.freedesktop.login1.Session",
                            "SetBrightness",
                            Some(&parameters),
                            None,
                            DBusCallFlags::NONE,
                            -1,
                        )
                        .await
                }
                Err(error) => Err(error),
            };
            if let Err(error) = reply {
                tracing::warn!("logind did not set the brightness: {error}");
            }
            // Told even when the backlight did not move, as a level that
            // rounds to the same value or was refused: whoever set it, and
            // the displays set along with it, hear how it went.
            if let Some(shared) = shared.upgrade() {
                shared.setting.set(shared.setting.get() - 1);
                if !shared.refresh() {
                    shared.announce();
                }
            }
        });
    }

    fn refresh(self: &Rc<Self>) -> bool {
        let Some(value) = self
            .backlight
            .as_ref()
            .and_then(|backlight| number(&backlight.actual(&self.sysfs)))
        else {
            return false;
        };
        if self.value.replace(value) == value {
            return false;
        }
        if self.rules().same
            && let Some(backlight) = self.backlight()
        {
            // The firmware's own keys move the others along too.
            let level = self.backlight_level(backlight);
            for external in self.externals.borrow().iter() {
                external.set(level);
            }
            if let Some(picture) = self.picture.borrow().as_ref() {
                for (name, _) in self.pictured() {
                    picture.set(&name, level);
                }
            }
        }
        self.announce();
        true
    }

    fn tell_set_by_hand(&self, level: f64) {
        let set = (self.set_by_hand.get().0.wrapping_add(1), level);
        self.set_by_hand.set(set);
        let changed = VariantDict::new(None);
        changed.insert_value("SetByHand", &set.to_variant());
        bus::announce(&self.connection, PATH, INTERFACE, changed.end());
    }

    fn announce(&self) {
        let changed = VariantDict::new(None);
        changed.insert_value("Available", &(!self.displays().is_empty()).to_variant());
        changed.insert_value("Brightness", &self.main_level().to_variant());
        changed.insert_value("Displays", &self.displays().to_variant());
        bus::announce(&self.connection, PATH, INTERFACE, changed.end());
    }

    fn follow_settings(self: &Rc<Self>) {
        match Store::desktop().watch() {
            Ok(mut watcher) => {
                let shared = Rc::downgrade(self);
                self.following.set(Some(glib_unix::unix_fd_add_local(
                    watcher.as_fd().as_raw_fd(),
                    IOCondition::IN,
                    move |_, _| {
                        let written = watcher.changed();
                        if let Some(shared) = shared.upgrade()
                            && written.iter().any(|name| name == Displays::NAME)
                        {
                            shared.reread();
                        }
                        ControlFlow::Continue
                    },
                )));
            }
            Err(error) => tracing::warn!("the display settings are not followed: {error}"),
        }
        self.start_scanning();
    }

    fn reread(self: &Rc<Self>) {
        let displays = Store::desktop().get::<Displays>();
        let old = self.displays.replace(displays.clone());
        if old.external_brightness != displays.external_brightness
            || old.brightness_off != displays.brightness_off
        {
            self.start_scanning();
            self.announce();
        }
        if displays.same_brightness && !old.same_brightness {
            self.set(Target::All, self.main_level(), false);
        }
    }

    fn missed(&self, connector: &str, error: &io::Error) {
        let misses = {
            let mut misses = self.misses.borrow_mut();
            let count = misses.entry(connector.to_owned()).or_default();
            *count += 1;
            *count
        };
        let lasting = matches!(
            error.kind(),
            io::ErrorKind::Unsupported | io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
        );
        if misses < PROBES && !lasting {
            self.plugged
                .borrow_mut()
                .retain(|found| found.connector != connector);
            return;
        }
        let again = self
            .given_up
            .borrow_mut()
            .insert(connector.to_owned(), Instant::now())
            .is_some();
        if again {
            tracing::debug!("still no brightness for {connector}: {error}");
            return;
        }
        let hint = if error.kind() == io::ErrorKind::PermissionDenied {
            "; the session's user needs access to the display's I²C devices"
        } else {
            ""
        };
        tracing::warn!("no brightness for {connector} over DDC/CI: {error}{hint}");
    }

    /// Looks for displays plugged in by cable now and every little while,
    /// while their brightness is to be set; forgets them otherwise.
    fn start_scanning(self: &Rc<Self>) {
        if let Some(scan) = self.scan.take() {
            scan.remove();
        }
        self.plugged.borrow_mut().clear();
        self.misses.borrow_mut().clear();
        self.given_up.borrow_mut().clear();
        self.switched.borrow_mut().clear();
        self.in_hdr.take();
        self.externals.take();
        if !self.displays.borrow().external_brightness {
            self.picture.take();
            return;
        }
        self.scan_once();
        let shared = Rc::downgrade(self);
        self.scan.set(Some(glib::timeout_add_local(
            SCAN_INTERVAL,
            move || match shared.upgrade() {
                Some(shared) => {
                    shared.scan_once();
                    ControlFlow::Continue
                }
                None => ControlFlow::Break,
            },
        )));
    }

    fn scan_once(self: &Rc<Self>) {
        self.follow_picture();
        self.ask_switched();
        for connector in due(&self.given_up.borrow(), Instant::now()) {
            self.misses.borrow_mut().remove(&connector);
            self.plugged
                .borrow_mut()
                .retain(|found| found.connector != connector);
        }
        let found: Vec<Found> = ddc::find(&self.sysfs.join("class/drm"), &devices())
            .into_iter()
            .filter(|found| !self.left_alone(&found.connector))
            .collect();
        if *self.plugged.borrow() == found {
            return;
        }
        self.misses
            .borrow_mut()
            .retain(|connector, _| found.iter().any(|found| found.connector == *connector));
        let new: Vec<Found> = found
            .iter()
            .filter(|found| !self.plugged.borrow().contains(found))
            .cloned()
            .collect();
        let before = self.externals.borrow().len();
        self.externals.borrow_mut().retain(|external| {
            found
                .iter()
                .any(|found| found.connector == external.connector)
        });
        if self.externals.borrow().len() != before {
            self.announce();
        }
        self.plugged.replace(found);
        for found in new {
            let shared = Rc::downgrade(self);
            glib::spawn_future_local(async move {
                let connector = found.connector.clone();
                let probed = External::probe(found).await;
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                let external = match probed {
                    Ok(external) => {
                        shared.given_up.borrow_mut().remove(&connector);
                        external
                    }
                    Err(error) => {
                        shared.missed(&connector, &error);
                        return;
                    }
                };
                let still = shared
                    .plugged
                    .borrow()
                    .iter()
                    .any(|found| found.connector == connector);
                let known = shared
                    .externals
                    .borrow()
                    .iter()
                    .any(|external| external.connector == connector);
                if !still || known {
                    return;
                }
                let external = Rc::new(external);
                {
                    let mut externals = shared.externals.borrow_mut();
                    externals.push(Rc::clone(&external));
                    externals.sort_by(|a, b| a.connector.cmp(&b.connector));
                }
                if shared.rules().same && shared.backlight().is_some() {
                    external.set(shared.main_level());
                }
                shared.announce();
            });
        }
    }
}

fn no_display(name: &str) -> glib::Error {
    glib::Error::new(gio::DBusError::InvalidArgs, &format!("no display {name}"))
}

fn due(given_up: &HashMap<String, Instant>, now: Instant) -> Vec<String> {
    given_up
        .iter()
        .filter(|&(_, &at)| now.duration_since(at) >= ASK_AGAIN)
        .map(|(connector, _)| connector.clone())
        .collect()
}

fn watch(shared: &Rc<Shared>) -> Option<SourceId> {
    let mut file = File::open(shared.backlight.as_ref()?.actual(&shared.sysfs)).ok()?;
    // Read once, so that only a change wakes the watch.
    let mut contents = Vec::new();
    file.read_to_end(&mut contents).ok()?;
    let shared = Rc::downgrade(shared);
    Some(glib_unix::unix_fd_add_local(
        file.as_raw_fd(),
        IOCondition::PRI | IOCondition::ERR,
        move |_, _| {
            contents.clear();
            let _ = file.rewind().and_then(|()| file.read_to_end(&mut contents));
            if let Some(shared) = shared.upgrade() {
                // With no level on its way, it was not set from here: the
                // firmware's own keys, or another program.
                let elsewhere = shared.setting.get() == 0;
                if shared.refresh()
                    && elsewhere
                    && let Some(backlight) = shared.backlight()
                {
                    shared.tell_set_by_hand(shared.backlight_level(backlight));
                }
            }
            ControlFlow::Continue
        },
    ))
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        time::{Duration, Instant},
    };

    use super::{ASK_AGAIN, Rules, SWITCH_LOOKS, Switched, Target, due, plan};

    #[test]
    fn a_display_switching_hdr_is_looked_at_until_it_says_the_same_twice() {
        let mut switched = Switched::default();
        assert_eq!(switched.looked(None), (false, false));
        assert_eq!(switched.looked(Some(0.3)), (true, false));
        assert_eq!(switched.looked(Some(0.9)), (true, false));
        assert_eq!(switched.looked(None), (false, false));
        assert_eq!(switched.looked(Some(0.9)), (false, true));
    }

    #[test]
    fn a_display_that_stays_silent_after_switching_hdr_is_let_be() {
        let mut switched = Switched::default();
        for _ in 1..SWITCH_LOOKS {
            assert_eq!(switched.looked(None), (false, false));
        }
        assert_eq!(switched.looked(None), (false, true));
    }

    #[test]
    fn a_display_given_up_on_is_asked_again_a_minute_later() {
        let start = Instant::now();
        let given_up = HashMap::from([("DP-1".to_owned(), start)]);
        assert!(due(&given_up, start + Duration::from_secs(3)).is_empty());
        assert_eq!(due(&given_up, start + ASK_AGAIN), ["DP-1"]);
    }

    const DISPLAYS: [&str; 3] = ["eDP-1", "DP-1", "HDMI-A-1"];

    #[test]
    fn a_level_goes_to_the_display_it_is_for() {
        let rules = Rules::default();
        assert_eq!(
            plan(&DISPLAYS, Target::Main, 0.4, rules),
            Some((vec!["eDP-1"], 0.4))
        );
        assert_eq!(
            plan(&DISPLAYS, Target::Named("DP-1"), 0.4, rules),
            Some((vec!["DP-1"], 0.4))
        );
        assert_eq!(
            plan(&DISPLAYS, Target::All, 0.4, rules),
            Some((DISPLAYS.to_vec(), 0.4))
        );
        assert_eq!(plan(&DISPLAYS, Target::Named("DP-9"), 0.4, rules), None);
    }

    #[test]
    fn with_the_same_brightness_everywhere_every_display_follows() {
        let rules = Rules {
            same: true,
            lowest: 0.0,
        };
        for target in [Target::Main, Target::Named("HDMI-A-1")] {
            assert_eq!(
                plan(&DISPLAYS, target, 0.7, rules),
                Some((DISPLAYS.to_vec(), 0.7))
            );
        }
    }

    #[test]
    fn no_level_goes_below_the_lowest_or_above_full() {
        let rules = Rules {
            same: false,
            lowest: 0.1,
        };
        assert_eq!(
            plan(&DISPLAYS, Target::Main, 0.02, rules),
            Some((vec!["eDP-1"], 0.1))
        );
        assert_eq!(
            plan(&DISPLAYS, Target::Main, 1.5, rules),
            Some((vec!["eDP-1"], 1.0))
        );
    }

    #[test]
    fn without_displays_nothing_is_set_and_nothing_is_wrong() {
        assert_eq!(
            plan(&[], Target::Main, 0.5, Rules::default()),
            Some((Vec::new(), 0.5))
        );
    }
}

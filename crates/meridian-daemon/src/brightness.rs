//! org.meridian.Brightness: the display's backlight, from 0 to 1, for the
//! top bar and the brightness keys. It is read from sysfs and set through
//! logind, which lets the session's user set it. What changes, here or by
//! the firmware's own keys, is announced by `PropertiesChanged`.

use std::{
    cell::Cell,
    fs::{self, File},
    io::{Read, Seek},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    rc::Rc,
};

use gio::{BusType, DBusCallFlags, DBusConnection, RegistrationId, prelude::*};
use glib::{ControlFlow, IOCondition, SourceId, Variant, VariantDict};

use crate::{LOG_DOMAIN, bus};

const PATH: &str = "/org/meridian/Brightness";
const INTERFACE: &str = "org.meridian.Brightness";
const INTROSPECTION: &str = r#"
<node>
  <interface name="org.meridian.Brightness">
    <method name="SetBrightness"><arg name="brightness" type="d" direction="in"/></method>
    <property name="Available" type="b" access="read"/>
    <property name="Brightness" type="d" access="read"/>
  </interface>
</node>
"#;
const BACKLIGHTS: &str = "/sys/class/backlight";

struct SetBrightness(f64);

impl DBusMethodCall for SetBrightness {
    fn parse_call(
        _path: &str,
        _interface: Option<&str>,
        method: &str,
        parameters: Variant,
    ) -> Result<Self, glib::Error> {
        match method {
            "SetBrightness" => parameters.get().map(|(level,)| Self(level)),
            _ => None,
        }
        .ok_or_else(|| bus::invalid_call(method, &parameters))
    }
}

struct Backlight {
    name: String,
    max: u32,
}

impl Backlight {
    fn find() -> Option<Self> {
        const TYPES: [&str; 3] = ["firmware", "platform", "raw"];
        let name = fs::read_dir(BACKLIGHTS)
            .ok()?
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let kind = read(&entry.path().join("type"))?;
                let rank = TYPES.iter().position(|known| *known == kind)?;
                Some((rank, entry.file_name().into_string().ok()?))
            })
            .min()?
            .1;
        let max = number(&Path::new(BACKLIGHTS).join(&name).join("max_brightness"))?;
        (max > 0).then_some(Self { name, max })
    }

    fn actual(&self) -> PathBuf {
        Path::new(BACKLIGHTS)
            .join(&self.name)
            .join("actual_brightness")
    }
}

fn read(path: &Path) -> Option<String> {
    Some(fs::read_to_string(path).ok()?.trim().to_owned())
}

fn number(path: &Path) -> Option<u32> {
    read(path)?.parse().ok()
}

pub struct Brightness {
    shared: Rc<Shared>,
}

struct Shared {
    connection: DBusConnection,
    registration: Cell<Option<RegistrationId>>,
    backlight: Option<Backlight>,
    value: Cell<u32>,
    watch: Cell<Option<SourceId>>,
}

impl Brightness {
    pub fn new(connection: &DBusConnection) -> Result<Self, glib::Error> {
        let backlight = Backlight::find();
        let value = backlight
            .as_ref()
            .and_then(|backlight| number(&backlight.actual()))
            .unwrap_or(0);
        let shared = Rc::new(Shared {
            connection: connection.clone(),
            registration: Cell::default(),
            backlight,
            value: Cell::new(value),
            watch: Cell::default(),
        });
        let interface = bus::interface(INTROSPECTION, INTERFACE)?;
        let called = Rc::downgrade(&shared);
        let asked = Rc::downgrade(&shared);
        let registration = connection
            .register_object(PATH, &interface)
            .typed_method_call::<SetBrightness>()
            .invoke_and_return(move |_, _, SetBrightness(level)| {
                if let Some(shared) = called.upgrade() {
                    set(&shared, level);
                }
                Ok(None)
            })
            .property(move |_, _, _, _, name| {
                let shared = asked.upgrade();
                match name {
                    "Available" => shared.is_some_and(|shared| shared.backlight.is_some()),
                    _ => return shared.map_or(0.0, |shared| shared.level()).to_variant(),
                }
                .to_variant()
            })
            .build()?;
        shared.registration.set(Some(registration));
        shared.watch.set(watch(&shared));
        Ok(Self { shared })
    }
}

impl Drop for Brightness {
    fn drop(&mut self) {
        if let Some(watch) = self.shared.watch.take() {
            watch.remove();
        }
        if let Some(registration) = self.shared.registration.take() {
            let _ = self.shared.connection.unregister_object(registration);
        }
    }
}

impl Shared {
    fn level(&self) -> f64 {
        self.backlight.as_ref().map_or(0.0, |backlight| {
            f64::from(self.value.get()) / f64::from(backlight.max)
        })
    }

    fn refresh(&self) {
        let Some(value) = self.backlight.as_ref().and_then(|b| number(&b.actual())) else {
            return;
        };
        if self.value.replace(value) == value {
            return;
        }
        let changed = VariantDict::new(None);
        changed.insert_value("Brightness", &self.level().to_variant());
        bus::announce(&self.connection, PATH, INTERFACE, changed.end());
    }
}

fn watch(shared: &Rc<Shared>) -> Option<SourceId> {
    let mut file = File::open(shared.backlight.as_ref()?.actual()).ok()?;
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
                shared.refresh();
            }
            ControlFlow::Continue
        },
    ))
}

fn set(shared: &Rc<Shared>, level: f64) {
    let Some(backlight) = &shared.backlight else {
        return;
    };
    // Never quite off, which would leave the display black.
    let value = (level * f64::from(backlight.max))
        .round()
        .clamp(1.0, f64::from(backlight.max)) as u32;
    let parameters = ("backlight", backlight.name.as_str(), value).to_variant();
    let shared = Rc::downgrade(shared);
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
        match reply {
            Ok(_) => {
                if let Some(shared) = shared.upgrade() {
                    shared.refresh();
                }
            }
            Err(error) => {
                glib::g_warning!(LOG_DOMAIN, "logind did not set the brightness: {error}");
            }
        }
    });
}

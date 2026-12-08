//! What the apps of a session tell assistive technology of their views, read
//! over AT-SPI as such a technology reads it: for a test to find a view by
//! what it is and is called, wherever the layout puts it.

use std::{
    thread,
    time::{Duration, Instant},
};

use meridian_loop::bus::PROPERTIES;
use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    blocking::{Connection, connection},
    zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Type, Value},
};

use crate::{Bus, PATIENCE, wait_until};

const BUS: &str = "org.a11y.Bus";
const BUS_PATH: &str = "/org/a11y/bus";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
/// `ATSPI_COORD_TYPE_WINDOW`: apps cannot know where their windows are.
const IN_WINDOW: u32 = 1;
const CALL_PATIENCE: Duration = Duration::from_secs(2);

/// What a view is to assistive technology, as AT-SPI numbers its roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Role {
    Alert = 2,
    ComboBox = 11,
    Dialog = 16,
    MenuItem = 35,
    PageTab = 37,
    Panel = 39,
    PasswordText = 40,
    Button = 43,
    RadioButton = 44,
    RadioMenuItem = 45,
    Slider = 51,
    ToggleButton = 62,
    Entry = 79,
}

/// A view as its app tells of it: where it is in its window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub role: u32,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl View {
    fn is(&self, role: Role, name: &str) -> bool {
        self.role == role as u32 && self.name == name
    }

    fn holds(&self, other: &Self) -> bool {
        other.x >= self.x
            && other.y >= self.y
            && other.x + other.width <= self.x + self.width
            && other.y + other.height <= self.y + self.height
    }

    /// The middle of it, in its window.
    pub fn middle(&self) -> (i32, i32) {
        (self.x + self.width / 2, self.y + self.height / 2)
    }
}

/// The accessibility bus of a session, with its apps told that someone is
/// listening, as they send their trees only then.
pub struct Access {
    bus: Connection,
}

impl Access {
    pub(crate) fn connect(session_bus: &Bus) -> Self {
        let session = connect_with_timeout(session_bus.address());
        let mut address = None;
        wait_until("the accessibility bus", || {
            address = call::<String>(&session, BUS, BUS_PATH, BUS, "GetAddress", &());
            address.is_some()
        });
        let enabled = ("org.a11y.Status", "IsEnabled", Value::from(true));
        call::<()>(&session, BUS, BUS_PATH, PROPERTIES, "Set", &enabled)
            .expect("the accessibility bus turned on");
        let bus = connect_with_timeout(&address.expect("waited for"));
        Self { bus }
    }

    /// The views of the app called `application` with a place in its window.
    pub fn views(&self, application: &str) -> Vec<View> {
        let mut found = Vec::new();
        for (name, path) in self.children(REGISTRY, ROOT) {
            if self.name(&name, &path).as_deref() == Some(application) {
                for (name, path) in self.children(&name, &path) {
                    self.walk(&name, &path, &mut found);
                }
            }
        }
        found
    }

    /// Waits for the one view of `application` in `role` called `name`,
    /// failing the test while there are none or several.
    #[track_caller]
    pub fn view(&self, application: &str, role: Role, name: &str) -> View {
        self.view_within(application, &[], role, name)
    }

    /// As [`Access::view`], for the one lying within each of the views
    /// `within` names by role and name, as a button in one of several rows.
    #[track_caller]
    pub fn view_within(
        &self,
        application: &str,
        within: &[(Role, &str)],
        role: Role,
        name: &str,
    ) -> View {
        let mut found = self.wait_for(application, within, (role, name), |count| count == 1);
        found.remove(0)
    }

    /// Waits for the views of `application` in `role` called `name` lying
    /// within each of the views `within` names, top to bottom, failing the
    /// test while there are none.
    #[track_caller]
    pub fn views_within(
        &self,
        application: &str,
        within: &[(Role, &str)],
        role: Role,
        name: &str,
    ) -> Vec<View> {
        self.wait_for(application, within, (role, name), |count| count > 0)
    }

    #[track_caller]
    fn wait_for(
        &self,
        application: &str,
        within: &[(Role, &str)],
        (role, name): (Role, &str),
        enough: impl Fn(usize) -> bool,
    ) -> Vec<View> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let views = self.views(application);
            let inside = |view: &View| {
                within.iter().all(|&(role, name)| {
                    views
                        .iter()
                        .any(|outer| outer.is(role, name) && outer.holds(view))
                })
            };
            let mut matching: Vec<View> = views
                .iter()
                .filter(|view| view.is(role, name) && inside(view))
                .cloned()
                .collect();
            if enough(matching.len()) {
                matching.sort_by_key(|view| (view.y, view.x));
                return matching;
            }
            let called: Vec<&View> = views.iter().filter(|view| view.name == name).collect();
            assert!(
                Instant::now() < deadline,
                "{} {role:?} views called {name:?} within {within:?} in {application}; all \
                 called so: {called:?}",
                matching.len()
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn walk(&self, bus_name: &str, path: &str, found: &mut Vec<View>) {
        if let Some(view) = self.view_at(bus_name, path) {
            found.push(view);
        }
        for (name, path) in self.children(bus_name, path) {
            self.walk(&name, &path, found);
        }
    }

    fn view_at(&self, bus_name: &str, path: &str) -> Option<View> {
        let name = self.name(bus_name, path)?;
        let role: u32 = call(&self.bus, bus_name, path, ACCESSIBLE, "GetRole", &())?;
        let (x, y, width, height): (i32, i32, i32, i32) = call(
            &self.bus,
            bus_name,
            path,
            COMPONENT,
            "GetExtents",
            &(IN_WINDOW,),
        )?;
        Some(View {
            role,
            name,
            x,
            y,
            width,
            height,
        })
    }

    fn name(&self, bus_name: &str, path: &str) -> Option<String> {
        let name: OwnedValue = call(
            &self.bus,
            bus_name,
            path,
            PROPERTIES,
            "Get",
            &(ACCESSIBLE, "Name"),
        )?;
        String::try_from(name).ok()
    }

    fn children(&self, bus_name: &str, path: &str) -> Vec<(String, String)> {
        let children: Vec<(String, OwnedObjectPath)> =
            call(&self.bus, bus_name, path, ACCESSIBLE, "GetChildren", &()).unwrap_or_default();
        children
            .into_iter()
            .map(|(name, path)| (name, path.as_str().to_owned()))
            .collect()
    }
}

fn connect_with_timeout(address: &str) -> Connection {
    connection::Builder::address(address)
        .expect("a valid accessibility bus address")
        .method_timeout(CALL_PATIENCE)
        .build()
        .expect("a connection to the accessibility bus")
}

fn call<R: DeserializeOwned + Type>(
    bus: &Connection,
    name: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> Option<R> {
    bus.call_method(Some(name), path, Some(interface), method, body)
        .ok()?
        .body()
        .deserialize()
        .ok()
}

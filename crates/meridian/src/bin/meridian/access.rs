//! `meridian test ui` and `test activate`: what the apps of this session tell
//! assistive technology of their views, read as such a technology reads it,
//! over AT-SPI on the session's accessibility bus.

use std::{
    io::Write,
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};

use gio::{BusType, Cancellable, DBusCallFlags, DBusConnection, DBusConnectionFlags};
use glib::{Variant, prelude::*};
use serde_json::{Value, json};

use crate::{Client, msg};

const BUS: &str = "org.a11y.Bus";
const BUS_PATH: &str = "/org/a11y/bus";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
const ACTION: &str = "org.a11y.atspi.Action";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// `ATSPI_COORD_TYPE_WINDOW`: apps cannot know where their windows are.
const IN_WINDOW: u32 = 1;
const CALL_PATIENCE_MS: i32 = 2000;
const PATIENCE: Duration = Duration::from_secs(5);

const ROLES: [&str; 131] = [
    "invalid",
    "accelerator label",
    "alert",
    "animation",
    "arrow",
    "calendar",
    "canvas",
    "check box",
    "check menu item",
    "color chooser",
    "column header",
    "combo box",
    "date editor",
    "desktop icon",
    "desktop frame",
    "dial",
    "dialog",
    "directory pane",
    "drawing area",
    "file chooser",
    "filler",
    "focus traversable",
    "font chooser",
    "frame",
    "glass pane",
    "html container",
    "icon",
    "image",
    "internal frame",
    "label",
    "layered pane",
    "list",
    "list item",
    "menu",
    "menu bar",
    "menu item",
    "option pane",
    "page tab",
    "page tab list",
    "panel",
    "password text",
    "popup menu",
    "progress bar",
    "button",
    "radio button",
    "radio menu item",
    "root pane",
    "row header",
    "scroll bar",
    "scroll pane",
    "separator",
    "slider",
    "spin button",
    "split pane",
    "status bar",
    "table",
    "table cell",
    "table column header",
    "table row header",
    "tearoff menu item",
    "terminal",
    "text",
    "toggle button",
    "tool bar",
    "tool tip",
    "tree",
    "tree table",
    "unknown",
    "viewport",
    "window",
    "extended",
    "header",
    "footer",
    "paragraph",
    "ruler",
    "application",
    "autocomplete",
    "editbar",
    "embedded",
    "entry",
    "chart",
    "caption",
    "document frame",
    "heading",
    "page",
    "section",
    "redundant object",
    "form",
    "link",
    "input method window",
    "table row",
    "tree item",
    "document spreadsheet",
    "document presentation",
    "document text",
    "document web",
    "document email",
    "comment",
    "list box",
    "grouping",
    "image map",
    "notification",
    "info bar",
    "level bar",
    "title bar",
    "block quote",
    "audio",
    "video",
    "definition",
    "article",
    "landmark",
    "log",
    "marquee",
    "math",
    "rating",
    "timer",
    "static",
    "math fraction",
    "math root",
    "subscript",
    "superscript",
    "description list",
    "description term",
    "description value",
    "footnote",
    "content deletion",
    "content insertion",
    "mark",
    "suggestion",
    "push button menu",
    "switch",
];

#[derive(Debug, thiserror::Error)]
enum BusError {
    #[error("no session bus: {0}")]
    NoSession(glib::Error),
    #[error("no accessibility bus: {0}")]
    NoAccessibility(glib::Error),
    #[error("the accessibility bus stays off: {0}")]
    StaysOff(glib::Error),
}

struct Element {
    application: String,
    role: String,
    name: String,
    place: Option<(i32, i32, i32, i32)>,
    actions: Vec<String>,
    bus_name: String,
    path: String,
}

impl Element {
    fn to_json(&self) -> Value {
        let (x, y, width, height) = self.place.unwrap_or((0, 0, 0, 0));
        json!({
            "application": self.application,
            "role": self.role,
            "name": self.name,
            "x": x,
            "y": y,
            "width": width,
            "height": height,
            "actions": self.actions,
        })
    }
}

fn call(
    bus: &DBusConnection,
    name: &str,
    path: &str,
    interface: &str,
    method: &str,
    arguments: Option<&Variant>,
) -> Result<Variant, glib::Error> {
    bus.call_sync(
        Some(name),
        path,
        interface,
        method,
        arguments,
        None,
        DBusCallFlags::NONE,
        CALL_PATIENCE_MS,
        Cancellable::NONE,
    )
}

fn accessibility_bus() -> Result<DBusConnection, BusError> {
    let session =
        gio::bus_get_sync(BusType::Session, Cancellable::NONE).map_err(BusError::NoSession)?;
    let address = call(&session, BUS, BUS_PATH, BUS, "GetAddress", None)
        .map_err(BusError::NoAccessibility)?;
    let address = address.child_value(0);
    let enabled = ("org.a11y.Status", "IsEnabled", true.to_variant()).to_variant();
    call(&session, BUS, BUS_PATH, PROPERTIES, "Set", Some(&enabled)).map_err(BusError::StaysOff)?;
    DBusConnection::for_address_sync(
        address.str().unwrap_or_default(),
        DBusConnectionFlags::AUTHENTICATION_CLIENT | DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        Cancellable::NONE,
    )
    .map_err(BusError::NoAccessibility)
}

fn children(bus: &DBusConnection, name: &str, path: &str) -> Vec<(String, String)> {
    let Ok(reply) = call(bus, name, path, ACCESSIBLE, "GetChildren", None) else {
        return Vec::new();
    };
    reply
        .child_value(0)
        .iter()
        .filter_map(|child| {
            let name = child.child_value(0).str()?.to_owned();
            let path = child.child_value(1).str()?.to_owned();
            Some((name, path))
        })
        .collect()
}

fn title(bus: &DBusConnection, name: &str, path: &str) -> Option<String> {
    let asked = (ACCESSIBLE, "Name").to_variant();
    let title = call(bus, name, path, PROPERTIES, "Get", Some(&asked)).ok()?;
    title.child_value(0).as_variant()?.str().map(str::to_owned)
}

fn element(bus: &DBusConnection, application: &str, name: &str, path: &str) -> Option<Element> {
    let text = |variant: &Variant| variant.str().map(str::to_owned);
    let title = title(bus, name, path)?;
    let role = call(bus, name, path, ACCESSIBLE, "GetRole", None).ok()?;
    let role = role.child_value(0).get::<u32>().unwrap_or(0) as usize;
    let role = ROLES.get(role).copied().unwrap_or("unknown").to_owned();
    let interfaces = call(bus, name, path, ACCESSIBLE, "GetInterfaces", None).ok()?;
    let has = |interface: &str| {
        interfaces
            .child_value(0)
            .iter()
            .any(|one| one.str() == Some(interface))
    };
    let place = has(COMPONENT)
        .then(|| {
            let asked = (IN_WINDOW,).to_variant();
            let extents = call(bus, name, path, COMPONENT, "GetExtents", Some(&asked)).ok()?;
            extents.child_value(0).get::<(i32, i32, i32, i32)>()
        })
        .flatten();
    let actions = has(ACTION)
        .then(|| {
            let actions = call(bus, name, path, ACTION, "GetActions", None).ok()?;
            let names = actions.child_value(0);
            Some(
                names
                    .iter()
                    .filter_map(|action| text(&action.child_value(0)))
                    .collect(),
            )
        })
        .flatten()
        .unwrap_or_default();
    Some(Element {
        application: application.to_owned(),
        role,
        name: title,
        place,
        actions,
        bus_name: name.to_owned(),
        path: path.to_owned(),
    })
}

fn walk(
    bus: &DBusConnection,
    application: &str,
    (name, path): (&str, &str),
    found: &mut Vec<Element>,
) {
    if let Some(element) = element(bus, application, name, path) {
        found.push(element);
    }
    for (name, path) in children(bus, name, path) {
        walk(bus, application, (&name, &path), found);
    }
}

fn elements(bus: &DBusConnection, only: Option<&str>) -> Vec<Element> {
    let mut found = Vec::new();
    for (name, path) in children(bus, REGISTRY, ROOT) {
        let Some(application) = title(bus, &name, &path) else {
            continue;
        };
        if only.is_none_or(|only| only == application) {
            for (name, path) in children(bus, &name, &path) {
                walk(bus, &application, (&name, &path), &mut found);
            }
        }
    }
    found
}

fn wait_for_elements(
    bus: &DBusConnection,
    only: Option<&str>,
    enough: impl Fn(&[Element]) -> bool,
) -> Vec<Element> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let found = elements(bus, only);
        if enough(&found) || Instant::now() >= deadline {
            return found;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// `meridian test ui`: a line for each view, or a JSON answer.
pub fn list(client: &Client, only: Option<&str>) -> ExitCode {
    let bus = match accessibility_bus() {
        Ok(bus) => bus,
        Err(error) => return msg::refuse(client, "test", &error.to_string()),
    };
    // A window alone is what an app has before it sends its tree.
    let found = wait_for_elements(&bus, only, |found| found.len() > 1);
    if client.json {
        let elements: Vec<Value> = found.iter().map(Element::to_json).collect();
        return msg::answer(client, "test", &json!({ "ok": true, "elements": elements }));
    }
    let mut out = std::io::stdout().lock();
    for element in &found {
        let (x, y, width, height) = element.place.unwrap_or((0, 0, 0, 0));
        let line = writeln!(
            out,
            "{}\t{}\t{}\t{x},{y} {width}x{height}\t{}",
            element.application,
            element.role,
            element.name,
            element.actions.join(",")
        );
        if line.is_err() {
            break;
        }
    }
    ExitCode::SUCCESS
}

/// `meridian test activate`: the first action of the one view called `name`
/// that can be acted on.
pub fn activate(client: &Client, name: &str, only: Option<&str>) -> ExitCode {
    let bus = match accessibility_bus() {
        Ok(bus) => bus,
        Err(error) => return msg::refuse(client, "test", &error.to_string()),
    };
    let can_be_activated = |element: &&Element| element.name == name && !element.actions.is_empty();
    let found = wait_for_elements(&bus, only, |found| {
        found.iter().any(|e| can_be_activated(&e))
    });
    let matching: Vec<&Element> = found.iter().filter(can_be_activated).collect();
    let [element] = matching.as_slice() else {
        let count = matching.len();
        return msg::refuse(
            client,
            "test",
            &format!("{count} views called {name} can be activated, not one"),
        );
    };
    match call(
        &bus,
        &element.bus_name,
        &element.path,
        ACTION,
        "DoAction",
        Some(&(0_i32,).to_variant()),
    ) {
        Ok(done) if done.child_value(0).get() == Some(false) => {
            msg::refuse(client, "test", &format!("{name} refused its action"))
        }
        Ok(_) => msg::answer(client, "test", &json!({ "ok": true })),
        Err(error) => msg::refuse(
            client,
            "test",
            &format!("{name} was not activated: {error}"),
        ),
    }
}

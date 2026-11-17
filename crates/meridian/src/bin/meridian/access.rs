//! `meridian test ui` and `test activate`: what the apps of this session tell
//! assistive technology of their views, read as such a technology reads it,
//! over AT-SPI on the session's accessibility bus.

use std::{
    io::Write,
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use zbus::{
    blocking::{Connection, connection},
    zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Type},
};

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
const CALL_PATIENCE: Duration = Duration::from_secs(2);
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
    NoSession(zbus::Error),
    #[error("no accessibility bus: {0}")]
    NoAccessibility(zbus::Error),
    #[error("the accessibility bus stays off: {0}")]
    StaysOff(zbus::Error),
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

fn call<R: DeserializeOwned + Type>(
    bus: &Connection,
    name: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> zbus::Result<R> {
    bus.call_method(Some(name), path, Some(interface), method, body)?
        .body()
        .deserialize()
}

fn connect(builder: zbus::Result<connection::Builder<'_>>) -> zbus::Result<Connection> {
    builder?.method_timeout(CALL_PATIENCE).build()
}

fn accessibility_bus() -> Result<Connection, BusError> {
    let session = connect(connection::Builder::session()).map_err(BusError::NoSession)?;
    let address: String =
        call(&session, BUS, BUS_PATH, BUS, "GetAddress", &()).map_err(BusError::NoAccessibility)?;
    let enabled = (
        "org.a11y.Status",
        "IsEnabled",
        zbus::zvariant::Value::from(true),
    );
    call::<()>(&session, BUS, BUS_PATH, PROPERTIES, "Set", &enabled).map_err(BusError::StaysOff)?;
    connect(connection::Builder::address(address.as_str())).map_err(BusError::NoAccessibility)
}

fn children(bus: &Connection, name: &str, path: &str) -> Vec<(String, String)> {
    let children: Vec<(String, OwnedObjectPath)> =
        call(bus, name, path, ACCESSIBLE, "GetChildren", &()).unwrap_or_default();
    children
        .into_iter()
        .map(|(name, path)| (name, path.as_str().to_owned()))
        .collect()
}

fn title(bus: &Connection, name: &str, path: &str) -> Option<String> {
    let title: OwnedValue = call(bus, name, path, PROPERTIES, "Get", &(ACCESSIBLE, "Name")).ok()?;
    String::try_from(title).ok()
}

fn element(bus: &Connection, application: &str, name: &str, path: &str) -> Option<Element> {
    let title = title(bus, name, path)?;
    let role: u32 = call(bus, name, path, ACCESSIBLE, "GetRole", &()).ok()?;
    let role = ROLES
        .get(role as usize)
        .copied()
        .unwrap_or("unknown")
        .to_owned();
    let interfaces: Vec<String> = call(bus, name, path, ACCESSIBLE, "GetInterfaces", &()).ok()?;
    let has = |interface: &str| interfaces.iter().any(|one| one == interface);
    let place = has(COMPONENT)
        .then(|| call(bus, name, path, COMPONENT, "GetExtents", &(IN_WINDOW,)).ok())
        .flatten();
    let actions = has(ACTION)
        .then(|| {
            let actions: Vec<(String, String, String)> =
                call(bus, name, path, ACTION, "GetActions", &()).ok()?;
            Some(actions.into_iter().map(|(action, _, _)| action).collect())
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

fn walk(bus: &Connection, application: &str, (name, path): (&str, &str), found: &mut Vec<Element>) {
    if let Some(element) = element(bus, application, name, path) {
        found.push(element);
    }
    for (name, path) in children(bus, name, path) {
        walk(bus, application, (&name, &path), found);
    }
}

fn elements(bus: &Connection, only: Option<&str>) -> Vec<Element> {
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
    bus: &Connection,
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
    match call::<bool>(
        &bus,
        &element.bus_name,
        &element.path,
        ACTION,
        "DoAction",
        &(0_i32,),
    ) {
        Ok(false) => msg::refuse(client, "test", &format!("{name} refused its action")),
        Ok(_) => msg::answer(client, "test", &json!({ "ok": true })),
        Err(error) => msg::refuse(
            client,
            "test",
            &format!("{name} was not activated: {error}"),
        ),
    }
}

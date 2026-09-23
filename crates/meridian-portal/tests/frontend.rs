//! The real xdg-desktop-portal in front of the backend, finding it the way
//! an installed desktop does: through its .portal file and portals.conf.

mod support;

use std::{cell::RefCell, collections::HashMap, path::Path, rc::Rc};

use gio::{DBusCallFlags, DBusConnection, DBusSignalFlags, prelude::*};
use glib::{Variant, VariantDict};
use meridian_testing::{Client, wait_until};
use support::{OBJECT, Portal};

const FRONTEND: &str = "/usr/libexec/xdg-desktop-portal";
const PERMISSION_STORE: &str = "/usr/libexec/xdg-permission-store";
const DESKTOP: &str = "org.freedesktop.portal.Desktop";

struct Frontend {
    portal: Portal,
    _services: Vec<Client>,
}

impl Frontend {
    fn start() -> Option<Self> {
        if !Path::new(FRONTEND).exists() {
            eprintln!("skipped: {FRONTEND} is not installed");
            return None;
        }
        let portal = Portal::start();
        let session = &portal.session;
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
        let portals = session.directory().join("portals");
        let config = session.directory().join("config/xdg-desktop-portal");
        for directory in [&portals, &config] {
            std::fs::create_dir_all(directory).expect("a directory for the portal files");
        }
        std::fs::copy(
            data.join("meridian.portal"),
            portals.join("meridian.portal"),
        )
        .expect("the .portal file copied");
        std::fs::copy(
            data.join("meridian-portals.conf"),
            config.join("meridian-portals.conf"),
        )
        .expect("portals.conf copied");

        let mut services = Vec::new();
        if Path::new(PERMISSION_STORE).exists() {
            services.push(session.program(session.command(PERMISSION_STORE)));
        }
        let mut frontend = session.command(FRONTEND);
        frontend
            .env("XDG_DESKTOP_PORTAL_DIR", &portals)
            .env("XDG_CURRENT_DESKTOP", "meridian");
        services.push(session.program(frontend));
        wait_until("the frontend on the bus", || {
            session.session_bus().has_owner(&portal.connection, DESKTOP)
        });
        Some(Self {
            portal,
            _services: services,
        })
    }
}

fn call(
    connection: &DBusConnection,
    interface: &str,
    method: &str,
    parameters: &Variant,
) -> Variant {
    connection
        .call_sync(
            Some(DESKTOP),
            OBJECT,
            &format!("org.freedesktop.portal.{interface}"),
            method,
            Some(parameters),
            None,
            DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .unwrap_or_else(|error| panic!("{interface}.{method} fails: {error}"))
}

#[test]
fn settings_come_from_this_backend() {
    let Some(frontend) = Frontend::start() else {
        return;
    };
    let portal = &frontend.portal;
    portal.set("org.gnome.desktop.interface", "color-scheme", "prefer-dark");
    wait_until("the scheme read as dark through the frontend", || {
        call(
            &portal.connection,
            "Settings",
            "ReadOne",
            &("org.freedesktop.appearance", "color-scheme").to_variant(),
        )
        .child_value(0)
        .as_variant()
        .and_then(|value| value.get::<u32>())
            == Some(1)
    });
}

#[test]
fn a_screenshot_asks_in_this_backends_dialog() {
    let Some(frontend) = Frontend::start() else {
        return;
    };
    let portal = &frontend.portal;
    let context = glib::MainContext::new();
    let answer = Rc::new(RefCell::new(None));
    let answering = Rc::clone(&answer);
    let connection = portal.session.session_bus().connect();
    let sender = connection
        .unique_name()
        .expect("a unique name")
        .trim_start_matches(':')
        .replace('.', "_");
    let token = "screenshot";
    let request = format!("{OBJECT}/request/{sender}/{token}");
    let _subscription = context
        .with_thread_default(|| {
            connection.subscribe_to_signal(
                Some(DESKTOP),
                Some("org.freedesktop.portal.Request"),
                Some("Response"),
                Some(&request),
                None,
                DBusSignalFlags::NONE,
                move |signal| {
                    *answering.borrow_mut() =
                        signal.parameters.get::<(u32, HashMap<String, Variant>)>();
                },
            )
        })
        .expect("the context taken");
    let options = VariantDict::new(None);
    options.insert("handle_token", token);
    call(
        &connection,
        "Screenshot",
        "Screenshot",
        &Variant::tuple_from_iter(["".to_variant(), options.end()]),
    );

    portal.answer("Screenshot", &["Tab", "space"]);
    wait_until("the frontend's response", || {
        while context.iteration(false) {}
        answer.borrow().is_some()
    });
    let (response, results) = answer.take().expect("a response");
    assert_eq!(response, 0);
    let uri = results["uri"].get::<String>().expect("a uri");
    assert!(uri.starts_with("file://"), "{uri}");
}

//! The real xdg-desktop-portal in front of the backend, finding it the way
//! an installed desktop does: through its .portal file and portals.conf.

use crate::support;
use std::{cell::RefCell, collections::HashMap, path::Path, rc::Rc};

use gio::{DBusCallFlags, DBusConnection, DBusSignalFlags, prelude::*};
use glib::{Variant, VariantDict};
use meridian_testing::{Client, Service, wait_until};
use support::{OBJECT, Portal};

const FRONTEND: &str = "/usr/libexec/xdg-desktop-portal";
const PERMISSION_STORE: &str = "/usr/libexec/xdg-permission-store";
const DESKTOP: &str = "org.freedesktop.portal.Desktop";

struct Frontend {
    portal: Portal,
    _services: Vec<Client>,
    choosers: Vec<(&'static str, Service)>,
}

fn chooser_portal(name: &str) -> String {
    format!(
        "[portal]\nDBusName=org.example.stub.{name}\n\
         Interfaces=org.freedesktop.impl.portal.FileChooser;\n"
    )
}
const CHOOSER_XML: &str = r#"<node><interface name="org.freedesktop.impl.portal.FileChooser">
  <method name="OpenFile">
    <arg type="o" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="a{sv}" direction="in"/>
    <arg type="u" direction="out"/><arg type="a{sv}" direction="out"/>
  </method>
</interface></node>"#;
const CHOSEN: &str = "file:///home/stub/chosen.txt";

impl Frontend {
    fn start() -> Option<Self> {
        Self::start_with(&[])
    }

    fn start_with(installed: &[&'static str]) -> Option<Self> {
        if !Path::new(FRONTEND).exists() {
            eprintln!("skipped: {FRONTEND} is not installed");
            return None;
        }
        let portal = Portal::start();
        let session = &portal.session;
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
        // Where XDG_DESKTOP_PORTAL_DIR is set, the frontend looks for
        // portals.conf beside the .portal files, and nowhere else.
        let portals = session.directory().join("portals");
        std::fs::create_dir_all(&portals).expect("a directory for the portal files");
        std::fs::copy(
            data.join("meridian.portal"),
            portals.join("meridian.portal"),
        )
        .expect("the .portal file copied");
        std::fs::copy(
            data.join("meridian-portals.conf"),
            portals.join("meridian-portals.conf"),
        )
        .expect("portals.conf copied");
        for name in installed {
            std::fs::write(portals.join(format!("{name}.portal")), chooser_portal(name))
                .expect("the stand-in's .portal file written");
        }

        let choosers = installed
            .iter()
            .map(|&name| {
                let stand_in = Service::builder(&format!("org.example.stub.{name}"))
                    .object(OBJECT, CHOOSER_XML, |_| {
                        let results = VariantDict::new(None);
                        results.insert("uris", vec![CHOSEN]);
                        Ok(Some(Variant::tuple_from_iter([
                            0u32.to_variant(),
                            results.end(),
                        ])))
                    })
                    .start(portal.session.session_bus().address());
                (name, stand_in)
            })
            .collect();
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
            choosers,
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

fn choose_file(frontend: &Frontend) -> Result<(u32, HashMap<String, Variant>), glib::Error> {
    let connection = frontend.portal.session.session_bus().connect();
    let context = glib::MainContext::new();
    let answer = Rc::new(RefCell::new(None));
    let answering = Rc::clone(&answer);
    let sender = connection
        .unique_name()
        .expect("a unique name")
        .trim_start_matches(':')
        .replace('.', "_");
    let request = format!("{OBJECT}/request/{sender}/chooser");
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
    options.insert("handle_token", "chooser");
    connection.call_sync(
        Some(DESKTOP),
        OBJECT,
        "org.freedesktop.portal.FileChooser",
        "OpenFile",
        Some(&Variant::tuple_from_iter([
            "".to_variant(),
            "Open".to_variant(),
            options.end(),
        ])),
        None,
        DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    )?;
    wait_until("the frontend's response", || {
        while context.iteration(false) {}
        answer.borrow().is_some()
    });
    Ok(answer.take().expect("a response"))
}

#[test]
fn a_file_chooser_asked_for_goes_to_spiral_when_it_is_installed() {
    let Some(frontend) = Frontend::start_with(&["spiral"]) else {
        return;
    };
    let (response, results) = choose_file(&frontend).expect("the chooser opened");
    assert_eq!(response, 0);
    assert_eq!(
        results["uris"].get::<Vec<String>>().as_deref(),
        Some([CHOSEN.to_owned()].as_slice())
    );
    let chooser = &frontend.choosers[0].1;
    assert_eq!(chooser.calls_to("OpenFile").len(), 1);

    // The rest stays with this backend.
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
    assert_eq!(chooser.calls_to("OpenFile").len(), 1, "settings went to it");
}

#[test]
fn spiral_before_gtk_when_both_are_installed() {
    let Some(frontend) = Frontend::start_with(&["gtk", "spiral"]) else {
        return;
    };
    choose_file(&frontend).expect("the chooser opened");
    let heard = |name| {
        frontend
            .choosers
            .iter()
            .find(|(installed, _)| *installed == name)
            .map_or(0, |(_, stand_in)| stand_in.calls_to("OpenFile").len())
    };
    assert_eq!((heard("spiral"), heard("gtk")), (1, 0));
}

#[test]
fn without_spiral_installed_the_file_chooser_goes_to_gtk() {
    let Some(frontend) = Frontend::start_with(&["gtk"]) else {
        return;
    };
    choose_file(&frontend).expect("the chooser opened");
    assert_eq!(frontend.choosers[0].1.calls_to("OpenFile").len(), 1);
}

#[test]
fn a_stand_in_without_a_portal_file_is_not_reached() {
    let Some(frontend) = Frontend::start_with(&["gtk"]) else {
        return;
    };
    // Running on the bus under the name Spiral would have, but not
    // installed as far as the frontend knows.
    let not_installed = Service::builder("org.example.stub.spiral")
        .object(OBJECT, CHOOSER_XML, |_| Ok(None))
        .start(frontend.portal.session.session_bus().address());
    choose_file(&frontend).expect("the chooser opened");
    assert!(not_installed.calls_to("OpenFile").is_empty());
}

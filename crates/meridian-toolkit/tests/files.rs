use std::{path::Path, process::Stdio};

use glib::prelude::*;
use meridian_testing::{Service, Session, wait_until};
use meridian_toolkit::files::{self, Saving};

const AS_SAVER: &str = "MERIDIAN_TOOLKIT_SAVER";

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const CHOOSER_XML: &str = r#"<node><interface name="org.freedesktop.portal.FileChooser">
  <method name="SaveFile">
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/>
    <arg type="o" direction="out"/>
  </method>
</interface></node>"#;

#[test]
fn saver() {
    if std::env::var_os(AS_SAVER).is_none() {
        return;
    }
    let saved = crate::looping::on_loop(|| {
        crate::looping::block_on(files::save(Saving {
            title: "Save Log",
            name: "log.txt",
            folder: Some(Path::new("/var/tmp/logs")),
            filters: &[("Text", &["text/plain"])],
        }))
    })
    .unwrap();
    match saved.unwrap() {
        Some(path) => println!("saved {}", path.display()),
        None => println!("saved nowhere"),
    }
}

fn request(call: &meridian_testing::Call) -> (String, String) {
    let (_, _, options) = call
        .parameters
        .get::<(String, String, glib::VariantDict)>()
        .expect("a parent, a title and options");
    let token: String = options
        .lookup("handle_token")
        .ok()
        .flatten()
        .expect("a handle token");
    let sender = call.sender.clone().expect("a sender");
    let path = format!(
        "{PORTAL_PATH}/request/{}/{token}",
        sender.trim_start_matches(':').replace('.', "_")
    );
    (sender, path)
}

fn portal(session: &Session) -> Service {
    Service::builder(PORTAL)
        .object(PORTAL_PATH, CHOOSER_XML, |call| {
            let (_, path) = request(call);
            Ok(Some(
                (glib::variant::ObjectPath::try_from(path).expect("a request path"),).to_variant(),
            ))
        })
        .start(session.session_bus().address())
}

fn saved(response: u32, uris: &[&str]) -> (String, glib::VariantDict) {
    saved_after(response, uris, None)
}

fn answer(from: &Service, (sender, path): &(String, String), response: u32, uris: &[&str]) {
    let results = glib::VariantDict::new(None);
    results.insert(
        "uris",
        uris.iter().map(|uri| (*uri).to_owned()).collect::<Vec<_>>(),
    );
    from.connection()
        .emit_signal(
            Some(sender),
            path,
            "org.freedesktop.portal.Request",
            "Response",
            Some(&glib::Variant::tuple_from_iter([
                response.to_variant(),
                results.end(),
            ])),
        )
        .expect("the answer sent");
    from.connection()
        .flush_sync(gio::Cancellable::NONE)
        .expect("the answer flushed");
}

fn saved_after(
    response: u32,
    uris: &[&str],
    pretender: Option<&str>,
) -> (String, glib::VariantDict) {
    let session = Session::start();
    let portal = portal(&session);
    let saver = session
        .command(std::env::current_exe().expect("the test binary"))
        .env(AS_SAVER, "1")
        .args([
            "--exact",
            "files::saver",
            "--nocapture",
            "--test-threads",
            "1",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .expect("the saver started");
    wait_until("the chooser asked", || {
        !portal.calls_to("SaveFile").is_empty()
    });
    let call = portal.calls_to("SaveFile").remove(0);
    let (_, title, options) = call
        .parameters
        .get::<(String, String, glib::VariantDict)>()
        .expect("a parent, a title and options");
    assert_eq!(title, "Save Log");
    let request = request(&call);
    if let Some(name) = pretender {
        let pretender = Service::builder(name).start(session.session_bus().address());
        answer(&pretender, &request, 0, &["file:///var/tmp/pretended.txt"]);
    }
    answer(&portal, &request, response, uris);
    let output = saver.wait_with_output().expect("the saver's output");
    assert!(output.status.success());
    (
        String::from_utf8(output.stdout).expect("text printed"),
        options,
    )
}

#[test]
fn a_file_is_saved_where_the_chooser_says() {
    let (printed, options) = saved(0, &["file:///var/tmp/logs/today.txt"]);
    assert!(
        printed.contains("saved /var/tmp/logs/today.txt"),
        "{printed}"
    );
    let name: String = options.lookup("current_name").unwrap().unwrap();
    assert_eq!(name, "log.txt");
    let folder: Vec<u8> = options.lookup("current_folder").unwrap().unwrap();
    assert_eq!(folder, b"/var/tmp/logs\0");
}

#[test]
fn a_chooser_closed_saves_nowhere() {
    let (printed, _) = saved(1, &[]);
    assert!(printed.contains("saved nowhere"), "{printed}");
}

#[test]
fn only_the_portal_says_where_to_save() {
    let (printed, _) = saved_after(
        0,
        &["file:///var/tmp/logs/today.txt"],
        Some("org.example.Pretender"),
    );
    assert!(
        printed.contains("saved /var/tmp/logs/today.txt"),
        "{printed}"
    );
}

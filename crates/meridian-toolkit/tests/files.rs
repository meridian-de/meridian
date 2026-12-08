use std::{collections::HashMap, path::Path, process::Stdio};

use meridian_testing::{Reply, Service, Session, value, wait_until};
use meridian_toolkit::files::{self, Saving};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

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
    let (_, _, options): (String, String, HashMap<String, OwnedValue>) = call.args();
    let token = String::try_from(
        options
            .get("handle_token")
            .expect("a handle token")
            .try_clone()
            .expect("token value"),
    )
    .expect("string handle token");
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
            Ok(Reply::with((
                OwnedObjectPath::try_from(path).expect("a request path"),
            )))
        })
        .start(session.session_bus().address())
}

fn saved(response: u32, uris: &[&str]) -> (String, HashMap<String, OwnedValue>) {
    saved_after(response, uris, None)
}

fn answer(from: &Service, (sender, path): &(String, String), response: u32, uris: &[&str]) {
    let uris: Vec<String> = uris.iter().map(|uri| (*uri).to_owned()).collect();
    let results: HashMap<&str, OwnedValue> = HashMap::from([("uris", value(uris))]);
    from.connection()
        .emit_signal(
            Some(sender.as_str()),
            path.as_str(),
            "org.freedesktop.portal.Request",
            "Response",
            &(response, results),
        )
        .expect("the answer sent");
}

fn saved_after(
    response: u32,
    uris: &[&str],
    pretender: Option<&str>,
) -> (String, HashMap<String, OwnedValue>) {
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
    let (_, title, options): (String, String, HashMap<String, OwnedValue>) = call.args();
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
    let name = String::try_from(
        options
            .get("current_name")
            .expect("current_name option")
            .try_clone()
            .expect("name value"),
    )
    .expect("string current_name");
    assert_eq!(name, "log.txt");
    let folder = Vec::<u8>::try_from(
        options
            .get("current_folder")
            .expect("current_folder option")
            .try_clone()
            .expect("folder value"),
    )
    .expect("bytes current_folder");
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

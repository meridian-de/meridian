use std::{collections::HashMap, process::Stdio};

use meridian_testing::{Reply, Service, Session, wait_until};
use meridian_toolkit::wallpaper;
use zbus::zvariant::{OwnedFd, OwnedObjectPath, OwnedValue};

const AS_SETTER: &str = "MERIDIAN_TOOLKIT_WALLPAPER";

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const WALLPAPER_XML: &str = r#"<node><interface name="org.freedesktop.portal.Wallpaper">
  <method name="SetWallpaperFile">
    <arg type="s" direction="in"/><arg type="h" direction="in"/><arg type="a{sv}" direction="in"/>
    <arg type="o" direction="out"/>
  </method>
</interface></node>"#;

#[test]
fn setter() {
    let Some(picture) = std::env::var_os(AS_SETTER) else {
        return;
    };
    let picture = std::path::PathBuf::from(picture);
    let set = crate::looping::on_loop(move || {
        crate::looping::block_on(async move { wallpaper::set(&picture).await })
    })
    .unwrap();
    match set {
        Ok(shown) => println!("shown {shown}"),
        Err(error) => println!("failed: {error}"),
    }
}

fn request(call: &meridian_testing::Call) -> (String, String) {
    let (_, _, options): (String, OwnedFd, HashMap<String, OwnedValue>) = call.args();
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

fn set(response: u32) -> (String, HashMap<String, OwnedValue>) {
    let session = Session::start();
    let portal = Service::builder(PORTAL)
        .object(PORTAL_PATH, WALLPAPER_XML, |call| {
            let (_, path) = request(call);
            Ok(Reply::with((
                OwnedObjectPath::try_from(path).expect("a request path"),
            )))
        })
        .start(session.session_bus().address());
    let picture = session.directory().join("holiday.png");
    std::fs::write(&picture, b"a picture").expect("the picture written");
    let setter = session
        .command(std::env::current_exe().expect("the test binary"))
        .env(AS_SETTER, &picture)
        .args([
            "--exact",
            "wallpaper::setter",
            "--nocapture",
            "--test-threads",
            "1",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .expect("the setter started");
    wait_until("the portal asked", || {
        !portal.calls_to("SetWallpaperFile").is_empty()
    });
    let call = portal.calls_to("SetWallpaperFile").remove(0);
    let (_, _, options): (String, OwnedFd, HashMap<String, OwnedValue>) = call.args();
    let (sender, path) = request(&call);
    let empty_results: HashMap<&str, OwnedValue> = HashMap::new();
    portal
        .connection()
        .emit_signal(
            Some(sender.as_str()),
            path.as_str(),
            "org.freedesktop.portal.Request",
            "Response",
            &(response, empty_results),
        )
        .expect("the answer sent");
    let output = setter.wait_with_output().expect("the setter's output");
    assert!(output.status.success());
    (
        String::from_utf8(output.stdout).expect("text printed"),
        options,
    )
}

#[test]
fn a_picture_is_shown_as_the_wallpaper_once_the_portal_says_so() {
    let (printed, options) = set(0);
    assert!(printed.contains("shown true"), "{printed}");
    let preview = bool::try_from(
        options
            .get("show-preview")
            .expect("show-preview option")
            .try_clone()
            .expect("preview value"),
    )
    .expect("bool show-preview");
    assert!(!preview, "asked for at a press, so shown at once");
    let on = String::try_from(
        options
            .get("set-on")
            .expect("set-on option")
            .try_clone()
            .expect("set-on value"),
    )
    .expect("string set-on");
    assert_eq!(on, "background");
}

#[test]
fn a_wallpaper_declined_is_not_shown_and_a_failure_is_an_error() {
    let (printed, _) = set(1);
    assert!(printed.contains("shown false"), "{printed}");
    let (printed, _) = set(2);
    assert!(printed.contains("failed: "), "{printed}");
}

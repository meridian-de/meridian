use std::process::Stdio;

use glib::prelude::*;
use meridian_testing::{Service, Session, wait_until};
use meridian_toolkit::wallpaper;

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
    let options = call.parameters.child_value(2);
    let token: String = glib::VariantDict::new(Some(&options))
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

fn set(response: u32) -> (String, glib::VariantDict) {
    let session = Session::start();
    let portal = Service::builder(PORTAL)
        .object(PORTAL_PATH, WALLPAPER_XML, |call| {
            let (_, path) = request(call);
            Ok(Some(
                (glib::variant::ObjectPath::try_from(path).expect("a request path"),).to_variant(),
            ))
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
    let options = glib::VariantDict::new(Some(&call.parameters.child_value(2)));
    let (sender, path) = request(&call);
    portal
        .connection()
        .emit_signal(
            Some(&sender),
            &path,
            "org.freedesktop.portal.Request",
            "Response",
            Some(&glib::Variant::tuple_from_iter([
                response.to_variant(),
                glib::VariantDict::new(None).end(),
            ])),
        )
        .expect("the answer sent");
    portal
        .connection()
        .flush_sync(gio::Cancellable::NONE)
        .expect("the answer flushed");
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
    let preview: bool = options.lookup("show-preview").unwrap().unwrap();
    assert!(!preview, "asked for at a press, so shown at once");
    let on: String = options.lookup("set-on").unwrap().unwrap();
    assert_eq!(on, "background");
}

#[test]
fn a_wallpaper_declined_is_not_shown_and_a_failure_is_an_error() {
    let (printed, _) = set(1);
    assert!(printed.contains("shown false"), "{printed}");
    let (printed, _) = set(2);
    assert!(printed.contains("failed: "), "{printed}");
}

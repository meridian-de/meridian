//! X11 apps, run by xwayland-satellite once the first connects.

use meridian_testing::Session;

#[test]
fn an_x11_app_opens_a_window_of_its_own() {
    let session = Session::builder().x11().start();
    let _gears = session.client(session.command("glxgears"));
    let window = session.compositor().wait_window("glxgears");
    assert!(window.width > 0 && window.height > 0);
}

#[test]
fn a_session_without_x11_names_no_display() {
    let session = Session::start();
    assert_eq!(session.compositor().x11_display(), None);
    assert!(
        !session
            .environment()
            .iter()
            .any(|(name, _)| *name == "DISPLAY")
    );
}

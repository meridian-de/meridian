//! X11 apps, run by xwayland-satellite once the first connects.

use meridian_testing::{Copier, Session, Window, wait_until};

#[test]
fn an_x11_app_opens_a_window_of_its_own() {
    let session = Session::builder().x11().start();
    let _gears = session.client(session.command("glxgears"));
    let window = session.compositor().wait_window("glxgears");
    assert!(window.width > 0 && window.height > 0);
}

#[test]
fn what_is_copied_is_on_the_x11_clipboard_with_no_x11_window_in_front() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    let _gears = session.client(session.command("glxgears"));
    compositor.wait_window("glxgears");
    let _window = Window::open(compositor, "wayland");
    wait_until("the Wayland window in front", || {
        compositor
            .windows()
            .iter()
            .any(|window| window.title == "wayland" && window.focused)
    });
    let copier = Copier::new(compositor);
    copier.copy("copied on Wayland");
    wait_until("the text on the X11 clipboard", || {
        // An owner that never answers would keep it waiting for good.
        let mut paste = session.command("timeout");
        paste.args(["3", "xclip", "-o", "-selection", "clipboard"]);
        paste
            .output()
            .is_ok_and(|pasted| pasted.stdout == b"copied on Wayland")
    });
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

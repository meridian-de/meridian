//! X11 apps, run by xwayland-satellite once the first connects.

use std::{fs, path::Path};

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

#[test]
fn the_x11_app_in_front_keeps_most_of_the_graphics_memory() {
    let session = Session::builder().x11().cgroups().start();
    let tree = session.directory().join("cgroups");
    let uid = rustix::process::getuid().as_raw();
    let apps = format!("user.slice/user-{uid}.slice/user@{uid}.service/app.slice");
    let put_in = |pid: u32, unit: &str| {
        let cgroup = tree.join("cgroup").join(&apps).join(unit);
        fs::create_dir_all(&cgroup).unwrap();
        fs::write(cgroup.join("dmem.low"), "").unwrap();
        let process = tree.join("proc").join(pid.to_string());
        fs::create_dir_all(&process).unwrap();
        fs::write(process.join("cgroup"), format!("0::/{apps}/{unit}\n")).unwrap();
    };
    let kept = |unit: &str| {
        let cgroup = tree.join("cgroup").join(&apps).join(unit);
        fs::read_to_string(Path::new(&cgroup).join("dmem.low")).unwrap()
    };
    put_in(std::process::id(), "app-wayland.scope");
    let compositor = session.compositor();
    let _window = Window::open(compositor, "wayland");
    wait_until("memory kept for the Wayland app", || {
        kept("app-wayland.scope") == "drm/card/vram0 900"
    });

    // Its window comes through the satellite's connection, as every X11
    // app's does.
    let gears = session.client(session.command("glxgears"));
    put_in(gears.id(), "app-gears.scope");
    compositor.wait_window("glxgears");
    wait_until("memory kept for the X11 app instead", || {
        kept("app-gears.scope") == "drm/card/vram0 900"
            && kept("app-wayland.scope") == "drm/card/vram0 0"
    });
}

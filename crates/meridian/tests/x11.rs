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

const BACKGROUND: [u8; 3] = [0xD0, 0xD0, 0xD0];

fn x11_window(session: &Session, title: &'static str, argb: bool, frameless: bool) {
    use x11rb::{
        connection::Connection,
        protocol::{Event, xproto::*},
        wrapper::ConnectionExt as _,
    };
    let display = session
        .environment()
        .into_iter()
        .find(|(name, _)| *name == "DISPLAY")
        .map(|(_, display)| display)
        .expect("an X11 display");
    std::thread::spawn(move || {
        let (connection, screen) = x11rb::connect(Some(&display)).expect("the X11 display");
        let screen = connection.setup().roots[screen].clone();
        let (width, height) = (240u16, 160u16);
        let (depth, visual) = if argb {
            let visual = screen
                .allowed_depths
                .iter()
                .find(|allowed| allowed.depth == 32)
                .and_then(|allowed| allowed.visuals.first())
                .expect("a visual with alpha")
                .visual_id;
            (32, visual)
        } else {
            (screen.root_depth, screen.root_visual)
        };
        let colormap = connection.generate_id().unwrap();
        connection
            .create_colormap(ColormapAlloc::NONE, colormap, screen.root, visual)
            .unwrap();
        let window = connection.generate_id().unwrap();
        connection
            .create_window(
                depth,
                window,
                screen.root,
                0,
                0,
                width,
                height,
                0,
                WindowClass::INPUT_OUTPUT,
                visual,
                &CreateWindowAux::new()
                    .background_pixel(0)
                    .border_pixel(0)
                    .colormap(colormap)
                    .event_mask(EventMask::EXPOSURE),
            )
            .unwrap();
        connection
            .change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                title.as_bytes(),
            )
            .unwrap();
        if frameless {
            let motif = connection
                .intern_atom(false, b"_MOTIF_WM_HINTS")
                .unwrap()
                .reply()
                .unwrap()
                .atom;
            // Decorations named in the flags, and none of them.
            connection
                .change_property32(PropMode::REPLACE, window, motif, motif, &[2, 0, 0, 0, 0])
                .unwrap();
        }
        let gc = connection.generate_id().unwrap();
        connection
            .create_gc(gc, window, &CreateGCAux::new())
            .unwrap();
        connection.map_window(window).unwrap();
        connection.flush().unwrap();
        // Blue, opaque, as 32 bit pixels in the server's byte order.
        let pixels: Vec<u8> =
            [0xC0u8, 0x60, 0x30, 0xFF].repeat(usize::from(width) * usize::from(height));
        loop {
            if let Ok(Event::Expose(_)) = connection.wait_for_event() {
                connection
                    .put_image(
                        ImageFormat::Z_PIXMAP,
                        window,
                        gc,
                        width,
                        height,
                        0,
                        0,
                        0,
                        depth,
                        &pixels,
                    )
                    .unwrap();
                connection.flush().unwrap();
            }
        }
    });
}

fn close(color: [u8; 3], expected: [u8; 3]) -> bool {
    color
        .iter()
        .zip(expected)
        .all(|(&channel, expected)| channel.abs_diff(expected) <= 6)
}

#[test]
fn a_frameless_x11_window_with_clear_pixels_is_left_bare() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    x11_window(&session, "launcher", true, true);
    let window = compositor.wait_window("launcher");
    compositor.settle();
    let shot = compositor.screenshot();
    let blue = [0x30, 0x60, 0xC0];
    let corner = shot.pixel(window.x, window.y);
    assert!(close(corner, blue), "a corner rounded: {corner:?}");
    let beside = shot.pixel(window.x + window.width + 4, window.y + window.height / 2);
    assert!(close(beside, BACKGROUND), "a shadow: {beside:?}");
}

#[test]
fn a_frameless_x11_window_without_clear_pixels_keeps_its_shadow() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    x11_window(&session, "client", false, true);
    let window = compositor.wait_window("client");
    compositor.settle();
    let shot = compositor.screenshot();
    let beside = shot.pixel(window.x + window.width + 4, window.y + window.height / 2);
    assert!(!close(beside, BACKGROUND), "no shadow: {beside:?}");
}

#[test]
fn a_rule_gives_a_window_left_bare_its_shadow_back() {
    let session = Session::builder()
        .x11()
        .setting(
            "org/meridian/behaviour",
            "window-rules",
            "[{'title': <'launcher'>, 'shadow': <true>}]",
        )
        .start();
    let compositor = session.compositor();
    x11_window(&session, "launcher", true, true);
    let window = compositor.wait_window("launcher");
    compositor.settle();
    let shot = compositor.screenshot();
    let beside = shot.pixel(window.x + window.width + 4, window.y + window.height / 2);
    assert!(!close(beside, BACKGROUND), "no shadow: {beside:?}");
}

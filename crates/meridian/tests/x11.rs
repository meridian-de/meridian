//! X11 apps, run by xwayland-satellite once the first connects.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{fs, path::Path};

mod support;

use meridian_testing::{Copier, Session, Window, wait_until};
use support::toplevels::{Dock, Told};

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

#[derive(Default)]
struct X11Window {
    title: &'static str,
    argb: bool,
    frameless: bool,
    class: Option<&'static str>,
    icon: Option<u32>,
}

impl X11Window {
    fn open(self, session: &Session) {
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
            let (depth, visual) = if self.argb {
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
                    self.title.as_bytes(),
                )
                .unwrap();
            self.describe(&connection, window);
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

    fn describe(&self, connection: &x11rb::rust_connection::RustConnection, window: u32) {
        use x11rb::{
            protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode},
            wrapper::ConnectionExt as _,
        };
        let atom = |name: &str| {
            connection
                .intern_atom(false, name.as_bytes())
                .unwrap()
                .reply()
                .unwrap()
                .atom
        };
        if self.frameless {
            let motif = atom("_MOTIF_WM_HINTS");
            // Decorations named in the flags, and none of them.
            connection
                .change_property32(PropMode::REPLACE, window, motif, motif, &[2, 0, 0, 0, 0])
                .unwrap();
        }
        if let Some(class) = self.class {
            let instance_and_class = format!("{class}\0{class}\0");
            connection
                .change_property8(
                    PropMode::REPLACE,
                    window,
                    AtomEnum::WM_CLASS,
                    AtomEnum::STRING,
                    instance_and_class.as_bytes(),
                )
                .unwrap();
        }
        if let Some(color) = self.icon {
            let mut icon = vec![16, 16];
            icon.extend(std::iter::repeat_n(0xFF00_0000 | color, 16 * 16));
            connection
                .change_property32(
                    PropMode::REPLACE,
                    window,
                    atom("_NET_WM_ICON"),
                    AtomEnum::CARDINAL,
                    &icon,
                )
                .unwrap();
        }
    }
}

fn close(color: [u8; 3], expected: [u8; 3]) -> bool {
    color
        .iter()
        .zip(expected)
        .all(|(&channel, expected)| channel.abs_diff(expected) <= 6)
}

#[test]
fn a_frameless_x11_window_with_clear_pixels_gets_shadow_and_corners() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    X11Window {
        title: "client",
        argb: true,
        frameless: true,
        ..X11Window::default()
    }
    .open(&session);
    let window = compositor.wait_window("client");
    compositor.settle();
    let shot = compositor.screenshot();
    let blue = [0x30, 0x60, 0xC0];
    let corner = shot.pixel(window.x, window.y);
    assert!(!close(corner, blue), "a corner square: {corner:?}");
    let beside = shot.pixel(window.x + window.width + 4, window.y + window.height / 2);
    assert!(!close(beside, BACKGROUND), "no shadow: {beside:?}");
}

#[test]
fn a_frameless_x11_window_without_clear_pixels_keeps_its_shadow() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    X11Window {
        title: "client",
        frameless: true,
        ..X11Window::default()
    }
    .open(&session);
    let window = compositor.wait_window("client");
    compositor.settle();
    let shot = compositor.screenshot();
    let beside = shot.pixel(window.x + window.width + 4, window.y + window.height / 2);
    assert!(!close(beside, BACKGROUND), "no shadow: {beside:?}");
}

#[test]
fn a_rule_leaves_a_launcher_with_clear_edges_bare() {
    let session = Session::builder()
        .x11()
        .setting(
            "org/meridian/behaviour",
            "window-rules",
            "[{'title': <'launcher'>, 'shadow': <false>}]",
        )
        .start();
    let compositor = session.compositor();
    X11Window {
        title: "launcher",
        argb: true,
        frameless: true,
        ..X11Window::default()
    }
    .open(&session);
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
fn an_x11_window_opens_at_its_own_size_not_the_last_of_its_class() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    let terminal = |columns: &str| {
        let mut command = session.command("xterm");
        command.args(["-geometry", columns]);
        session.client(command)
    };
    let first = terminal("80x24");
    let window = compositor.wait_window("xterm");
    compositor.resize_window(window.id, 900, 600);
    wait_until("the first resized", || {
        compositor.window(window.id).width == 900
    });
    compositor.close(window.id);
    drop(first);
    wait_until("the first gone", || compositor.windows().is_empty());

    let _second = terminal("20x5");
    let window = compositor.wait_window("xterm");
    compositor.settle();
    let window = compositor.window(window.id);
    assert!(
        window.width < 400 && window.height < 300,
        "{}x{}",
        window.width,
        window.height
    );
}

#[test]
fn the_dock_is_given_the_icon_an_x11_program_set() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    let dock = Dock::new(compositor.connect());
    X11Window {
        title: "game",
        class: Some("game.exe"),
        icon: Some(0x30_C060),
        ..X11Window::default()
    }
    .open(&session);
    compositor.wait_window("game");
    dock.heard().wait_for("the program's icon", |told| {
        matches!(told, Told::Icon { image: Some(picture), .. } if picture.middle == 0xFF30_C060)
    });
}

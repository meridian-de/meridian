//! X11 apps, through the Xwayland Meridian runs.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use crate::support;
use std::{
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use meridian_config::groups;
use meridian_testing::{Copier, Session, Window, wait_until};
use support::{
    clipboard::{Controller, Held},
    displays::{self, Ask, Outcome},
    toplevels::{Dock, Listed, Told, list},
    xauth,
};

#[test]
fn an_x11_app_opens_a_window_of_its_own() {
    let session = Session::builder().x11().start();
    let _gears = session.client(session.command("glxgears"));
    let window = session.compositor().wait_window("glxgears");
    assert!(window.width > 0 && window.height > 0);
}

#[test]
fn an_x11_title_ends_at_a_nul_byte() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    let listing = list(compositor.connect());
    X11Window {
        title: "cut\0off",
        ..X11Window::default()
    }
    .open(&session);
    listing.heard().wait_for(
        "the window listed",
        |heard| matches!(heard, Listed::Toplevel { title, .. } if title == "cut"),
    );
    assert!(
        compositor
            .windows()
            .iter()
            .any(|window| window.title == "cut")
    );
}

/// X11 apps read what Wayland apps copied only while an X11 window is in
/// front, so that one behind cannot read the clipboard unseen.
#[test]
fn x11_apps_read_what_is_copied_only_with_an_x11_window_in_front() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    X11Window {
        title: "x11",
        ..X11Window::default()
    }
    .open(&session);
    let x11 = compositor.wait_window("x11");
    let _window = Window::open(compositor, "wayland");
    wait_until("the Wayland window in front", || {
        compositor
            .windows()
            .iter()
            .any(|window| window.title == "wayland" && window.focused)
    });
    let copier = Copier::new(compositor);
    copier.copy("copied on Wayland");
    let paste = || x11_tool(&session, "xclip", &["-o", "-selection", "clipboard"]);
    wait_until("the clipboard held for X11 apps", || {
        x11_clipboard_held(&session)
    });
    assert_eq!(paste(), "");
    compositor.focus(x11.id);
    wait_until("the text on the X11 clipboard", || {
        paste() == "copied on Wayland"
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
fn the_x11_display_lets_in_only_those_holding_its_cookie() {
    use std::os::unix::fs::PermissionsExt;
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    let display = compositor.x11_display().unwrap();
    let authority = compositor.x11_authority().unwrap();
    assert_eq!(
        fs::metadata(authority).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let refused = xauth::connect(display, None);
    assert!(refused.is_err(), "let in with no cookie");
    let wrong = xauth::connect(display, Some(vec![0; 16]));
    assert!(wrong.is_err(), "let in with a wrong cookie");
    assert!(xauth::connect(display, Some(xauth::cookie(authority))).is_ok());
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

    // Its window's surface is Xwayland's, as every X11 app's is.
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
    menu_at: Option<(i16, i16)>,
    keys: Option<Arc<AtomicUsize>>,
    size: Option<(u16, u16)>,
    states: &'static [&'static str],
}

impl X11Window {
    fn open(self, session: &Session) {
        use x11rb::{
            connection::Connection,
            protocol::{Event, xproto::*},
            wrapper::ConnectionExt as _,
        };
        let compositor = session.compositor();
        let display = compositor.x11_display().expect("an X11 display").to_owned();
        let authority = compositor.x11_authority().expect("a cookie").to_owned();
        std::thread::spawn(move || {
            let (connection, screen) = (xauth::connect_with(&display, &authority), 0);
            let screen = connection.setup().roots[screen].clone();
            let (width, height) = self.size.unwrap_or((240, 160));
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
            let (x, y) = self.menu_at.unwrap_or_default();
            connection
                .create_window(
                    depth,
                    window,
                    screen.root,
                    x,
                    y,
                    width,
                    height,
                    0,
                    WindowClass::INPUT_OUTPUT,
                    visual,
                    &CreateWindowAux::new()
                        .background_pixel(0)
                        .border_pixel(0)
                        .colormap(colormap)
                        .override_redirect(u32::from(self.menu_at.is_some()))
                        .event_mask(EventMask::EXPOSURE | EventMask::KEY_PRESS),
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
            // Until its connection is gone, as when its window is closed.
            while let Ok(event) = connection.wait_for_event() {
                if let (Event::KeyPress(_), Some(keys)) = (&event, &self.keys) {
                    keys.fetch_add(1, Ordering::Relaxed);
                }
                if let Event::Expose(_) = event {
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
        if !self.states.is_empty() {
            let states: Vec<u32> = self.states.iter().map(|name| atom(name)).collect();
            connection
                .change_property32(
                    PropMode::REPLACE,
                    window,
                    atom("_NET_WM_STATE"),
                    AtomEnum::ATOM,
                    &states,
                )
                .unwrap();
        }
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
fn keys_typed_reach_the_x11_window_in_front() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    let open = |title| {
        let keys = Arc::new(AtomicUsize::new(0));
        X11Window {
            title,
            keys: Some(Arc::clone(&keys)),
            ..X11Window::default()
        }
        .open(&session);
        (compositor.wait_window(title), keys)
    };
    let (first, first_keys) = open("first");
    let (second, second_keys) = open("second");
    for (window, keys, other) in [
        (&first, &first_keys, &second_keys),
        (&second, &second_keys, &first_keys),
        (&first, &first_keys, &second_keys),
    ] {
        compositor.focus(window.id);
        compositor.settle();
        let (had, other_had) = (keys.load(Ordering::Relaxed), other.load(Ordering::Relaxed));
        compositor.type_text("x");
        wait_until("the key in the window in front", || {
            keys.load(Ordering::Relaxed) > had
        });
        assert_eq!(
            other.load(Ordering::Relaxed),
            other_had,
            "a key went behind"
        );
    }
}

#[test]
fn an_x11_menu_shows_where_it_put_itself() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    let _window = Window::open(compositor, "wayland");
    compositor.wait_window("wayland");
    X11Window {
        title: "menu",
        menu_at: Some((300, 200)),
        ..X11Window::default()
    }
    .open(&session);
    let blue = [0x30, 0x60, 0xC0];
    wait_until("the menu drawn", || {
        close(compositor.screenshot().pixel(300 + 120, 200 + 80), blue)
    });
    assert!(
        compositor
            .windows()
            .iter()
            .all(|window| window.title != "menu"),
        "a menu made a window"
    );
}

#[test]
fn x11_apps_draw_at_the_scale_of_the_display() {
    use x11rb::connection::Connection;
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    let output = compositor.outputs().remove(0);
    let ask = Ask {
        scale: Some(2.0),
        ..Ask::default()
    };
    let outcome = displays::configure(compositor.connect(), &output.name, &ask, false);
    assert_eq!(outcome, Outcome::Succeeded);
    wait_until("the scale taken", || {
        compositor.output(&output.name).width == output.width / 2
    });
    X11Window {
        title: "scaled",
        frameless: true,
        ..X11Window::default()
    }
    .open(&session);
    let window = compositor.wait_window("scaled");
    compositor.settle();
    // Shown pixel for pixel: half as large in the layout.
    let window = compositor.window(window.id);
    assert_eq!((window.width, window.height), (120, 80));
    let (connection, screen) = x11_connection(&session);
    let root = &connection.setup().roots[screen];
    assert_eq!(i32::from(root.width_in_pixels), output.width);
}

#[test]
fn the_x11_screen_spans_every_display_at_the_scale_of_its_pixels() {
    use x11rb::connection::Connection;
    let session = Session::builder().x11().outputs(2).size(800, 600).start();
    let compositor = session.compositor();
    let mut outputs = compositor.outputs();
    outputs.sort_by_key(|output| output.x);
    let ask = Ask {
        scale: Some(2.0),
        ..Ask::default()
    };
    let outcome = displays::configure(compositor.connect(), &outputs[1].name, &ask, false);
    assert_eq!(outcome, Outcome::Succeeded);
    wait_until("the scale taken", || {
        compositor.output(&outputs[1].name).width == 400
    });
    // In the server's pixels, half the layout's: the left display 1600
    // wide, the right one 800 wide right of it.
    wait_until("the screen spanning both", || {
        let (connection, screen) = x11_connection(&session);
        connection.setup().roots[screen].width_in_pixels == 2400
    });
}

#[test]
fn an_x11_window_shown_fullscreen_opens_fullscreen() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    X11Window {
        title: "game",
        states: &["_NET_WM_STATE_FULLSCREEN"],
        ..X11Window::default()
    }
    .open(&session);
    let window = compositor.wait_window("game");
    compositor.settle();
    let window = compositor.window(window.id);
    let output = compositor.outputs().remove(0);
    assert!(window.fullscreen, "not fullscreen");
    assert_eq!(
        (window.x, window.y, window.width, window.height),
        (output.x, output.y, output.width, output.height)
    );
}

#[test]
fn an_x11_window_shown_maximized_opens_maximized() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    X11Window {
        title: "editor",
        states: &[
            "_NET_WM_STATE_MAXIMIZED_VERT",
            "_NET_WM_STATE_MAXIMIZED_HORZ",
        ],
        ..X11Window::default()
    }
    .open(&session);
    let window = compositor.wait_window("editor");
    compositor.settle();
    assert!(compositor.window(window.id).maximized, "not maximized");
}

#[test]
fn an_x11_window_placed_by_itself_over_a_display_is_a_fullscreen_window() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    let output = compositor.outputs().remove(0);
    let size = (
        u16::try_from(output.width).unwrap(),
        u16::try_from(output.height).unwrap(),
    );
    let keys = Arc::new(AtomicUsize::new(0));
    X11Window {
        title: "game",
        menu_at: Some((0, 0)),
        size: Some(size),
        keys: Some(Arc::clone(&keys)),
        ..X11Window::default()
    }
    .open(&session);
    let window = compositor.wait_window("game");
    compositor.focus(window.id);
    compositor.settle();
    assert!(compositor.window(window.id).fullscreen, "not fullscreen");
    compositor.type_text("x");
    wait_until("the key in the game", || keys.load(Ordering::Relaxed) > 0);
}

#[test]
fn an_x11_window_is_of_its_app_s_process() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    X11Window {
        title: "client",
        ..X11Window::default()
    }
    .open(&session);
    let window = compositor.wait_window("client");
    // Asked of the X11 server once the window opened, as it names none itself.
    wait_until("the X11 window's process, not Xwayland's", || {
        u32::try_from(compositor.window(window.id).pid).ok() == Some(std::process::id())
    });
}

#[test]
fn an_x11_window_that_draws_no_frame_gets_a_titlebar() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    X11Window {
        title: "client",
        ..X11Window::default()
    }
    .open(&session);
    let window = compositor.wait_window("client");
    compositor.settle();
    let window = compositor.window(window.id);
    assert_eq!(window.width, 240);
    assert!(window.height > 160, "no titlebar: {}", window.height);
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
        .config::<groups::WindowRules>(|kept| {
            kept.rules = vec![groups::WindowRule {
                title: "launcher".to_owned(),
                shadow: Some(false),
                ..groups::WindowRule::default()
            }];
        })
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

fn x11_connection(session: &Session) -> (x11rb::rust_connection::RustConnection, usize) {
    let compositor = session.compositor();
    let display = compositor.x11_display().expect("an X11 display");
    let authority = compositor.x11_authority().expect("a cookie");
    (xauth::connect_with(display, authority), 0)
}

fn x11_clipboard_held(session: &Session) -> bool {
    use x11rb::protocol::xproto::ConnectionExt as _;
    let (connection, _) = x11_connection(session);
    let clipboard = connection
        .intern_atom(false, b"CLIPBOARD")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    connection
        .get_selection_owner(clipboard)
        .unwrap()
        .reply()
        .unwrap()
        .owner
        != x11rb::NONE
}

fn x11_window_in_front(session: &Session) {
    X11Window {
        title: "in front",
        ..X11Window::default()
    }
    .open(session);
    let compositor = session.compositor();
    compositor.wait_window("in front");
    wait_until("the X11 window in front", || {
        compositor
            .windows()
            .iter()
            .any(|window| window.title == "in front" && window.focused)
    });
}

fn x11_tool(session: &Session, tool: &str, args: &[&str]) -> String {
    let mut command = session.command("timeout");
    command.arg("5").arg(tool).args(args);
    let output = command.output().unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Text of `length` bytes, its letters cycling so that a chunk out of place
/// shows.
fn long_text(length: usize) -> String {
    (b'a'..=b'z').cycle().take(length).map(char::from).collect()
}

fn copy_on_x11(session: &Session, text: &str) {
    use std::io::Write;
    let mut copy = session.command("xclip");
    copy.args(["-i", "-selection", "clipboard"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null());
    let mut copying = copy.spawn().unwrap();
    copying
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    // It goes on serving the selection in a child of its own.
    copying.wait().unwrap();
}

#[test]
fn what_an_x11_app_copies_reaches_wayland_apps() {
    let session = Session::builder().x11().start();
    let reader = Controller::new(session.compositor().connect());
    copy_on_x11(&session, "copied on X11");
    reader.heard().wait_for("the text copied on X11", |held| {
        *held == Held::Clipboard(Some("copied on X11".to_owned()))
    });
}

#[test]
fn what_a_wayland_app_copied_leaves_the_x11_clipboard_when_it_quits() {
    let session = Session::builder().x11().start();
    x11_window_in_front(&session);
    let copier = Copier::new(session.compositor());
    copier.copy("copied on Wayland");
    let targets = || {
        x11_tool(
            &session,
            "xclip",
            &["-o", "-selection", "clipboard", "-t", "TARGETS"],
        )
    };
    wait_until("the text offered to X11 apps", || {
        targets().contains("UTF8_STRING")
    });
    drop(copier);
    wait_until("nothing offered to X11 apps", || targets().is_empty());
}

fn xwayland(session: &Session) -> Option<String> {
    let display = session
        .compositor()
        .x11_display()
        .unwrap()
        .trim_start_matches(':');
    let socket = format!("/tmp/.X11-unix/X{display}");
    let unix = fs::read_to_string("/proc/net/unix").unwrap();
    let inodes: Vec<String> = unix
        .lines()
        .filter(|line| line.ends_with(&socket))
        .filter_map(|line| line.split_whitespace().nth(6).map(str::to_owned))
        .collect();
    let holds_socket = |pid: &str| {
        fs::read_dir(format!("/proc/{pid}/fd")).is_ok_and(|fds| {
            fds.flatten().any(|fd| {
                fs::read_link(fd.path()).is_ok_and(|link| {
                    inodes
                        .iter()
                        .any(|inode| link.to_string_lossy() == format!("socket:[{inode}]"))
                })
            })
        })
    };
    fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .find(|pid| {
            fs::read_to_string(format!("/proc/{pid}/comm"))
                .is_ok_and(|comm| comm.trim() == "Xwayland")
                && holds_socket(pid)
        })
}

fn kill_xwayland(session: &Session) {
    let xwayland = xwayland(session).expect("the session's Xwayland");
    let pid = rustix::process::Pid::from_raw(xwayland.parse().unwrap()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
}

#[test]
fn xwayland_starts_with_the_first_x11_client() {
    let session = Session::builder().x11().start();
    assert_eq!(xwayland(&session), None);
    let _gears = session.client(session.command("glxgears"));
    session.compositor().wait_window("glxgears");
    assert!(xwayland(&session).is_some());
}

#[test]
fn xwayland_ends_after_its_last_client_and_starts_again_for_the_next() {
    let session = Session::builder().x11().start();
    let gears = session.client(session.command("glxgears"));
    session.compositor().wait_window("glxgears");
    drop(gears);
    wait_until("Xwayland ended", || xwayland(&session).is_none());
    let _gears = session.client(session.command("glxgears"));
    session.compositor().wait_window("glxgears");
}

#[test]
fn what_x11_apps_copied_goes_when_xwayland_ends() {
    let session = Session::builder().x11().start();
    let reader = Controller::new(session.compositor().connect());
    copy_on_x11(&session, "copied on X11");
    reader.heard().wait_for("the text copied on X11", |held| {
        *held == Held::Clipboard(Some("copied on X11".to_owned()))
    });
    let mark = reader.heard().mark();
    kill_xwayland(&session);
    reader
        .heard()
        .wait_since(mark, "the clipboard emptied", |held| {
            *held == Held::Clipboard(None)
        });
}

#[test]
fn a_large_copy_crosses_from_x11_in_chunks() {
    let session = Session::builder().x11().start();
    let reader = Controller::new(session.compositor().connect());
    // Larger than one request takes, so the owner hands it in chunks.
    let text = long_text(3 << 20);
    copy_on_x11(&session, &text);
    reader.heard().wait_for("the large text whole", |held| {
        *held == Held::Clipboard(Some(text.clone()))
    });
}

type Put = (u32, u32);

fn hold_x11_clipboard(
    session: &Session,
    texts: std::sync::mpsc::Receiver<Vec<u8>>,
    put: std::sync::mpsc::Sender<Put>,
) {
    use x11rb::{
        connection::Connection,
        protocol::{Event, xproto::*},
        wrapper::ConnectionExt as _,
    };
    /// Far below the smallest request an X server takes.
    const APPENDED: usize = 128 * 1024;
    let compositor = session.compositor();
    let display = compositor.x11_display().expect("an X11 display").to_owned();
    let authority = compositor.x11_authority().expect("a cookie").to_owned();
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let connection = xauth::connect_with(&display, &authority);
        let root = connection.setup().roots[0].root;
        let atom = |name: &[u8]| {
            connection
                .intern_atom(false, name)
                .unwrap()
                .reply()
                .unwrap()
                .atom
        };
        let (clipboard, targets, utf8) =
            (atom(b"CLIPBOARD"), atom(b"TARGETS"), atom(b"UTF8_STRING"));
        let window = connection.generate_id().unwrap();
        connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new(),
            )
            .unwrap();
        connection
            .set_selection_owner(window, clipboard, x11rb::CURRENT_TIME)
            .unwrap();
        connection.flush().unwrap();
        held_tx.send(()).unwrap();
        while let Ok(event) = connection.wait_for_event() {
            let Event::SelectionRequest(request) = event else {
                continue;
            };
            let property = if request.target == targets {
                connection
                    .change_property32(
                        PropMode::REPLACE,
                        request.requestor,
                        request.property,
                        AtomEnum::ATOM,
                        &[targets, utf8],
                    )
                    .unwrap();
                request.property
            } else if request.target == utf8 {
                let Ok(text) = texts.recv() else {
                    return;
                };
                for (index, piece) in text.chunks(APPENDED).enumerate() {
                    let mode = if index == 0 {
                        PropMode::REPLACE
                    } else {
                        PropMode::APPEND
                    };
                    connection
                        .change_property8(mode, request.requestor, request.property, utf8, piece)
                        .unwrap();
                }
                request.property
            } else {
                x11rb::NONE
            };
            let notify = SelectionNotifyEvent {
                response_type: SELECTION_NOTIFY_EVENT,
                sequence: 0,
                time: request.time,
                requestor: request.requestor,
                selection: request.selection,
                target: request.target,
                property,
            };
            connection
                .send_event(false, request.requestor, EventMask::NO_EVENT, notify)
                .unwrap();
            connection.flush().unwrap();
            if request.target == utf8 {
                let _ = put.send((request.requestor, property));
            }
        }
    });
    held_rx.recv().expect("the X11 clipboard held");
}

#[test]
fn a_selection_put_whole_is_read_a_piece_at_a_time() {
    use std::io::Read;
    const PIECE: usize = 64 * 1024;
    let session = Session::builder().x11().start();
    let reader = Controller::new(session.compositor().connect());
    let old = long_text(4 << 20);
    let new = old.to_uppercase();
    let (texts, texts_rx) = std::sync::mpsc::channel();
    let (put_tx, put) = std::sync::mpsc::channel();
    texts.send(old.clone().into_bytes()).unwrap();
    hold_x11_clipboard(&session, texts_rx, put_tx);
    reader
        .heard()
        .wait_for("the text put whole on X11", |held| {
            *held == Held::Clipboard(Some(old.clone()))
        });
    put.recv().unwrap();
    let mut read = std::fs::File::from(reader.ask_again(1).pop().unwrap());
    rustix::pipe::fcntl_setpipe_size(&read, PIECE).unwrap();
    texts.send(old.clone().into_bytes()).unwrap();
    let (requestor, property) = put.recv().unwrap();
    wait_until("the reader's pipe full", || {
        rustix::io::ioctl_fionread(&read).unwrap() == PIECE as u64
    });
    {
        use x11rb::{protocol::xproto::*, wrapper::ConnectionExt as _};
        let (connection, _) = x11_connection(&session);
        let utf8 = connection
            .intern_atom(false, b"UTF8_STRING")
            .unwrap()
            .reply()
            .unwrap()
            .atom;
        connection
            .change_property8(
                PropMode::REPLACE,
                requestor,
                property,
                utf8,
                &new.as_bytes()[..PIECE],
            )
            .unwrap();
        for piece in new.as_bytes()[PIECE..].chunks(128 * 1024) {
            connection
                .change_property8(PropMode::APPEND, requestor, property, utf8, piece)
                .unwrap();
        }
        connection.sync().unwrap();
    }
    let mut taken = Vec::new();
    read.read_to_end(&mut taken).unwrap();
    assert_eq!(taken.len(), old.len());
    let kept = taken
        .iter()
        .zip(old.as_bytes())
        .take_while(|(taken, old)| taken == old)
        .count();
    assert!(
        kept % PIECE == 0 && (PIECE..=2 * PIECE).contains(&kept),
        "{kept} bytes read before the property changed"
    );
    assert_eq!(taken[kept..], new.as_bytes()[kept..]);
}

#[test]
fn pastes_from_x11_never_read_are_held_no_more_than_64() {
    let session = Session::builder().x11().start();
    let reader = Controller::new(session.compositor().connect());
    // Larger than a pipe takes, so a read never read stays open.
    let text = long_text(1 << 20);
    copy_on_x11(&session, &text);
    reader.heard().wait_for("the text copied on X11", |held| {
        *held == Held::Clipboard(Some(text.clone()))
    });
    let held = reader.ask_again(64);
    let refused = reader.ask_again(1).pop().unwrap();
    let mut taken = 0;
    wait_until("the paste past 64 refused", || {
        let (now, ended) = read_now(&refused);
        taken += now;
        ended
    });
    assert_eq!(taken, 0);
    assert!(held.iter().all(|read| !read_now(read).1));
}

fn read_now(read: &std::os::fd::OwnedFd) -> (usize, bool) {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut taken = 0;
    let mut chunk = vec![0; 1 << 16];
    loop {
        let mut ready = [PollFd::new(read, PollFlags::IN)];
        if poll(&mut ready, Some(&Timespec::default())).unwrap() == 0 {
            return (taken, false);
        }
        match rustix::io::read(read, &mut chunk).unwrap() {
            0 => return (taken, true),
            count => taken += count,
        }
    }
}

#[test]
fn x11_reads_of_a_wayland_copy_never_taken_are_held_no_more_than_64() {
    use x11rb::{
        connection::Connection as _,
        protocol::{
            Event,
            xproto::{ConnectionExt as _, CreateWindowAux, WindowClass},
        },
    };
    let session = Session::builder().x11().start();
    x11_window_in_front(&session);
    let copier = Copier::new(session.compositor());
    // More than one chunk, so each is handed in chunks that wait for the
    // requestor, and less than the chunk and a pipe hold.
    copier.copy(&long_text(100 << 10));
    wait_until("the text offered to X11 apps", || {
        x11_clipboard_held(&session)
    });
    let (connection, screen) = x11_connection(&session);
    let root = connection.setup().roots[screen].root;
    let atom = |name: &[u8]| {
        let reply = connection.intern_atom(false, name).unwrap().reply();
        reply.unwrap().atom
    };
    let (clipboard, utf8, property) = (atom(b"CLIPBOARD"), atom(b"UTF8_STRING"), atom(b"PASTE"));
    let windows: Vec<u32> = (0..65)
        .map(|_| {
            let window = connection.generate_id().unwrap();
            let aux = CreateWindowAux::new();
            connection
                .create_window(
                    0,
                    window,
                    root,
                    0,
                    0,
                    1,
                    1,
                    0,
                    WindowClass::INPUT_ONLY,
                    0,
                    &aux,
                )
                .unwrap();
            connection
                .convert_selection(window, clipboard, utf8, property, x11rb::CURRENT_TIME)
                .unwrap();
            window
        })
        .collect();
    connection.flush().unwrap();
    let mut answered = std::collections::HashMap::new();
    wait_until("every request answered", || {
        while let Some(event) = connection.poll_for_event().unwrap() {
            if let Event::SelectionNotify(notify) = event {
                answered.insert(notify.requestor, notify.property);
            }
        }
        answered.len() == windows.len()
    });
    assert_eq!(answered[&windows[64]], x11rb::NONE);
    assert!(
        windows[..64]
            .iter()
            .all(|window| answered[window] == property)
    );
}

#[test]
fn a_large_copy_crosses_to_x11_in_chunks() {
    let session = Session::builder().x11().start();
    x11_window_in_front(&session);
    let compositor = session.compositor();
    let copier = Copier::new(compositor);
    let text = long_text(1 << 20);
    copier.copy(&text);
    wait_until("the large text on the X11 clipboard", || {
        x11_tool(&session, "xclip", &["-o", "-selection", "clipboard"]) == text
    });
}

fn wait_selection_notify(
    connection: &x11rb::rust_connection::RustConnection,
    requestor: u32,
    expected_property: u32,
) {
    use x11rb::{connection::Connection as _, protocol::Event};
    let mut got = None;
    wait_until("selection notify", || {
        while let Some(event) = connection.poll_for_event().expect("poll x11 events") {
            if let Event::SelectionNotify(notify) = event
                && notify.requestor == requestor
                && notify.property == expected_property
            {
                got = Some(notify.property);
            }
        }
        got.is_some()
    });
}

fn start_incr_request(
    session: &Session,
    class: x11rb::protocol::xproto::WindowClass,
) -> (
    Copier,
    x11rb::rust_connection::RustConnection,
    u32,
    (u32, u32, u32),
) {
    use x11rb::{
        connection::Connection as _,
        protocol::xproto::{ConnectionExt as _, CreateWindowAux, EventMask},
    };
    x11_window_in_front(session);
    let copier = Copier::new(session.compositor());
    copier.copy(&long_text(100 << 10));
    wait_until("the text offered to X11 apps", || {
        x11_clipboard_held(session)
    });
    let (connection, screen) = x11_connection(session);
    let root = connection.setup().roots[screen].root;
    let atom = |name: &[u8]| {
        connection
            .intern_atom(false, name)
            .expect("intern atom")
            .reply()
            .expect("intern atom reply")
            .atom
    };
    let (clipboard, utf8, paste) = (atom(b"CLIPBOARD"), atom(b"UTF8_STRING"), atom(b"PASTE"));
    let window = connection.generate_id().expect("window id");
    connection
        .create_window(
            0,
            window,
            root,
            0,
            0,
            10,
            10,
            0,
            class,
            0,
            &CreateWindowAux::new(),
        )
        .expect("create requestor window");
    connection.flush().expect("flush create");
    if class == x11rb::protocol::xproto::WindowClass::INPUT_OUTPUT {
        wait_until("WM selects client events on managed window", || {
            let mask = connection
                .get_window_attributes(window)
                .expect("get_window_attributes")
                .reply()
                .expect("attributes reply")
                .all_event_masks;
            mask.contains(EventMask::FOCUS_CHANGE)
        });
    }
    connection
        .convert_selection(window, clipboard, utf8, paste, x11rb::CURRENT_TIME)
        .expect("convert_selection");
    connection.flush().expect("flush convert_selection");
    wait_selection_notify(&connection, window, paste);
    (copier, connection, window, (clipboard, utf8, paste))
}

#[test]
fn chunked_selection_preserves_managed_window_focus_event_mask() {
    use x11rb::protocol::xproto::{ConnectionExt as _, EventMask, WindowClass};
    let session = Session::builder().x11().start();
    let (_copier, connection, window, _) = start_incr_request(&session, WindowClass::INPUT_OUTPUT);
    let mask = connection
        .get_window_attributes(window)
        .expect("get_window_attributes")
        .reply()
        .expect("attributes reply")
        .all_event_masks;
    assert!(
        mask.contains(EventMask::FOCUS_CHANGE | EventMask::PROPERTY_CHANGE),
        "INCR transfer stripped managed client event mask: {mask:?}"
    );
}

#[test]
fn evicting_a_chunked_selection_restores_the_requestor_event_mask() {
    use x11rb::{
        connection::Connection as _,
        protocol::xproto::{ConnectionExt as _, EventMask, WindowClass},
    };
    let session = Session::builder().x11().start();
    let (copier, connection, window, (clipboard, utf8, _paste)) =
        start_incr_request(&session, WindowClass::INPUT_ONLY);
    let during = connection
        .get_window_attributes(window)
        .expect("get_window_attributes")
        .reply()
        .expect("attributes reply")
        .all_event_masks;
    assert!(
        during.contains(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
        "expected INCR mask during chunked transfer, got {during:?}"
    );

    let paste_small = connection
        .intern_atom(false, b"PASTE_SMALL")
        .expect("intern PASTE_SMALL")
        .reply()
        .expect("PASTE_SMALL reply")
        .atom;
    copier.copy("small");
    session.compositor().settle();
    connection
        .convert_selection(window, clipboard, utf8, paste_small, x11rb::CURRENT_TIME)
        .expect("convert_selection small");
    connection.flush().expect("flush small convert_selection");
    wait_selection_notify(&connection, window, paste_small);

    wait_until(
        "unmanaged requestor event mask restored to NO_EVENT",
        || {
            connection
                .get_window_attributes(window)
                .expect("get_window_attributes")
                .reply()
                .expect("attributes reply")
                .all_event_masks
                == EventMask::NO_EVENT
        },
    );
}

#[test]
fn an_x11_window_takes_the_title_its_app_gives_it() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    X11Window {
        title: "before",
        ..X11Window::default()
    }
    .open(&session);
    let window = compositor.wait_window("before");
    x11_tool(
        &session,
        "xdotool",
        &[
            "search",
            "--name",
            "^before$",
            "set_window",
            "--name",
            "after",
        ],
    );
    wait_until("the new title", || {
        compositor.window(window.id).title == "after"
    });
}

#[test]
fn an_x11_window_without_a_close_protocol_is_closed_with_its_app() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    X11Window {
        title: "doomed",
        ..X11Window::default()
    }
    .open(&session);
    let window = compositor.wait_window("doomed");
    compositor.close(window.id);
    wait_until("the window gone", || {
        compositor
            .windows()
            .iter()
            .all(|shown| shown.id != window.id)
    });
}

#[test]
fn an_x11_app_reads_text_no_key_gives_in_the_keymap_typed_in() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    let typed = session.directory().join("typed");
    let mut terminal = session.command("xterm");
    terminal.args(["-T", "terminal", "-e", "sh", "-c"]);
    terminal.arg(format!("stty raw -echo; exec cat > {}", typed.display()));
    let _terminal = session.client(terminal);
    compositor.wait_window("terminal");
    compositor.settle();
    wait_until("the terminal to read", || typed.exists());
    // Straight after one another, as no X11 client has read the first by then.
    compositor.type_text("ö✓");
    compositor.type_text("дö");
    let read = || std::fs::read_to_string(&typed).unwrap_or_default();
    wait_until("the text", || read().chars().count() == 4);
    assert_eq!(read(), "ö✓дö");
    // The keys of the session's layout come back with the next of them.
    compositor.type_text("q");
    wait_until("the key", || read().ends_with('q'));
    assert_eq!(read(), "ö✓дöq");
}

#[test]
fn an_x11_app_asked_to_close_its_window_does() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    let mut terminal = session.command("xterm");
    terminal.args(["-T", "terminal"]);
    let _terminal = session.client(terminal);
    let window = compositor.wait_window("terminal");
    compositor.close(window.id);
    wait_until("the terminal gone", || {
        compositor
            .windows()
            .iter()
            .all(|shown| shown.id != window.id)
    });
}

#[test]
fn an_x11_app_maximizes_its_window_and_back() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    X11Window {
        title: "growing",
        ..X11Window::default()
    }
    .open(&session);
    let window = compositor.wait_window("growing");
    for (change, maximized) in [("add", true), ("remove", false)] {
        let states = format!("{change},maximized_vert,maximized_horz");
        x11_tool(&session, "wmctrl", &["-r", "growing", "-b", &states]);
        wait_until("the window as its app asked", || {
            compositor.window(window.id).maximized == maximized
        });
    }
}

#[test]
fn an_x11_app_minimizes_its_window() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    X11Window {
        title: "shy",
        ..X11Window::default()
    }
    .open(&session);
    let window = compositor.wait_window("shy");
    x11_tool(
        &session,
        "xdotool",
        &["search", "--name", "^shy$", "windowminimize"],
    );
    wait_until("the window minimized", || {
        compositor.window(window.id).minimized
    });
}

#[test]
fn an_x11_window_asking_for_the_focus_asks_for_attention() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    X11Window {
        title: "eager",
        ..X11Window::default()
    }
    .open(&session);
    let window = compositor.wait_window("eager");
    let _wayland = Window::open(compositor, "wayland");
    wait_until("the Wayland window in front", || {
        compositor
            .windows()
            .iter()
            .any(|shown| shown.title == "wayland" && shown.focused)
    });
    x11_tool(&session, "wmctrl", &["-a", "eager"]);
    wait_until("the X11 window asking for attention", || {
        compositor.window(window.id).attention
    });
    assert!(!compositor.window(window.id).focused, "it took the focus");
}

#[test]
fn x11_apps_find_the_window_manager_and_its_windows() {
    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    X11Window {
        title: "listed",
        ..X11Window::default()
    }
    .open(&session);
    compositor.wait_window("listed");
    assert!(
        x11_tool(&session, "wmctrl", &["-m"]).contains("Name: Meridian"),
        "no window manager named"
    );
    wait_until("the window listed", || {
        x11_tool(&session, "wmctrl", &["-l"])
            .lines()
            .any(|line| line.ends_with(" listed"))
    });
}

fn set_x11_name_and_transient(
    connection: &x11rb::rust_connection::RustConnection,
    window: u32,
    title: &str,
    transient_for: Option<u32>,
) {
    use x11rb::{
        protocol::xproto::{AtomEnum, PropMode},
        wrapper::ConnectionExt as _,
    };
    if let Some(parent) = transient_for {
        connection
            .change_property32(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_TRANSIENT_FOR,
                AtomEnum::WINDOW,
                &[parent],
            )
            .expect("set transient_for");
    }
    connection
        .change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            title.as_bytes(),
        )
        .expect("set title");
}

fn create_modal_x11_window(
    connection: &x11rb::rust_connection::RustConnection,
    screen: &x11rb::protocol::xproto::Screen,
    title: &str,
    transient_for: Option<u32>,
) -> u32 {
    use x11rb::{connection::Connection as _, protocol::xproto::*, wrapper::ConnectionExt as _};
    let atom = |name: &str| {
        connection
            .intern_atom(false, name.as_bytes())
            .expect("intern atom")
            .reply()
            .expect("atom reply")
            .atom
    };
    let window = connection.generate_id().expect("window id");
    connection
        .create_window(
            screen.root_depth,
            window,
            screen.root,
            0,
            0,
            240,
            160,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new().background_pixel(0),
        )
        .expect("create window");
    let modal = atom("_NET_WM_STATE_MODAL");
    connection
        .change_property32(
            PropMode::REPLACE,
            window,
            atom("_NET_WM_STATE"),
            AtomEnum::ATOM,
            &[modal],
        )
        .expect("set modal");
    set_x11_name_and_transient(connection, window, title, transient_for);
    connection.map_window(window).expect("map window");
    connection.flush().expect("flush");
    window
}

#[test]
fn x11_transient_for_cycles_are_rejected_and_overview_opens() {
    use meridian::control::{Request, Switch};
    use x11rb::connection::Connection as _;

    let session = Session::builder().x11().start();
    let compositor = session.compositor();
    let display = compositor.x11_display().expect("an X11 display").to_owned();
    let authority = compositor.x11_authority().expect("a cookie").to_owned();
    let connection = xauth::connect_with(&display, &authority);
    let screen = connection.setup().roots[0].clone();

    let first_xid = create_modal_x11_window(&connection, &screen, "modal-first", None);
    let first = compositor.wait_window("modal-first");
    let second_xid = create_modal_x11_window(&connection, &screen, "modal-second", Some(first_xid));
    let second = compositor.wait_window("modal-second");
    wait_until("valid transient parent set", || {
        compositor.window(second.id).parent == first.id.0
    });

    for (target, marker) in [
        (first_xid, "modal-first-self"),
        (second_xid, "modal-first-cycle"),
    ] {
        set_x11_name_and_transient(&connection, first_xid, marker, Some(target));
        connection.flush().expect("flush");
        wait_until("transient property processed", || {
            compositor.window(first.id).title == marker
        });
        assert_eq!(
            compositor.window(first.id).parent,
            0,
            "cyclic WM_TRANSIENT_FOR was accepted ({marker})"
        );
    }

    compositor.request(Request::Overview(Some(Switch::On)));
    assert!(compositor.overview_shown());
    compositor.request(Request::Overview(Some(Switch::Off)));
    assert!(!compositor.overview_shown());
}

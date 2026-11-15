//! A window opened by a program run from a terminal takes the terminal's
//! place while the setting is on, and gives it back as it closes.

use crate::support;
use std::{
    os::unix::net::{UnixListener, UnixStream},
    path::Path,
    process::{Child, Command, Stdio},
};

use meridian::WindowId;
use tempfile::TempDir;

use support::{Session, Solid, close_to, frame, wait_until};

const TERMINAL: &str = "org.example.Terminal";
const PROGRAM: &str = "org.example.Program";
const SOCKET: &str = "SWALLOWING_TEST_SOCKET";
const RED: [u8; 3] = [0xCC, 0x00, 0x00];
const GREEN: [u8; 3] = [0x00, 0xCC, 0x00];

fn data_directories() -> TempDir {
    let directory = tempfile::tempdir().expect("a directory");
    let applications = directory.path().join("applications");
    std::fs::create_dir(&applications).expect("the applications directory");
    std::fs::write(
        applications.join(format!("{TERMINAL}.desktop")),
        "[Desktop Entry]\nType=Application\nName=Terminal\nExec=true\n\
         Categories=System;TerminalEmulator;\n",
    )
    .expect("the terminal's entry");
    directory
}

fn session(data: &Path, change: impl FnOnce(&mut meridian::Config)) -> Session {
    Session::configured(|config| {
        config
            .environment
            .push(("XDG_DATA_DIRS".into(), data.as_os_str().to_owned()));
        config.desktop.behaviour.swallow_terminals = true;
        change(config);
    })
}

struct Program(Child);

impl Program {
    fn start(session: &Session, data: &Path) -> Self {
        let socket = data.join("program");
        let listener = UnixListener::bind(&socket).expect("a socket for the program");
        let child = Command::new(std::env::current_exe().expect("this binary"))
            .args(["--exact", "swallowing::program", "--ignored"])
            .env(SOCKET, &socket)
            .stdout(Stdio::null())
            .spawn()
            .expect("the program runs");
        let (stream, _) = listener.accept().expect("the program connects");
        session.add_client(stream);
        Self(child)
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "the program the tests run from the terminal"]
fn program() {
    let Some(socket) = std::env::var_os(SOCKET) else {
        return;
    };
    let stream = UnixStream::connect(socket).expect("connected");
    let _running = Solid::new(PROGRAM, 0x00CC00).size(200, 150).run(stream);
    loop {
        std::thread::park();
    }
}

fn color_at(session: &Session, (x, y): (i32, i32)) -> [u8; 3] {
    session.screenshot().pixel(x, y)
}

fn gone(session: &Session, app_id: &str) {
    wait_until(
        || {
            session
                .windows()
                .iter()
                .all(|window| window.app_id != app_id)
        },
        "the program's window gone",
    );
    session.settle();
}

fn focused(session: &Session) -> Option<WindowId> {
    session
        .windows()
        .into_iter()
        .find(|window| window.focused)
        .map(|window| window.id)
}

#[test]
fn a_window_opened_from_a_terminal_takes_its_tile_and_gives_it_back() {
    let data = data_directories();
    let session = session(data.path(), |_| {});
    let (_terminal_client, terminal) = session.open_window(Solid::new(TERMINAL, 0xCC0000));
    let (_other_client, _other) = session.open_window(Solid::new("other", 0x0000CC));
    session.focus(terminal.id);
    session.chord(&["Super_L", "Left"]);
    session.settle();
    let tile = frame(&session.window(terminal.id));
    let middle = session.window(terminal.id).center();

    let program = Program::start(&session, data.path());
    let opened = session.wait_window(PROGRAM);
    session.settle();
    assert_eq!(frame(&session.window(opened.id)), tile);
    assert!(close_to(color_at(&session, middle), GREEN));

    drop(program);
    gone(&session, PROGRAM);
    assert_eq!(frame(&session.window(terminal.id)), tile);
    assert!(close_to(color_at(&session, middle), RED));
    assert_eq!(focused(&session), Some(terminal.id));
}

#[test]
fn a_window_opened_from_a_floating_terminal_takes_its_frame() {
    let data = data_directories();
    let session = session(data.path(), |_| {});
    let (_terminal_client, terminal) =
        session.open_window(Solid::new(TERMINAL, 0xCC0000).size(300, 200));
    session.move_window(terminal.id, 100, 150);
    session.settle();
    let place = frame(&session.window(terminal.id));
    let middle = session.window(terminal.id).center();

    let program = Program::start(&session, data.path());
    let opened = session.wait_window(PROGRAM);
    session.settle();
    assert_eq!(frame(&session.window(opened.id)), place);
    assert!(close_to(color_at(&session, middle), GREEN));

    drop(program);
    gone(&session, PROGRAM);
    assert_eq!(frame(&session.window(terminal.id)), place);
    assert!(close_to(color_at(&session, middle), RED));
}

#[test]
fn a_window_opened_from_a_terminal_opens_on_its_own_by_default() {
    let data = data_directories();
    let session = session(data.path(), |config| {
        config.desktop.behaviour = meridian::settings::Behaviour::default();
    });
    let (_terminal_client, terminal) =
        session.open_window(Solid::new(TERMINAL, 0xCC0000).size(300, 200));
    session.move_window(terminal.id, 100, 150);
    session.settle();
    let place = frame(&session.window(terminal.id));
    let middle = session.window(terminal.id).center();

    let _program = Program::start(&session, data.path());
    let opened = session.wait_window(PROGRAM);
    session.settle();
    assert_ne!(frame(&session.window(opened.id)), place);
    assert!(close_to(color_at(&session, middle), RED));
}

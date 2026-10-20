//! The shell as a part of the session, which ends with it.

use meridian_testing::{Session, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");

#[test]
fn the_shell_ends_with_status_1_once_the_compositor_is_gone() {
    let session = Session::start();
    let mut shell = session.client(session.command(SHELL));
    let bus = session.session_bus();
    let connection = bus.connect();
    wait_until("the shell on the bus", || {
        bus.has_owner(&connection, "org.meridian.Shell")
    });
    session.compositor().quit();
    assert_eq!(shell.wait().code(), Some(1), "it said {:?}", shell.heard());
}

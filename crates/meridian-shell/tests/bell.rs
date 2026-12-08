//! The bell an app rings, as terminals do, played by meridian-daemon.

use meridian_config::groups::Sound;
use meridian_testing::{Reply, Service, Session, Window, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const AUDIO_XML: &str = r#"<node><interface name="org.meridian.Audio">
  <method name="Play"><arg type="s" direction="in"/></method>
</interface></node>"#;

fn rings(daemon: &Service) -> usize {
    daemon
        .calls_to("Play")
        .iter()
        .filter(|call| call.try_args::<String>().ok().as_deref() == Some("bell-window-system"))
        .count()
}

#[test]
fn a_bell_rung_by_an_app_is_heard() {
    let session = Session::start();
    let daemon = Service::builder("org.meridian.Daemon")
        .object("/org/meridian/Audio", AUDIO_XML, |_| Ok(Reply::empty()))
        .start(session.session_bus().address());
    let _shell = session.client(session.command(SHELL));
    let bus = session.session_bus();
    let connection = bus.connect();
    wait_until("the shell on the bus", || {
        bus.has_owner(&connection, "org.meridian.Shell")
    });
    let terminal = Window::open(session.compositor(), "Terminal");
    terminal.ring_bell();
    wait_until("the bell played", || {
        daemon
            .calls_to("Play")
            .iter()
            .any(|call| call.try_args::<String>().ok().as_deref() == Some("bell-window-system"))
    });
}

#[test]
fn a_bell_turned_off_is_not_heard() {
    let session = Session::builder()
        .config::<Sound>(|sound| sound.audible_bell = false)
        .start();
    let daemon = Service::builder("org.meridian.Daemon")
        .object("/org/meridian/Audio", AUDIO_XML, |_| Ok(Reply::empty()))
        .start(session.session_bus().address());
    let _shell = session.client(session.command(SHELL));
    let bus = session.session_bus();
    let connection = bus.connect();
    wait_until("the shell on the bus", || {
        bus.has_owner(&connection, "org.meridian.Shell")
    });
    let terminal = Window::open(session.compositor(), "Terminal");
    for _ in 0..3 {
        terminal.ring_bell();
        session.compositor().settle();
    }
    assert_eq!(rings(&daemon), 0);
    session
        .config()
        .update::<Sound>(|sound| sound.audible_bell = true)
        .expect("the sound settings written");
    wait_until("a bell played once on", || {
        terminal.ring_bell();
        session.compositor().settle();
        rings(&daemon) > 0
    });
}

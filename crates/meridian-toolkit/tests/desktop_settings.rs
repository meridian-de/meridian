use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use meridian_testing::{PATIENCE, Reply, Service, Session, value};
use meridian_toolkit::settings::Settings;
use zbus::{MatchRule, MessageStream, message::Type, zvariant::OwnedValue};

const AS_READER: &str = "MERIDIAN_TOOLKIT_SETTINGS_READER";

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS_XML: &str = r#"<node><interface name="org.freedesktop.portal.Settings">
  <method name="ReadAll">
    <arg type="as" direction="in"/><arg type="a{sa{sv}}" direction="out"/>
  </method>
  <signal name="SettingChanged">
    <arg type="s"/><arg type="s"/><arg type="v"/>
  </signal>
</interface></node>"#;
const NOISE: &str = "org.example.Noise";

#[test]
fn reader() {
    if std::env::var_os(AS_READER).is_none() {
        return;
    }
    let mut running = meridian_loop::Loop::new().expect("a loop");
    let shared = zbus::block_on(meridian_loop::bus::session()).expect("the session bus");
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface(NOISE)
        .expect("an interface name")
        .build();
    let _unread = zbus::block_on(MessageStream::for_match_rule(rule, &shared, None))
        .expect("the noise followed");
    let settings = Settings::desktop();
    running.turn_until(|| {
        settings
            .get::<meridian_config::groups::Panel>()
            .clock_seconds
    });
    assert!(
        settings
            .get::<meridian_config::groups::Panel>()
            .clock_seconds
    );
}

#[test]
fn the_desktop_s_settings_are_read_whatever_waits_unread_on_the_shared_connection() {
    let session = Session::start();
    let saying = Arc::new(OnceLock::<zbus::blocking::Connection>::new());
    let said = Arc::clone(&saying);
    let portal = Service::builder(PORTAL)
        .object(PORTAL_PATH, SETTINGS_XML, move |_| {
            let connection = said.get().expect("the portal's connection");
            // More than a stream left unread holds.
            for _ in 0..100 {
                connection
                    .emit_signal(None::<&str>, "/org/example", NOISE, "Said", &())
                    .expect("the noise is said");
            }
            let panel: HashMap<&str, OwnedValue> = HashMap::from([("clock-seconds", value(true))]);
            Ok(Reply::with((HashMap::from([(
                "org.meridian.panel",
                panel,
            )]),)))
        })
        .start(session.session_bus().address());
    saying
        .set(portal.connection().clone())
        .expect("the connection is set once");
    let config = tempfile::tempdir().expect("a folder with no settings");
    let mut reader = session
        .command(std::env::current_exe().expect("the test binary"))
        .env(AS_READER, "1")
        .env("XDG_CONFIG_HOME", config.path())
        .args(["--exact", "desktop_settings::reader", "--test-threads", "1"])
        .spawn()
        .expect("the reader started");
    let deadline = Instant::now() + PATIENCE;
    let ended = loop {
        let ended = reader.try_wait().expect("the reader waited for");
        if ended.is_some() || Instant::now() > deadline {
            break ended;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if ended.is_none() {
        let _ = reader.kill();
        let _ = reader.wait();
    }
    assert!(
        ended.is_some_and(|status| status.success()),
        "the reader read no settings: {ended:?}"
    );
}

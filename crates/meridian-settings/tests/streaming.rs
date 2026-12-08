use std::collections::HashMap;

use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use super::*;

const DESK: (Role, &str) = (Role::Panel, "Desk");
const OPTIONS: (Role, &str) = (Role::Dialog, "Desk");

const ACTIONS_XML: &str = r#"<node>
      <interface name="org.gtk.Actions">
        <method name="Activate">
          <arg type="s" direction="in"/><arg type="av" direction="in"/>
          <arg type="a{sv}" direction="in"/>
        </method>
      </interface>
    </node>"#;

const SYSTEMD_XML: &str = r#"<node>
      <interface name="org.freedesktop.systemd1.Manager">
        <method name="GetUnitFileState">
          <arg type="s" direction="in"/><arg type="s" direction="out"/>
        </method>
        <method name="LoadUnit">
          <arg type="s" direction="in"/><arg type="o" direction="out"/>
        </method>
        <method name="EnableUnitFiles">
          <arg type="as" direction="in"/><arg type="b" direction="in"/><arg type="b" direction="in"/>
        </method>
        <method name="DisableUnitFiles">
          <arg type="as" direction="in"/><arg type="b" direction="in"/>
        </method>
        <method name="Reload"/>
        <method name="StartUnit">
          <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="o" direction="out"/>
        </method>
        <method name="StopUnit">
          <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="o" direction="out"/>
        </method>
      </interface>
    </node>"#;

const SYSTEMD_UNIT_XML: &str = r#"<node>
      <interface name="org.freedesktop.systemd1.Unit">
        <property name="ActiveState" type="s" access="read"/>
      </interface>
    </node>"#;

const UNIT_PATH: &str = "/org/freedesktop/systemd1/unit/meridian_2dstream_2eservice";

/// systemd, with the unit turned off until told otherwise.
fn systemd(session: &Session) -> Service {
    let on = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let unit: std::sync::Arc<std::sync::OnceLock<meridian_testing::Properties>> =
        std::sync::Arc::new(std::sync::OnceLock::new());
    let unit_props = std::sync::Arc::clone(&unit);
    let service = Service::builder("org.freedesktop.systemd1")
        .object("/org/freedesktop/systemd1", SYSTEMD_XML, move |call| {
            use std::sync::atomic::Ordering;
            let job = || {
                let job = OwnedObjectPath::try_from("/job/1").expect("a path");
                Reply::with((job,))
            };
            Ok(match call.method.as_str() {
                "GetUnitFileState" => {
                    let state = if on.load(Ordering::SeqCst) {
                        "enabled"
                    } else {
                        "disabled"
                    };
                    Reply::with((state,))
                }
                "LoadUnit" => {
                    let path = OwnedObjectPath::try_from(UNIT_PATH).expect("a path");
                    Reply::with((path,))
                }
                "EnableUnitFiles" => {
                    on.store(true, Ordering::SeqCst);
                    Reply::empty()
                }
                "DisableUnitFiles" => {
                    on.store(false, Ordering::SeqCst);
                    Reply::empty()
                }
                "StartUnit" => {
                    if let Some(props) = unit_props.get() {
                        props.set("ActiveState", value("active"));
                    }
                    job()
                }
                "StopUnit" => {
                    if let Some(props) = unit_props.get() {
                        props.set("ActiveState", value("inactive"));
                    }
                    job()
                }
                _ => Reply::empty(),
            })
        })
        .properties(
            UNIT_PATH,
            SYSTEMD_UNIT_XML,
            [("ActiveState", value("inactive"))],
        )
        .start(session.session_bus().address());
    let _ = unit.set(service.properties(UNIT_PATH).clone());
    service
}

fn stand_in_program(session: &Session) -> String {
    let directory = session.directory().join("bin");
    std::fs::create_dir_all(&directory).unwrap();
    let program = directory.join("meridian-stream");
    let running = session.directory().join("pairing");
    let entered = session.directory().join("entered");
    let laptop = session.directory().join("data/meridian-stream/pcs/cd34");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = pair-enter ]; then\n  read code\n  \
         echo \"$* $code\" > {}\n  printf 'Laptop\\nlaptop.lan\\n' > {}\n  exit 0\nfi\n\
         echo $$ > {}\necho 123456\nexec sleep 60\n",
        entered.display(),
        laptop.display(),
        running.display()
    );
    std::fs::write(&program, script).unwrap();
    let mut permissions = std::fs::metadata(&program).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    std::fs::set_permissions(&program, permissions).unwrap();
    format!("{}:{}", directory.display(), std::env::var("PATH").unwrap())
}

fn open() -> (Settings, Service) {
    let session = Session::builder().size(1600, 900).accessible().start();
    let devices = session.directory().join("data/meridian-stream/devices");
    std::fs::create_dir_all(&devices).unwrap();
    std::fs::write(devices.join("abcd"), "Tablet\n").unwrap();
    std::fs::write(devices.join("ef01"), "Laptop\n").unwrap();
    let pcs = session.directory().join("data/meridian-stream/pcs");
    std::fs::create_dir_all(&pcs).unwrap();
    std::fs::write(pcs.join("ab12"), "Desk\ndesk.lan\nauto\n\nauto\n2\n").unwrap();
    let systemd = systemd(&session);
    let path = stand_in_program(&session);
    let settings = Settings::launched(session, &[("PATH", path)]).tall(900);
    settings.open(Page::Streaming);
    (settings, systemd)
}

#[test]
fn allowing_it_starts_the_unit_for_this_session_and_the_next() {
    let (settings, systemd) = open();
    settings.click_on(Role::ToggleButton, "Allow Connections");
    wait_until("the unit started", || {
        !systemd.calls_to("StartUnit").is_empty()
    });
    assert_eq!(systemd.calls_to("EnableUnitFiles").len(), 1);
    settings.click_on(Role::ToggleButton, "Allow Connections");
    wait_until("the unit stopped", || {
        !systemd.calls_to("DisableUnitFiles").is_empty()
    });
    assert_eq!(systemd.calls_to("StopUnit").len(), 1);
}

#[test]
fn asking_each_time_is_kept_in_settings() {
    let (settings, _systemd) = open();
    settings.click_on(Role::ToggleButton, "Ask Here Each Time");
    wait_until("asking each time to be kept", || {
        settings
            .session
            .config()
            .get::<meridian_config::groups::Stream>()
            .confirm_connections
    });
}

#[test]
fn a_device_forgotten_has_no_file_left() {
    let (settings, _systemd) = open();
    let devices = settings
        .session
        .directory()
        .join("data/meridian-stream/devices");
    settings.click_within(&[(Role::Panel, "Laptop")], Role::Button, "Forget");
    wait_until("Laptop forgotten", || !devices.join("ef01").exists());
    assert!(devices.join("abcd").exists());
}

fn open_desk(settings: &Settings) {
    let desk = settings.view(&[], DESK.0, DESK.1);
    settings.click_to_open(desk.x + desk.width / 3, desk.y + desk.height / 2);
}

fn desk(settings: &Settings) -> std::path::PathBuf {
    settings
        .session
        .directory()
        .join("data/meridian-stream/pcs/ab12")
}

#[test]
fn a_pc_is_paired_with_by_the_code_it_shows() {
    let (settings, _systemd) = open();
    let (x, y) = settings.place(Role::Button, "Add a Computer…");
    settings.click_to_open(x, y);
    let compositor = settings.session.compositor();
    compositor.type_text("laptop.lan");
    settings.keys(&["Tab"]);
    compositor.type_text("654321");
    settings.keys(&["Return"]);
    let entered = settings.session.directory().join("entered");
    wait_until("the code entered", || {
        std::fs::read_to_string(&entered).is_ok_and(|said| !said.is_empty())
    });
    assert_eq!(
        std::fs::read_to_string(&entered).unwrap(),
        "pair-enter -- laptop.lan 654321\n"
    );
}

#[test]
fn what_a_pc_is_shown_at_is_kept_in_its_file() {
    let (settings, _systemd) = open();
    open_desk(&settings);
    settings.choose("Size", &["End"]);
    settings.choose("Quality", &["End"]);
    let desk = desk(&settings);
    wait_until("half the size, faster", || {
        std::fs::read_to_string(&desk).unwrap() == "Desk\ndesk.lan\n1/2\n\nfaster\n2"
    });
}

fn asked_of_the_shell(press: impl FnOnce(&Settings)) -> (String, Vec<String>) {
    let (settings, _systemd) = open();
    let shell = Service::builder("org.meridian.Shell")
        .object("/org/meridian/Shell", ACTIONS_XML, |_| Ok(Reply::empty()))
        .start(settings.session.session_bus().address());
    press(&settings);
    wait_until("the shell asked", || !shell.calls_to("Activate").is_empty());
    let (action, said, _): (String, Vec<OwnedValue>, HashMap<String, OwnedValue>) =
        shell.calls_to("Activate")[0].args();
    (
        action,
        said.into_iter()
            .filter_map(|item| String::try_from(item).ok())
            .collect(),
    )
}

#[test]
fn connecting_to_a_pc_is_left_to_the_shell() {
    let asked = asked_of_the_shell(|settings| {
        open_desk(settings);
        settings.click_within(&[OPTIONS], Role::Button, "Connect");
    });
    assert_eq!(
        asked,
        ("stream-connect".to_owned(), vec!["ab12".to_owned()])
    );
}

#[test]
fn a_pc_is_connected_to_from_its_row() {
    let asked = asked_of_the_shell(|settings| {
        settings.click_within(&[DESK], Role::Button, "Connect");
    });
    assert_eq!(
        asked,
        ("stream-connect".to_owned(), vec!["ab12".to_owned()])
    );
}

#[test]
fn a_pc_forgotten_has_no_file_left() {
    let (settings, _systemd) = open();
    open_desk(&settings);
    settings.click_on(Role::Button, "Forget This Computer");
    let desk = desk(&settings);
    wait_until("Desk forgotten", || !desk.exists());
}

#[test]
fn live_previews_are_kept_in_settings() {
    let (settings, _systemd) = open();
    settings.click_on(Role::ToggleButton, "Live Previews");
    wait_until("live previews to be kept", || {
        settings
            .session
            .config()
            .get::<meridian_config::groups::Stream>()
            .live_previews
    });
}

#[test]
fn a_code_shows_while_pairing_and_closing_stops_it() {
    let (settings, _systemd) = open();
    let running = settings.session.directory().join("pairing");
    let (x, y) = settings.place(Role::Button, "Pair a Device…");
    settings.click_to_open(x, y);
    wait_until("the program started", || running.exists());
    let pid = std::fs::read_to_string(&running).unwrap();
    let alive = || std::path::Path::new("/proc").join(pid.trim()).exists();
    assert!(alive());
    settings.session.compositor().settle();
    settings.keys(&["Escape"]);
    wait_until("the program stopped", || !alive());
}

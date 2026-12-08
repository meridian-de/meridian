use std::collections::HashMap;

use zbus::zvariant::OwnedObjectPath;

use super::*;

const SERVICE: &str = r#"<node><interface name="org.freedesktop.Secret.Service">
  <method name="Lock">
    <arg type="ao" direction="in"/><arg type="ao" direction="out"/><arg type="o" direction="out"/>
  </method>
  <method name="Unlock">
    <arg type="ao" direction="in"/><arg type="ao" direction="out"/><arg type="o" direction="out"/>
  </method>
  <method name="ChangeLock"><arg type="o" direction="in"/><arg type="o" direction="out"/></method>
  <property name="Collections" type="ao" access="read"/>
</interface></node>"#;
const COLLECTION: &str = r#"<node><interface name="org.freedesktop.Secret.Collection">
  <property name="Label" type="s" access="read"/>
  <property name="Locked" type="b" access="read"/>
  <property name="Items" type="ao" access="read"/>
</interface></node>"#;
const ITEM: &str = r#"<node><interface name="org.freedesktop.Secret.Item">
  <method name="Delete"><arg type="o" direction="out"/></method>
  <property name="Label" type="s" access="read"/>
  <property name="Attributes" type="a{ss}" access="read"/>
  <property name="Modified" type="t" access="read"/>
</interface></node>"#;
const KEYRING: &str = r#"<node><interface name="org.meridian.Keyring1">
  <method name="SshKeys"><arg type="a(ssb)" direction="out"/></method>
  <method name="LockSshKey"><arg type="s" direction="in"/></method>
</interface></node>"#;
const PROMPT: &str = r#"<node><interface name="org.freedesktop.Secret.Prompt">
  <method name="Prompt"><arg type="s" direction="in"/></method>
</interface></node>"#;
const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
const MAIL: &str = "/org/freedesktop/secrets/collection/login/1";
const NEW_PASSWORD: &str = "/org/freedesktop/secrets/prompt/1";

fn path(path: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(path).expect("object path")
}

fn keyring(session: &Session, locks_keys: bool) -> Service {
    let none = || path("/");
    Service::builder("org.freedesktop.secrets")
        .object_with_properties(
            "/org/freedesktop/secrets",
            SERVICE,
            [("Collections", value(vec![path(LOGIN)]))],
            move |call, _| {
                Ok(match call.method.as_str() {
                    "Lock" | "Unlock" => Reply::with((vec![path(LOGIN)], none())),
                    "ChangeLock" => Reply::with((path(NEW_PASSWORD),)),
                    _ => Reply::empty(),
                })
            },
        )
        .properties(
            LOGIN,
            COLLECTION,
            [
                ("Label", value("Login")),
                ("Locked", value(false)),
                ("Items", value(vec![path(MAIL)])),
            ],
        )
        .object_with_properties(
            MAIL,
            ITEM,
            [
                ("Label", value("Mail account")),
                (
                    "Attributes",
                    value(HashMap::from([("application", "Mail")])),
                ),
                ("Modified", value(1_700_000_000u64)),
            ],
            move |call, _| {
                Ok(if call.method == "Delete" {
                    Reply::with((none(),))
                } else {
                    Reply::empty()
                })
            },
        )
        .object(NEW_PASSWORD, PROMPT, |_| Ok(Reply::empty()))
        .object("/org/meridian/Keyring", KEYRING, move |call| {
            match call.method.as_str() {
                "SshKeys" => Ok(Reply::with((vec![(
                    "/home/me/.ssh/id_ed25519",
                    "me@host",
                    true,
                )],))),
                "LockSshKey" if !locks_keys => Err((
                    "org.freedesktop.DBus.Error.Failed".to_owned(),
                    "the agent did not answer".to_owned(),
                )),
                _ => Ok(Reply::empty()),
            }
        })
        .start(session.session_bus().address())
}

fn opened() -> (Settings, Service) {
    opened_with(true)
}

fn opened_with(locks_keys: bool) -> (Settings, Service) {
    let mut keyring = None;
    let settings = Settings::prepared(Session::builder().size(1600, 1100), |session| {
        keyring = Some(super::passwords::keyring(session, locks_keys));
    })
    .tall(1100);
    let keyring = keyring.unwrap();
    settings.open(Page::Passwords);
    wait_until("the keys read", || !keyring.calls_to("SshKeys").is_empty());
    settings.session.compositor().settle();
    (settings, keyring)
}

const LOGIN_ROW: (Role, &str) = (Role::Panel, "Login");
const KEY_ROW: (Role, &str) = (Role::Panel, "me@host");
const QUESTION: (Role, &str) = (Role::Alert, "Delete “Mail account”?");
// A bare part of the page that a failure dims.
const BLANK: (i32, i32) = (600, 1000);

fn ask_to_delete(settings: &Settings) {
    let (x, y) = settings.place_within(&[(Role::Panel, "Mail account")], Role::Button, "Delete");
    settings.click_to_open(x, y);
    settings.place_within(&[QUESTION], Role::Button, "Delete");
    settings.session.compositor().settle();
}

#[test]
fn a_saved_password_is_deleted_once_confirmed() {
    let (settings, keyring) = opened();
    ask_to_delete(&settings);
    settings.click_within(&[QUESTION], Role::Button, "Delete");
    wait_until("the password deleted", || {
        keyring
            .calls_to("Delete")
            .iter()
            .any(|call| call.path == MAIL)
    });
}

#[test]
fn the_signals_of_one_change_read_the_keyrings_once() {
    let (_settings, keyring) = opened();
    let read = || keyring.calls_to("SshKeys").len();
    let before = read();
    for _ in 0..5 {
        keyring.emit(
            LOGIN,
            "org.freedesktop.Secret.Collection",
            "ItemChanged",
            &(path(MAIL),),
        );
    }
    wait_until("the keyrings read again", || read() > before);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(read(), before + 1);
}

#[test]
fn a_saved_password_is_kept_when_not_confirmed() {
    let (settings, keyring) = opened();
    ask_to_delete(&settings);
    settings.click_within(&[QUESTION], Role::Button, "Cancel");
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(keyring.calls_to("Delete").is_empty());
}

#[test]
fn a_keyring_is_locked() {
    let (settings, keyring) = opened();
    settings.click_within(&[LOGIN_ROW], Role::Button, "Lock");
    wait_until("the keyring locked", || {
        keyring
            .calls_to("Lock")
            .iter()
            .any(|call| call.try_args::<Vec<OwnedObjectPath>>().ok() == Some(vec![path(LOGIN)]))
    });
}

#[test]
fn a_keyring_is_given_a_new_password() {
    let (settings, keyring) = opened();
    settings.click_within(&[LOGIN_ROW], Role::Button, "Change Password…");
    wait_until("the new password asked for", || {
        keyring
            .calls_to("ChangeLock")
            .iter()
            .any(|call| call.try_args::<OwnedObjectPath>().ok() == Some(path(LOGIN)))
    });
    wait_until("the keyring's prompt shown", || {
        keyring
            .calls_to("Prompt")
            .iter()
            .any(|call| call.path == NEW_PASSWORD)
    });
}

#[test]
fn an_unlocked_ssh_key_is_locked() {
    let (settings, keyring) = opened();
    settings.click_within(&[KEY_ROW], Role::Button, "Lock");
    wait_until("the key locked", || {
        keyring.calls_to("LockSshKey").iter().any(|call| {
            call.try_args::<String>().ok().as_deref() == Some("/home/me/.ssh/id_ed25519")
        })
    });
}

#[test]
fn a_key_the_keyring_cannot_lock_says_so() {
    let (settings, keyring) = opened_with(false);
    let dimmed = || settings.pixel(BLANK.0, BLANK.1)[0] < 235;
    settings.click_within(&[KEY_ROW], Role::Button, "Lock");
    wait_until("the key asked to lock", || {
        !keyring.calls_to("LockSshKey").is_empty()
    });
    wait_until("the failure shown", dimmed);
    settings.session.compositor().settle();
    // The failure's, wider than the window's own.
    let close = (settings.views(&[], Role::Button, "Close").into_iter())
        .max_by_key(|view| view.width)
        .unwrap();
    settings.click(close.middle().0, close.middle().1);
    wait_until("the failure closed", || !dimmed());
}

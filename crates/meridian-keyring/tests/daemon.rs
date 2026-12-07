//! The daemon on a session bus of the test's own, in a home of its own,
//! driven as apps and the login drive it: libsecret's secret-tool, Python's
//! secretstorage, plain D-Bus calls and the control socket.

use std::os::unix::fs::PermissionsExt;

use gio::{DBusCallFlags, prelude::*};
use glib::{Variant, variant::ObjectPath};
use meridian_keyring::control;
use meridian_testing::{Client, wait_until};

use crate::support::*;

#[test]
fn the_login_password_makes_the_login_keyring() {
    let home = Home::new();
    assert_eq!(home.login("correct horse"), control::DONE);
    let connection = home.bus.connect();
    let reply = call(
        &connection,
        ROOT,
        SERVICE,
        "ReadAlias",
        Some(&("default",).to_variant()),
    )
    .unwrap();
    assert_eq!(reply.child_value(0).str(), Some(LOGIN));
    assert_eq!(
        property(&connection, LOGIN, COLLECTION, "Locked").get(),
        Some(false)
    );
    assert_eq!(
        property(&connection, LOGIN, COLLECTION, "Label").str(),
        Some("Login")
    );
    let file = home.keyrings().join("login.keyring");
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(&home.keyrings()), 0o700);
    assert_eq!(mode(home.control_socket().parent().unwrap()), 0o700);
}

#[test]
fn secret_tool_stores_and_finds_a_password() {
    let home = Home::new();
    assert_eq!(home.login("correct horse"), control::DONE);
    home.secret_tool(
        &[
            "store",
            "--label=Mail",
            "user",
            "me",
            "server",
            "mail.example",
        ],
        "hunter2",
    );
    assert_eq!(home.secret_tool(&["lookup", "user", "me"], ""), "hunter2");
    home.secret_tool(&["clear", "user", "me"], "");
    let connection = home.bus.connect();
    assert_eq!(search(&connection, &[("user", "me")]), (vec![], vec![]));
}

#[test]
fn secretstorage_stores_and_finds_a_password() {
    let home = Home::new();
    assert_eq!(home.login("correct horse"), control::DONE);
    let output = home
        .command("python3")
        .args([
            "-c",
            "import secretstorage\n\
             connection = secretstorage.dbus_init()\n\
             collection = secretstorage.get_default_collection(connection)\n\
             collection.create_item('Python', {'app': 'python'}, b's3cret')\n\
             item = next(collection.search_items({'app': 'python'}))\n\
             print(item.get_secret().decode(), item.get_label())",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "s3cret Python"
    );
}

#[test]
fn secrets_last_and_wait_for_the_password_after_a_restart() {
    let mut home = Home::new();
    assert_eq!(home.login("correct horse"), control::DONE);
    home.secret_tool(&["store", "--label=Mail", "user", "me"], "hunter2");
    home.restart();
    let connection = home.bus.connect();
    let (unlocked, locked) = search(&connection, &[("user", "me")]);
    assert!(unlocked.is_empty());
    assert_eq!(locked.len(), 1);
    assert_eq!(
        property(&connection, &locked[0], ITEM, "Locked").get(),
        Some(true)
    );
    let session = plain_session(&connection);
    let error = call(
        &connection,
        &locked[0],
        ITEM,
        "GetSecret",
        Some(&(object(&session),).to_variant()),
    )
    .unwrap_err();
    assert_eq!(
        error_name(&error).as_deref(),
        Some("org.freedesktop.Secret.Error.IsLocked")
    );
    assert_eq!(home.login("wrong"), control::WRONG_PASSWORD);
    assert_eq!(home.login("correct horse"), control::DONE);
    assert_eq!(home.secret_tool(&["lookup", "user", "me"], ""), "hunter2");
}

#[test]
fn a_plain_session_carries_secrets_both_ways() {
    let home = Home::new();
    assert_eq!(home.login("correct horse"), control::DONE);
    let connection = home.bus.connect();
    let session = plain_session(&connection);
    let item = create_item(
        &connection,
        "/org/freedesktop/secrets/aliases/default",
        &session,
        "Token",
        &[("service", "chat")],
        b"t0ken",
    )
    .unwrap();
    assert!(item.starts_with(LOGIN), "{item}");
    let reply = call(
        &connection,
        &item,
        ITEM,
        "GetSecret",
        Some(&(object(&session),).to_variant()),
    )
    .unwrap();
    let secret = reply.child_value(0);
    assert_eq!(secret.child_value(2).fixed_array::<u8>().unwrap(), b"t0ken");
    assert_eq!(
        property(&connection, &item, ITEM, "Label").str(),
        Some("Token")
    );
    // The same attributes again, with replace: the same item, a new secret.
    let again = create_item(
        &connection,
        LOGIN,
        &session,
        "Token",
        &[("service", "chat")],
        b"n3w",
    )
    .unwrap();
    assert_eq!(again, item);
    let reply = call(
        &connection,
        ROOT,
        SERVICE,
        "GetSecrets",
        Some(&(vec![object(&item)], object(&session)).to_variant()),
    )
    .unwrap();
    let secrets = reply.child_value(0);
    assert_eq!(secrets.n_children(), 1);
    let value = secrets.child_value(0).child_value(1).child_value(2);
    assert_eq!(value.fixed_array::<u8>().unwrap(), b"n3w");
}

#[test]
fn another_clients_session_is_refused() {
    let home = Home::new();
    assert_eq!(home.login("correct horse"), control::DONE);
    let owner = home.bus.connect();
    let other = home.bus.connect();
    let session = plain_session(&owner);
    let item = create_item(&owner, LOGIN, &session, "Token", &[("a", "b")], b"x").unwrap();
    let error = call(
        &other,
        &item,
        ITEM,
        "GetSecret",
        Some(&(object(&session),).to_variant()),
    )
    .unwrap_err();
    assert_eq!(
        error_name(&error).as_deref(),
        Some("org.freedesktop.Secret.Error.NoSession")
    );
}

#[test]
fn a_clients_sessions_close_when_it_leaves() {
    let home = Home::new();
    let connection = home.bus.connect();
    let session = plain_session(&connection);
    let watcher = home.bus.connect();
    let children = || {
        call(
            &watcher,
            "/org/freedesktop/secrets/session",
            "org.freedesktop.DBus.Introspectable",
            "Introspect",
            None,
        )
        .ok()
        .and_then(|reply| reply.child_value(0).str().map(str::to_owned))
        .unwrap_or_default()
    };
    let name = session.rsplit('/').next().unwrap().to_owned();
    assert!(children().contains(&name));
    connection.close_sync(gio::Cancellable::NONE).unwrap();
    wait_until("the session closed", || !children().contains(&name));
}

#[test]
fn the_session_collection_lives_in_memory_only() {
    let mut home = Home::new();
    let connection = home.bus.connect();
    let session = plain_session(&connection);
    let item = create_item(
        &connection,
        "/org/freedesktop/secrets/aliases/session",
        &session,
        "Passing",
        &[("for", "now")],
        b"brief",
    )
    .unwrap();
    assert!(
        item.starts_with("/org/freedesktop/secrets/collection/session/"),
        "{item}"
    );
    let files: Vec<_> = std::fs::read_dir(home.keyrings()).unwrap().collect();
    assert!(files.is_empty(), "{files:?}");
    home.restart();
    let connection = home.bus.connect();
    assert_eq!(search(&connection, &[("for", "now")]), (vec![], vec![]));
}

#[test]
fn a_locked_keyring_takes_no_new_items() {
    let home = Home::new();
    assert_eq!(home.login("correct horse"), control::DONE);
    let connection = home.bus.connect();
    let reply = call(
        &connection,
        ROOT,
        SERVICE,
        "Lock",
        Some(&(vec![object(LOGIN)],).to_variant()),
    )
    .unwrap();
    assert_eq!(
        reply.child_value(0).get::<Vec<ObjectPath>>().unwrap().len(),
        1
    );
    assert_eq!(
        property(&connection, LOGIN, COLLECTION, "Locked").get(),
        Some(true)
    );
    let session = plain_session(&connection);
    let error = create_item(&connection, LOGIN, &session, "No", &[], b"x").unwrap_err();
    assert_eq!(
        error_name(&error).as_deref(),
        Some("org.freedesktop.Secret.Error.IsLocked")
    );
    assert_eq!(
        home.control(control::UNLOCK, &[b"correct horse"]),
        control::DONE
    );
    assert!(create_item(&connection, LOGIN, &session, "Yes", &[], b"x").is_ok());
}

#[test]
fn a_keyring_is_deleted_only_unlocked_and_kept_aside() {
    let home = Home::new();
    assert_eq!(home.login("correct horse"), control::DONE);
    let connection = home.bus.connect();
    let delete = || call(&connection, LOGIN, COLLECTION, "Delete", None);
    call(
        &connection,
        ROOT,
        SERVICE,
        "Lock",
        Some(&(vec![object(LOGIN)],).to_variant()),
    )
    .unwrap();
    assert_eq!(
        error_name(&delete().unwrap_err()).as_deref(),
        Some("org.freedesktop.Secret.Error.IsLocked")
    );
    assert!(home.keyrings().join("login.keyring").exists());
    assert_eq!(
        home.control(control::UNLOCK, &[b"correct horse"]),
        control::DONE
    );
    delete().unwrap();
    let files: Vec<String> = std::fs::read_dir(home.keyrings())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        files
            .iter()
            .any(|file| file.starts_with("login.keyring.old-")),
        "{files:?}"
    );
    assert!(!files.contains(&"login.keyring".to_owned()), "{files:?}");
}

#[test]
fn a_content_type_too_long_is_refused_and_saving_goes_on() {
    let home = Home::new();
    assert_eq!(home.login("correct horse"), control::DONE);
    let connection = home.bus.connect();
    let session = plain_session(&connection);
    let item = create_item(&connection, LOGIN, &session, "Mail", &[("a", "b")], b"x").unwrap();
    let long = Variant::tuple_from_iter([
        object(&session).to_variant(),
        Variant::array_from_fixed_array::<u8>(&[]),
        Variant::array_from_fixed_array(b"y"),
        "x".repeat(64 * 1024 + 1).to_variant(),
    ]);
    let error = call(
        &connection,
        &item,
        ITEM,
        "SetSecret",
        Some(&Variant::tuple_from_iter([long])),
    )
    .unwrap_err();
    assert_eq!(
        error_name(&error).as_deref(),
        Some("org.freedesktop.DBus.Error.InvalidArgs")
    );
    assert!(create_item(&connection, LOGIN, &session, "More", &[("c", "d")], b"z").is_ok());
}

#[test]
fn the_lock_screen_never_makes_a_keyring() {
    let home = Home::new();
    assert_eq!(
        home.control(control::UNLOCK, &[b"correct horse"]),
        control::FAILED
    );
    assert!(!home.keyrings().join("login.keyring").exists());
}

#[test]
fn an_empty_password_makes_no_keyring() {
    let home = Home::new();
    assert_eq!(home.login(""), control::FAILED);
    assert!(!home.keyrings().join("login.keyring").exists());
}

#[test]
fn only_the_login_hands_over_a_login() {
    let mut home = Home::empty();
    // Without the test named as the login, the test is any program of the
    // user's.
    let daemon = Client::start(home.command(env!("CARGO_BIN_EXE_meridian-keyring")), None);
    home.start_with(daemon);
    assert_eq!(home.login("planted"), control::REFUSED);
    assert_eq!(
        home.control(control::CHANGE, &[b"old", b"planted"]),
        control::REFUSED
    );
    assert!(!home.keyrings().join("login.keyring").exists());
    assert_eq!(home.control(control::START, &[]), control::DONE);
}

#[test]
fn a_client_that_sends_nothing_holds_up_no_other() {
    let home = Home::new();
    let _silent = std::os::unix::net::UnixStream::connect(home.control_socket()).unwrap();
    let started = std::time::Instant::now();
    assert_eq!(home.control(control::START, &[]), control::DONE);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn a_new_login_password_wraps_the_keyring_anew() {
    let mut home = Home::new();
    assert_eq!(home.login("old"), control::DONE);
    home.secret_tool(&["store", "--label=Mail", "user", "me"], "hunter2");
    assert_eq!(
        home.control(control::CHANGE, &[b"old", b"new"]),
        control::DONE
    );
    home.restart();
    assert_eq!(home.login("old"), control::WRONG_PASSWORD);
    assert_eq!(home.login("new"), control::DONE);
    assert_eq!(home.secret_tool(&["lookup", "user", "me"], ""), "hunter2");
}

#[test]
fn a_damaged_keyring_is_never_written_over() {
    let mut home = Home::empty();
    let damaged = b"MERIDIAN KEYRING\x01\x00 and then nothing that reads".to_vec();
    std::fs::create_dir_all(home.keyrings()).unwrap();
    std::fs::write(home.keyrings().join("login.keyring"), &damaged).unwrap();
    home.start();
    let connection = home.bus.connect();
    assert_eq!(
        property(&connection, LOGIN, COLLECTION, "Locked").get(),
        Some(true)
    );
    assert_eq!(home.login("correct horse"), control::FAILED);
    assert_eq!(
        std::fs::read(home.keyrings().join("login.keyring")).unwrap(),
        damaged
    );
}

#[test]
fn a_second_daemon_leaves_the_first_alone() {
    let home = Home::new();
    let mut second = home.spawn_daemon();
    assert_eq!(second.wait().code(), Some(1));
    second.wait_for("another keyring daemon holds");
    assert_eq!(home.login("correct horse"), control::DONE);
}

#[test]
fn a_name_held_elsewhere_is_reported_and_the_rest_goes_on() {
    let home = Home::empty();
    let squatter = home.bus.connect();
    squatter
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&(NAME, 4u32).to_variant()),
            None,
            DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .unwrap();
    let daemon = home.spawn_daemon();
    daemon.wait_for(&format!("holds {NAME}"));
    wait_until("the control socket", || home.control_socket().exists());
    assert_eq!(home.login("correct horse"), control::DONE);
}

#[test]
fn a_write_that_fails_keeps_the_old_file_and_says_so() {
    let home = Home::new();
    assert_eq!(home.login("correct horse"), control::DONE);
    let file = home.keyrings().join("login.keyring");
    let before = std::fs::read(&file).unwrap();
    let connection = home.bus.connect();
    let session = plain_session(&connection);
    std::fs::set_permissions(home.keyrings(), std::fs::Permissions::from_mode(0o500)).unwrap();
    let error = create_item(&connection, LOGIN, &session, "Lost", &[("a", "b")], b"x").unwrap_err();
    std::fs::set_permissions(home.keyrings(), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        error_name(&error).as_deref(),
        Some("org.freedesktop.DBus.Error.Failed")
    );
    assert!(error.message().contains("could not be saved"), "{error}");
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

fn run_in_sandbox(bus_address: &str, app_id: &str, script: &str) -> String {
    let folder = tempfile::tempdir().expect("sandbox folder");
    let info = folder.path().join("flatpak-info");
    std::fs::write(&info, format!("[Application]\nname={app_id}\n")).expect("flatpak-info");
    let socket = bus_address
        .strip_prefix("unix:path=")
        .and_then(|rest| rest.split(',').next())
        .map(std::path::Path::new)
        .and_then(std::path::Path::parent)
        .expect("bus socket dir");
    let ran = std::process::Command::new("bwrap")
        .args(["--ro-bind", "/usr", "/usr"])
        .args(["--symlink", "usr/lib64", "/lib64"])
        .args(["--symlink", "usr/lib", "/lib"])
        .args(["--symlink", "usr/bin", "/bin"])
        .args(["--proc", "/proc", "--dev", "/dev"])
        .arg("--bind")
        .args([socket, socket])
        .arg("--ro-bind")
        .arg(&info)
        .arg("/.flatpak-info")
        .env("DBUS_SESSION_BUS_ADDRESS", bus_address)
        .args(["python3", "-c", script])
        .output()
        .expect("bwrap runs");
    assert!(
        ran.status.success(),
        "sandbox script failed: {}",
        String::from_utf8_lossy(&ran.stderr)
    );
    String::from_utf8(ran.stdout).expect("utf8 output")
}

#[test]
fn sandboxed_callers_are_refused_on_keyring1_and_scoped_on_secret_service() {
    let home = Home::new();
    assert_eq!(home.login("correct horse"), control::DONE);
    let connection = home.bus.connect();
    let session = plain_session(&connection);
    let host_item = create_item(
        &connection,
        LOGIN,
        &session,
        "Host Secret",
        &[("kind", "host")],
        b"host-only",
    )
    .unwrap();

    // App A: refused on org.meridian.Keyring1, can create and read its own
    // secret (even if it tries to spoof App B's app_id), and cannot see or
    // read the host's secret.
    let script_a = format!(
        r"
import sys, gi
gi.require_version('Gio', '2.0')
from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
def call(path, iface, method, params=None):
    return bus.call_sync('org.freedesktop.secrets', path, iface, method, params, None, Gio.DBusCallFlags.NONE, 5000, None)

# 1. org.meridian.Keyring1 must refuse sandboxed callers.
try:
    call('/org/meridian/Keyring', 'org.meridian.Keyring1', 'SshKeys')
    sys.exit('Keyring1 unexpectedly succeeded')
except GLib.Error as e:
    assert 'AccessDenied' in e.message, e.message

# 2. Open plain session and create item (attempting to spoof another app id).
_, sess_path = call('/org/freedesktop/secrets', 'org.freedesktop.Secret.Service', 'OpenSession',
    GLib.Variant('(sv)', ('plain', GLib.Variant('s', '')))).unpack()
props = {{
    'org.freedesktop.Secret.Item.Label': GLib.Variant('s', 'AppA Secret'),
    'org.freedesktop.Secret.Item.Attributes': GLib.Variant('a{{ss}}', {{'kind': 'app', 'org.meridian.app_id': 'org.example.AppB'}}),
}}
secret = (sess_path, b'', b'app-a-secret', 'text/plain')
item_path, _ = call('/org/freedesktop/secrets/collection/login', 'org.freedesktop.Secret.Collection', 'CreateItem',
    GLib.Variant('(a{{sv}}(oayays)b)', (props, secret, True))).unpack()

# 3. SearchItems and Collection.Items only return AppA's own item.
unlocked, locked = call('/org/freedesktop/secrets', 'org.freedesktop.Secret.Service', 'SearchItems',
    GLib.Variant('(a{{ss}})', ({{}},))).unpack()
assert unlocked == [item_path], f'unexpected search: {{unlocked}}'
assert locked == [], f'unexpected locked: {{locked}}'
items_prop = call('/org/freedesktop/secrets/collection/login', 'org.freedesktop.DBus.Properties', 'Get',
    GLib.Variant('(ss)', ('org.freedesktop.Secret.Collection', 'Items'))).unpack()[0]
assert items_prop == [item_path], f'unexpected items prop: {{items_prop}}'

# 4. Reading own item works and has verified app_id tag.
got = call(item_path, 'org.freedesktop.Secret.Item', 'GetSecret', GLib.Variant('(o)', (sess_path,))).unpack()[0]
assert bytes(got[2]) == b'app-a-secret', got
attrs = call(item_path, 'org.freedesktop.DBus.Properties', 'Get',
    GLib.Variant('(ss)', ('org.freedesktop.Secret.Item', 'Attributes'))).unpack()[0]
assert attrs['org.meridian.app_id'] == 'org.example.AppA', attrs

# 5. Accessing host item directly is refused.
host_path = {host_item:?}
try:
    call(host_path, 'org.freedesktop.Secret.Item', 'GetSecret', GLib.Variant('(o)', (sess_path,)))
    sys.exit('host GetSecret unexpectedly succeeded')
except GLib.Error as e:
    assert 'AccessDenied' in e.message, e.message
secrets_map = call('/org/freedesktop/secrets', 'org.freedesktop.Secret.Service', 'GetSecrets',
    GLib.Variant('(aoo)', ([host_path, item_path], sess_path))).unpack()[0]
assert list(secrets_map.keys()) == [item_path], secrets_map

print(item_path)
"
    );
    let app_a_item = run_in_sandbox(home.bus.address(), "org.example.AppA", &script_a)
        .trim()
        .to_owned();
    assert!(app_a_item.starts_with("/org/freedesktop/secrets/collection/login/"));

    // App B sees neither host secret nor App A's secret, and cannot read or delete App A's item.
    let script_b = format!(
        r"
import sys, gi
gi.require_version('Gio', '2.0')
from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
def call(path, iface, method, params=None):
    return bus.call_sync('org.freedesktop.secrets', path, iface, method, params, None, Gio.DBusCallFlags.NONE, 5000, None)

_, sess_path = call('/org/freedesktop/secrets', 'org.freedesktop.Secret.Service', 'OpenSession',
    GLib.Variant('(sv)', ('plain', GLib.Variant('s', '')))).unpack()
unlocked, locked = call('/org/freedesktop/secrets', 'org.freedesktop.Secret.Service', 'SearchItems',
    GLib.Variant('(a{{ss}})', ({{}},))).unpack()
assert unlocked == [] and locked == [], (unlocked, locked)
for target in [{host_item:?}, {app_a_item:?}]:
    try:
        call(target, 'org.freedesktop.Secret.Item', 'GetSecret', GLib.Variant('(o)', (sess_path,)))
        sys.exit(f'unexpected GetSecret on {{target}}')
    except GLib.Error as e:
        assert 'AccessDenied' in e.message, e.message
    try:
        call(target, 'org.freedesktop.Secret.Item', 'Delete')
        sys.exit(f'unexpected Delete on {{target}}')
    except GLib.Error as e:
        assert 'AccessDenied' in e.message, e.message
print('ok')
"
    );
    assert_eq!(
        run_in_sandbox(home.bus.address(), "org.example.AppB", &script_b).trim(),
        "ok"
    );
}

struct ReadOnlyDir(std::path::PathBuf);

impl ReadOnlyDir {
    fn lock(path: std::path::PathBuf) -> Self {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o500))
            .expect("set directory read-only");
        Self(path)
    }
}

impl Drop for ReadOnlyDir {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
    }
}

fn read_secret(connection: &gio::DBusConnection, item: &str, session: &str) -> Vec<u8> {
    let reply = call(
        connection,
        item,
        ITEM,
        "GetSecret",
        Some(&(object(session),).to_variant()),
    )
    .expect("GetSecret succeeds");
    reply
        .child_value(0)
        .child_value(2)
        .fixed_array::<u8>()
        .expect("secret bytes")
        .to_vec()
}

fn set_dbus_property(
    connection: &gio::DBusConnection,
    path: &str,
    interface: &str,
    name: &str,
    value: &Variant,
) -> Result<Variant, glib::Error> {
    call(
        connection,
        path,
        "org.freedesktop.DBus.Properties",
        "Set",
        Some(&(interface, name, value.clone()).to_variant()),
    )
}

fn attempt_mutations_while_read_only(
    home: &Home,
    connection: &gio::DBusConnection,
    session: &str,
    existing: &str,
) {
    let _ro = ReadOnlyDir::lock(home.keyrings());
    assert!(
        create_item(
            connection,
            LOGIN,
            session,
            "Lost",
            &[("kind", "lost")],
            b"x"
        )
        .is_err()
    );
    assert!(
        call(
            connection,
            existing,
            ITEM,
            "SetSecret",
            Some(&Variant::tuple_from_iter([secret(
                session,
                b"second-secret"
            )])),
        )
        .is_err()
    );
    assert!(
        set_dbus_property(connection, existing, ITEM, "Label", &"Renamed".to_variant()).is_err()
    );
    let changed = std::collections::HashMap::from([("kind".to_owned(), "changed".to_owned())]);
    assert!(
        set_dbus_property(
            connection,
            existing,
            ITEM,
            "Attributes",
            &changed.to_variant(),
        )
        .is_err()
    );
    assert!(
        set_dbus_property(
            connection,
            LOGIN,
            COLLECTION,
            "Label",
            &"Renamed".to_variant()
        )
        .is_err()
    );
    assert!(call(connection, existing, ITEM, "Delete", None).is_err());
    assert!(
        call(
            connection,
            ROOT,
            SERVICE,
            "SetAlias",
            Some(&("work", object(LOGIN)).to_variant()),
        )
        .is_err()
    );
    assert_eq!(
        home.control(control::CHANGE, &[b"correct horse", b"other"]),
        control::FAILED
    );
}

#[test]
fn failed_save_rolls_back_in_memory_state() {
    let mut home = Home::new();
    assert_eq!(home.login("correct horse"), control::DONE);
    let connection = home.bus.connect();
    let session = plain_session(&connection);
    let existing = create_item(
        &connection,
        LOGIN,
        &session,
        "Original",
        &[("kind", "original")],
        b"first-secret",
    )
    .expect("seed item creates");

    attempt_mutations_while_read_only(&home, &connection, &session, &existing);

    assert_eq!(search(&connection, &[("kind", "lost")]), (vec![], vec![]));
    assert_eq!(
        search(&connection, &[("kind", "original")]),
        (vec![existing.clone()], vec![])
    );
    assert_eq!(
        search(&connection, &[("kind", "changed")]),
        (vec![], vec![])
    );
    assert_eq!(
        read_secret(&connection, &existing, &session),
        b"first-secret"
    );
    assert_eq!(
        property(&connection, &existing, ITEM, "Label").str(),
        Some("Original")
    );
    assert_eq!(
        property(&connection, LOGIN, COLLECTION, "Label").str(),
        Some("Login")
    );
    let alias_reply = call(
        &connection,
        ROOT,
        SERVICE,
        "ReadAlias",
        Some(&("work",).to_variant()),
    )
    .expect("ReadAlias succeeds");
    assert_eq!(alias_reply.child_value(0).str(), Some("/"));

    assert!(
        create_item(
            &connection,
            LOGIN,
            &session,
            "After",
            &[("kind", "after")],
            b"ok"
        )
        .is_ok()
    );
    home.restart();
    assert_eq!(home.login("correct horse"), control::DONE);
}

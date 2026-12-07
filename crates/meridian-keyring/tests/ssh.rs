//! The ssh agent as ssh, ssh-add and ssh-keygen use it: keys in `~/.ssh`
//! offered from their `.pub`, loaded on first use with the passphrase the
//! user types, or the one kept in the login keyring.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Output, Stdio},
};

use meridian_keyring::{askpass, control};
use meridian_testing::wait_until;

use crate::support::*;

const PASSPHRASE: &str = "correct horse";

fn ssh_home() -> Home {
    let mut home = Home::empty();
    let ssh = home.path("home").join(".ssh");
    fs::create_dir(&ssh).unwrap();
    for (name, passphrase) in [("locked", PASSPHRASE), ("open", "")] {
        let made = home
            .command("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-C"])
            .arg(format!("{name}@test"))
            .arg("-N")
            .arg(passphrase)
            .arg("-f")
            .arg(ssh.join(name))
            .status()
            .unwrap();
        assert!(made.success());
    }
    home.start();
    assert_eq!(home.login("login password"), control::DONE);
    home
}

fn key(home: &Home, name: &str) -> PathBuf {
    home.path("home").join(".ssh").join(name)
}

fn sign(home: &Home, name: &str) -> bool {
    let data = home.path("data").join("signed");
    fs::write(&data, "to sign").unwrap();
    let _ = fs::remove_file(data.with_extension("sig"));
    let signed = home
        .command("ssh-keygen")
        .args(["-Y", "sign", "-n", "test", "-f"])
        .arg(key(home, name).with_extension("pub"))
        .arg(&data)
        .output()
        .unwrap();
    if !signed.status.success() {
        return false;
    }
    let checked = home
        .command("ssh-keygen")
        .args(["-Y", "check-novalidate", "-n", "test", "-s"])
        .arg(data.with_extension("sig"))
        .stdin(fs::File::open(&data).unwrap())
        .output()
        .unwrap();
    checked.status.success()
}

fn ssh_add(home: &Home, arguments: &[&str]) -> Output {
    home.command("ssh-add").args(arguments).output().unwrap()
}

fn loaded(home: &Home) -> usize {
    meridian_keyring::ssh::held(&home.path("runtime").join("meridian/keyring/agent"))
        .map_or(0, |held| held.len())
}

#[test]
fn every_key_is_offered_before_it_is_loaded() {
    let home = ssh_home();
    let user = User::answering(&home, &[]);
    let listed = ssh_add(&home, &["-L"]);
    assert!(listed.status.success(), "{listed:?}");
    let listed = String::from_utf8(listed.stdout).unwrap();
    for name in ["locked", "open"] {
        let public = fs::read_to_string(key(&home, name).with_extension("pub")).unwrap();
        assert!(listed.contains(public.trim()), "{listed}");
    }
    assert!(user.asked().is_empty());
    assert_eq!(loaded(&home), 0);
}

#[test]
fn the_passphrase_is_asked_once_when_ssh_signs() {
    let home = ssh_home();
    let user = User::answering(&home, &[("yes", Some(PASSPHRASE))]);
    assert!(sign(&home, "locked"));
    assert_eq!(user.asked().len(), 1);
    assert!(
        user.text(0, "message").contains("locked@test"),
        "{:?}",
        user.asked()
    );
    assert!(!user.text(0, "choice-label").is_empty());
    assert!(sign(&home, "locked"));
    assert_eq!(user.asked().len(), 1);
    assert_eq!(loaded(&home), 1);
}

#[test]
fn a_key_without_a_passphrase_loads_without_asking() {
    let home = ssh_home();
    let user = User::answering(&home, &[]);
    assert!(sign(&home, "open"));
    assert!(user.asked().is_empty());
    assert_eq!(loaded(&home), 1);
}

#[test]
fn a_wrong_passphrase_is_asked_again() {
    let home = ssh_home();
    let user = User::answering(&home, &[("yes", Some("wrong")), ("yes", Some(PASSPHRASE))]);
    assert!(sign(&home, "locked"));
    assert_eq!(user.asked().len(), 2);
    assert_eq!(user.text(0, "warning"), "");
    assert!(!user.text(1, "warning").is_empty());
}

#[test]
fn giving_up_leaves_the_key_out() {
    let home = ssh_home();
    let user = User::answering(&home, &[("no", None)]);
    assert!(!sign(&home, "locked"));
    assert_eq!(user.asked().len(), 1);
    assert_eq!(loaded(&home), 0);
}

#[test]
fn the_prompt_goes_with_an_ssh_add_that_gave_up() {
    let home = ssh_home();
    let user = User::answering(&home, &[("wait", None), ("yes", Some(PASSPHRASE))]);
    let data = home.path("data").join("signed");
    fs::write(&data, "to sign").unwrap();
    let mut signing = home
        .command("ssh-keygen")
        .args(["-Y", "sign", "-n", "test", "-f"])
        .arg(key(&home, "locked").with_extension("pub"))
        .arg(&data)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the passphrase asked", || user.asked().len() == 1);
    // As when it stops waiting for the user.
    let askpass = askpass_asking_for(&key(&home, "locked")).expect("the askpass running");
    rustix::process::kill_process(askpass, rustix::process::Signal::TERM).unwrap();
    assert!(!signing.wait().unwrap().success());
    wait_until("the prompt stopped", || {
        !user.service.calls_to("StopPrompting").is_empty()
    });
    assert!(sign(&home, "locked"));
    assert_eq!(user.asked().len(), 2);
}

fn askpass_asking_for(key: &Path) -> Option<rustix::process::Pid> {
    let program = env!("CARGO_BIN_EXE_meridian-keyring").as_bytes();
    let key = key.as_os_str().as_bytes();
    fs::read_dir("/proc").ok()?.flatten().find_map(|entry| {
        let command = fs::read(entry.path().join("cmdline")).ok()?;
        let mut arguments = command.split(|&byte| byte == 0);
        let asking = arguments.next() == Some(program)
            && arguments.next()?.windows(key.len()).any(|part| part == key);
        asking
            .then(|| entry.file_name().to_str()?.parse().ok())
            .flatten()
            .and_then(rustix::process::Pid::from_raw)
    })
}

#[test]
fn a_kept_passphrase_unlocks_the_key_without_asking() {
    let mut home = ssh_home();
    let user = User::answering(&home, &[("keep", Some(PASSPHRASE))]);
    assert!(sign(&home, "locked"));
    assert_eq!(user.asked().len(), 1);
    let kept = home.secret_tool(&["search", "xdg:schema", "org.meridian.keyring.SshKey"], "");
    assert!(kept.contains("locked@test"), "{kept}");
    drop(user);
    home.restart();
    assert_eq!(home.login("login password"), control::DONE);
    let user = User::answering(&home, &[]);
    assert!(sign(&home, "locked"));
    assert!(user.asked().is_empty());
}

#[test]
fn a_key_added_to_be_confirmed_asks_each_use() {
    let home = ssh_home();
    let added = ssh_add(&home, &["-c", key(&home, "open").to_str().unwrap()]);
    assert!(added.status.success(), "{added:?}");
    let user = User::answering(&home, &[("yes", None), ("no", None)]);
    assert!(sign(&home, "open"));
    assert!(
        user.text(0, "description").contains("open"),
        "{:?}",
        user.asked()
    );
    assert!(!sign(&home, "open"));
    assert_eq!(user.asked().len(), 2);
}

#[test]
fn an_askpass_the_daemon_did_not_run_is_refused() {
    let home = ssh_home();
    let user = User::answering(&home, &[("yes", Some("anything"))]);
    let asked = home
        .command(env!("CARGO_BIN_EXE_meridian-keyring"))
        .arg("Enter passphrase for locked:")
        .env(
            askpass::VARIABLE,
            home.path("runtime").join("meridian/keyring/askpass"),
        )
        .output()
        .unwrap();
    assert!(!asked.status.success());
    assert!(asked.stdout.is_empty());
    assert!(user.asked().is_empty());
}

#[test]
fn settings_is_told_which_keys_are_loaded() {
    let home = ssh_home();
    let _user = User::answering(&home, &[]);
    let connection = home.bus.connect();
    let listed = || -> Vec<(String, String, bool)> {
        let reply = connection
            .call_sync(
                Some(NAME),
                meridian_keyring::ssh::KEYRING_PATH,
                meridian_keyring::ssh::KEYRING,
                "SshKeys",
                None,
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .unwrap();
        reply.child_value(0).get().unwrap()
    };
    let names: Vec<(String, bool)> = listed()
        .into_iter()
        .map(|(_, name, loaded)| (name, loaded))
        .collect();
    assert_eq!(
        names,
        [
            ("locked@test".to_owned(), false),
            ("open@test".to_owned(), false)
        ]
    );
    assert!(sign(&home, "open"));
    let open = listed()
        .into_iter()
        .find(|(_, name, _)| name == "open@test")
        .unwrap();
    assert_eq!(open.0, key(&home, "open").to_str().unwrap());
    assert!(open.2);
}

#[test]
fn a_key_locked_from_settings_is_asked_for_again() {
    let home = ssh_home();
    let user = User::answering(
        &home,
        &[("yes", Some(PASSPHRASE)), ("yes", Some(PASSPHRASE))],
    );
    assert!(sign(&home, "locked"));
    assert_eq!(user.asked()[0]["choice-chosen"].get::<bool>(), Some(false));
    let connection = home.bus.connect();
    connection
        .call_sync(
            Some(NAME),
            meridian_keyring::ssh::KEYRING_PATH,
            meridian_keyring::ssh::KEYRING,
            "LockSshKey",
            Some(&glib::prelude::ToVariant::to_variant(&(key(
                &home, "locked",
            )
            .to_str()
            .unwrap(),))),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .unwrap();
    assert_eq!(loaded(&home), 0);
    assert!(sign(&home, "locked"));
    assert_eq!(user.asked().len(), 2);
}

fn spawn_sign(home: &Home, name: &str) -> std::process::Child {
    let data = home.path("data").join("signed");
    fs::write(&data, "to sign").expect("sign payload writes");
    let _ = fs::remove_file(data.with_extension("sig"));
    home.command("ssh-keygen")
        .args(["-Y", "sign", "-n", "test", "-f"])
        .arg(key(home, name).with_extension("pub"))
        .arg(&data)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("ssh-keygen spawns")
}

fn ping_daemon(connection: &gio::DBusConnection) -> std::time::Duration {
    let started = std::time::Instant::now();
    call(connection, ROOT, "org.freedesktop.DBus.Peer", "Ping", None).expect("daemon answers Ping");
    started.elapsed()
}

fn assert_unblocked_during_confirmation<T: Send + 'static>(
    home: &Home,
    user: &User,
    ping_bus: &gio::DBusConnection,
    release: &std::sync::mpsc::Sender<()>,
    label: &str,
    in_flight: impl FnOnce() -> T + Send + 'static,
) -> T {
    let expected = user.asked().len() + 1;
    let mut signing = spawn_sign(home, "open");
    wait_until("confirmation asked", || user.asked().len() == expected);
    let call_thread = std::thread::spawn(in_flight);
    std::thread::sleep(std::time::Duration::from_millis(150));
    let ping_elapsed = ping_daemon(ping_bus);
    let answer_started = std::time::Instant::now();
    release.send(()).expect("release confirmation");
    assert!(
        signing.wait().expect("confirmed sign exits").success(),
        "{label}: confirmed sign failed"
    );
    let answer_elapsed = answer_started.elapsed();
    let outcome = call_thread.join().expect("D-Bus call thread joins");
    assert!(
        ping_elapsed < std::time::Duration::from_millis(500),
        "{label} stalled the main loop for {ping_elapsed:?}"
    );
    assert!(
        answer_elapsed < std::time::Duration::from_millis(500),
        "{label} stalled confirmation completion for {answer_elapsed:?}"
    );
    outcome
}

#[test]
fn ssh_key_calls_do_not_stall_a_pending_confirmation() {
    let home = ssh_home();
    let open_path = key(&home, "open")
        .to_str()
        .expect("open key path is UTF-8")
        .to_owned();
    let added = ssh_add(&home, &["-c", &open_path]);
    assert!(added.status.success(), "{added:?}");

    let (release, gate) = std::sync::mpsc::channel();
    let user = User::answering_when(&home, &[("yes", None), ("yes", None)], gate);
    let ping_bus = home.bus.connect();
    let list_bus = home.bus.connect();
    let lock_bus = home.bus.connect();
    // Warm caller identity lookup on test connections before measuring latency.
    let _ = ping_daemon(&ping_bus);
    let _ = ping_daemon(&list_bus);
    let _ = ping_daemon(&lock_bus);

    let listed = assert_unblocked_during_confirmation(
        &home,
        &user,
        &ping_bus,
        &release,
        "SshKeys",
        move || {
            let reply = call(
                &list_bus,
                meridian_keyring::ssh::KEYRING_PATH,
                meridian_keyring::ssh::KEYRING,
                "SshKeys",
                None,
            )
            .expect("SshKeys succeeds");
            reply
                .child_value(0)
                .get::<Vec<(String, String, bool)>>()
                .expect("SshKeys returns key tuples")
        },
    );
    assert!(
        listed
            .iter()
            .any(|(path, _, is_loaded)| path == &open_path && *is_loaded),
        "SshKeys missed the loaded key: {listed:?}"
    );

    let lock_path = open_path;
    let lock_outcome = assert_unblocked_during_confirmation(
        &home,
        &user,
        &ping_bus,
        &release,
        "LockSshKey",
        move || {
            call(
                &lock_bus,
                meridian_keyring::ssh::KEYRING_PATH,
                meridian_keyring::ssh::KEYRING,
                "LockSshKey",
                Some(&glib::prelude::ToVariant::to_variant(&(lock_path,))),
            )
        },
    );
    assert!(
        lock_outcome.is_ok(),
        "LockSshKey failed during confirmation: {lock_outcome:?}"
    );
    assert_eq!(loaded(&home), 0);
}

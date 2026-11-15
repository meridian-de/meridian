//! Screen time: how long each app is in front, kept in a keyfile while the
//! user keeps it, not while the session is locked, and forgotten once they
//! stop.

use crate::support;
use std::{path::Path, thread, time::Duration};

use support::{Session, Solid, locker::Locker, solid::Running, wait_until};

const TOTAL: &str = "total";

fn keeping(file: &Path) -> Session {
    let file = file.to_owned();
    Session::configured(move |config| {
        config.screen_time = Some(file);
        config.desktop.behaviour.screen_time = true;
    })
}

fn open(session: &Session, app: &str) -> Running {
    session
        .open_window(Solid::new(app, 0xFF0000).size(300, 200))
        .0
}

fn kept(file: &Path, app: &str) -> Option<u64> {
    let keyfile = glib::KeyFile::new();
    keyfile
        .load_from_file(file, glib::KeyFileFlags::NONE)
        .ok()?;
    let today = glib::DateTime::now_local().ok()?.format("%F").ok()?;
    keyfile.uint64(&today, app).ok()
}

fn lock(session: &Session) -> Locker {
    let locker = Locker::lock(session.connect(), 0xC01C28);
    locker.wait_locked();
    locker
}

#[test]
fn the_time_an_app_is_in_front_is_kept() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("state/screen-time");
    let session = keeping(&file);
    let _mail = open(&session, "org.example.Mail");
    thread::sleep(Duration::from_millis(1200));
    let _web = open(&session, "org.example.Web");
    let _locker = lock(&session);
    wait_until(
        || kept(&file, "org.example.Mail") >= Some(1) && kept(&file, TOTAL) >= Some(1),
        "the mail app's time kept",
    );
    assert_eq!(kept(&file, "org.example.Web").unwrap_or(0), 0);
}

#[test]
fn an_app_coming_to_the_front_writes_nothing_down() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("screen-time");
    let session = keeping(&file);
    let _mail = open(&session, "org.example.Mail");
    thread::sleep(Duration::from_millis(1200));
    let _web = open(&session, "org.example.Web");
    session.settle();
    thread::sleep(Duration::from_millis(500));
    assert!(!file.exists(), "written down as an app came to the front");
}

#[test]
fn time_locked_is_not_counted() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("screen-time");
    let session = keeping(&file);
    let _mail = open(&session, "org.example.Mail");
    let locker = Locker::lock(session.connect(), 0xC01C28);
    locker.wait_locked();
    thread::sleep(Duration::from_millis(1500));
    locker.unlock();
    session.settle();
    let _web = open(&session, "org.example.Web");
    wait_until(|| kept(&file, TOTAL).is_some(), "the time kept");
    assert_eq!(kept(&file, TOTAL), Some(0));
}

#[test]
fn stopping_forgets_what_was_kept() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("screen-time");
    let session = keeping(&file);
    let _mail = open(&session, "org.example.Mail");
    thread::sleep(Duration::from_millis(1200));
    let _web = open(&session, "org.example.Web");
    let locker = lock(&session);
    wait_until(|| file.exists(), "the time kept");
    locker.unlock();
    session.settle();
    session.change_settings(|desktop| desktop.behaviour.screen_time = false);
    session.settle();
    wait_until(|| !file.exists(), "the time forgotten");
}

//! The desktop's icons: a program of their own that the setting starts and
//! stops, and that comes back with a growing wait when it keeps ending.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

mod support;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use support::{Session, wait_until};

fn program(directory: &Path, lasts: Option<&str>) -> (PathBuf, PathBuf) {
    let script = directory.join("icons");
    let starts = directory.join("starts");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\necho \"$$ $(date +%s%N)\" >> {}\nexec sleep {} >/dev/null 2>&1 </dev/null\n",
            starts.display(),
            lasts.unwrap_or("1000")
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    (script, starts)
}

fn started(starts: &Path) -> Vec<(u32, u64)> {
    fs::read_to_string(starts)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (pid, time) = line.split_once(' ')?;
            Some((pid.parse().ok()?, time.parse().ok()?))
        })
        .collect()
}

fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
        && fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|stat| !stat.contains(") Z ") && !stat.contains(") X "))
}

fn with_icons(program: &Path, on: bool) -> Session {
    let program = program.to_owned();
    Session::configured(move |config| {
        config.desktop.behaviour.desktop_icons = on;
        config.desktop_icons_program = Some(program);
    })
}

#[test]
fn the_setting_starts_and_stops_the_program() {
    let directory = tempfile::tempdir().unwrap();
    let (script, starts) = program(directory.path(), None);
    let session = with_icons(&script, true);
    wait_until(|| started(&starts).len() == 1, "the icons started");
    let (pid, _) = started(&starts)[0];
    assert!(alive(pid));

    session.change_settings(|desktop| desktop.behaviour.desktop_icons = false);
    wait_until(|| !alive(pid), "the icons stopped");
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(started(&starts).len(), 1, "not started again");

    session.change_settings(|desktop| desktop.behaviour.desktop_icons = true);
    wait_until(|| started(&starts).len() == 2, "the icons started again");
    let (again, _) = started(&starts)[1];
    assert!(alive(again));
}

#[test]
fn with_the_setting_off_nothing_starts() {
    let directory = tempfile::tempdir().unwrap();
    let (script, starts) = program(directory.path(), None);
    let _session = with_icons(&script, false);
    std::thread::sleep(Duration::from_secs(1));
    assert!(started(&starts).is_empty());
}

#[test]
fn the_login_screen_starts_none_whatever_the_setting() {
    let directory = tempfile::tempdir().unwrap();
    let (script, starts) = program(directory.path(), None);
    let _session = Session::configured(move |config| {
        config.desktop_icons = false;
        config.desktop.behaviour.desktop_icons = true;
        config.desktop_icons_program = Some(script);
    });
    std::thread::sleep(Duration::from_secs(1));
    assert!(started(&starts).is_empty());
}

#[test]
fn a_program_that_is_not_installed_is_not_started_and_nothing_else_suffers() {
    let directory = tempfile::tempdir().unwrap();
    let session = with_icons(&directory.path().join("no-such-program"), true);
    std::thread::sleep(Duration::from_secs(1));
    assert!(session.alive());
}

#[test]
fn a_program_that_keeps_ending_comes_back_after_longer_and_longer() {
    let directory = tempfile::tempdir().unwrap();
    let (script, starts) = program(directory.path(), Some("0"));
    let began = Instant::now();
    let session = with_icons(&script, true);
    wait_until(|| started(&starts).len() >= 4, "four starts");
    let times: Vec<u64> = started(&starts).iter().map(|&(_, time)| time).collect();
    let gaps: Vec<u64> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert!(
        gaps[1] > gaps[0] + 300_000_000 && gaps[2] > gaps[1] + 300_000_000,
        "the waits do not grow: {gaps:?} after {:?}",
        began.elapsed()
    );

    session.change_settings(|desktop| desktop.behaviour.desktop_icons = false);
    session.settle();
    let count = started(&starts).len();
    std::thread::sleep(Duration::from_millis(2500));
    assert!(
        started(&starts).len() <= count + 1,
        "turned off, it goes on starting"
    );
}

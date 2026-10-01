//! How many files Meridian keeps open: the limit is the whole process's, so
//! its one test is alone here.

mod support;

use std::fs;

use meridian::settings::{Action, Shortcut, parse_accelerator};
use rustix::process::{Resource, Rlimit};
use support::{Session, Solid, wait_until};

#[test]
fn many_windows_open_past_the_session_s_limit_on_open_files_and_what_it_runs_keeps_that_limit() {
    let low = Rlimit {
        current: Some(256),
        ..rustix::process::getrlimit(Resource::Nofile)
    };
    rustix::process::setrlimit(Resource::Nofile, low).unwrap();
    let session = Session::start();
    let clients: Vec<_> = (0..80)
        .map(|n| {
            session
                .open_window(Solid::new(&format!("window {n}"), 0xFF0000))
                .0
        })
        .collect();
    assert_eq!(session.windows().len(), clients.len());

    let directory = tempfile::tempdir().unwrap();
    let limits = directory.path().join("limits");
    session.change_settings(|desktop| {
        let (modifiers, keysym) = parse_accelerator("<Super>b").unwrap();
        desktop.input.shortcuts.push(Shortcut {
            modifiers,
            keysym,
            action: Action::Command(format!("ulimit -Sn > {}", limits.display())),
        });
    });
    session.chord(&["Super_L", "b"]);
    wait_until(
        || fs::read_to_string(&limits).is_ok_and(|limit| limit.ends_with('\n')),
        "the command's limit",
    );
    assert_eq!(fs::read_to_string(&limits).unwrap(), "256\n");
}

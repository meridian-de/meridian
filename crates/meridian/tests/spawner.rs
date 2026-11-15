//! What Meridian runs, started by its spawner once the loop runs at realtime
//! priority. Only one test here runs the loop so: the time limit is the
//! whole process's, and a spawner started after it would have it too.

use crate::support;
use std::{fs, io, os::fd::OwnedFd};

use meridian::{
    settings::{Action, Shortcut, parse_accelerator},
    spawner::{self, Program, Spawner},
};
use rustix::process::{Pid, Signal, kill_process};
use support::{Session, wait_until};

#[test]
fn what_meridian_runs_has_no_time_limit_of_its_realtime_loop() {
    let directory = tempfile::tempdir().unwrap();
    let limits = directory.path().join("limits");
    let session = Session::configured(|config| {
        config.realtime = true;
        config.spawner = Some(env!("CARGO_BIN_EXE_meridian").into());
        // No rtkit to ask.
        config.environment.push((
            "DBUS_SYSTEM_BUS_ADDRESS".into(),
            format!("unix:path={}", directory.path().join("no-bus").display()).into(),
        ));
    });
    session.change_settings(|desktop| {
        let (modifiers, keysym) = parse_accelerator("<Super>b").unwrap();
        desktop.input.shortcuts.push(Shortcut {
            modifiers,
            keysym,
            action: Action::Command(format!(
                "grep 'Max realtime timeout' /proc/self/limits > {}",
                limits.display()
            )),
        });
    });
    session.chord(&["Super_L", "b"]);
    wait_until(
        || fs::read_to_string(&limits).is_ok_and(|limit| limit.ends_with('\n')),
        "the command's limits",
    );
    let limit = fs::read_to_string(&limits).unwrap();
    assert!(
        limit.split_whitespace().nth(3) == Some("unlimited"),
        "{limit}"
    );
}

#[test]
fn a_program_is_handed_its_descriptors_from_3_on() {
    let spawner = Spawner::start(env!("CARGO_BIN_EXE_meridian").as_ref()).unwrap();
    for spawner in [Some(&spawner), None] {
        let directory = tempfile::tempdir().unwrap();
        let (first, second) = (directory.path().join("a"), directory.path().join("b"));
        let fds = [&first, &second].map(|path| OwnedFd::from(fs::File::create(path).unwrap()));
        let seen = directory.path().join("seen");
        let program = Program {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!(
                    "readlink /proc/self/fd/3 /proc/self/fd/4 > {}",
                    seen.display()
                )
                .into(),
            ],
            fds: fds.into(),
            ..Program::default()
        };
        spawner::run(spawner, program).unwrap().wait();
        assert_eq!(
            fs::read_to_string(&seen).unwrap(),
            format!("{}\n{}\n", first.display(), second.display())
        );
    }
}

fn sh(script: String) -> Program {
    Program {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        ..Program::default()
    }
}

#[test]
fn a_spawner_slow_to_answer_runs_nothing_twice_and_stays_in_use() {
    let spawner = Spawner::start(env!("CARGO_BIN_EXE_meridian").as_ref()).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let (parent, ran) = (
        directory.path().join("parent"),
        directory.path().join("ran"),
    );
    let parent_of = |spawner| {
        spawner::run(spawner, sh(format!("echo $PPID > {}", parent.display())))
            .unwrap()
            .wait();
        fs::read_to_string(&parent)
            .unwrap()
            .trim()
            .parse::<i32>()
            .unwrap()
    };
    let pid = parent_of(Some(&spawner));
    let stopped = Pid::from_raw(pid).unwrap();

    kill_process(stopped, Signal::STOP).unwrap();
    let late = spawner::run(
        Some(&spawner),
        sh(format!("echo late >> {}", ran.display())),
    );
    kill_process(stopped, Signal::CONT).unwrap();
    assert_eq!(
        late.err().map(|error| error.kind()),
        Some(io::ErrorKind::TimedOut)
    );

    assert_eq!(parent_of(Some(&spawner)), pid);
    wait_until(|| fs::read_to_string(&ran).is_ok(), "the late program run");
    assert_eq!(fs::read_to_string(&ran).unwrap(), "late\n");
}

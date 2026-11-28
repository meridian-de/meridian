//! What the `meridian` command asks beyond windows and workspaces: actions
//! as shortcuts run them, displays turned dark, the shortcuts and window
//! rules there are, and programs started.

use crate::support;
use std::time::{Duration, Instant};

use meridian::{
    control::{Action, PointerAction, Request, Response, ShortcutInfo},
    settings::WindowRule,
};

use support::{Session, Solid};

#[test]
fn an_action_runs_as_its_shortcut_does() {
    let session = Session::start();
    let (_client, window) = session.open_window(Solid::new("acted", 0xFF0000));
    session.settle();
    session.request(Request::Action(Action::ToggleFullscreen));
    session.settle();
    assert!(session.window(window.id).fullscreen);
    match session.request(Request::Actions) {
        Response::Actions(names) => {
            assert!(names.contains(&"tile left|right".to_owned()), "{names:?}");
        }
        other => panic!("not the actions: {other:?}"),
    }
}

#[test]
fn displays_turned_dark_light_again_on_input() {
    let session = Session::start();
    session.request(Request::OutputPower {
        output: None,
        on: false,
    });
    assert!(session.outputs().iter().all(|output| !output.powered));
    session.request(Request::Pointer(PointerAction::MoveBy { dx: 5.0, dy: 0.0 }));
    assert!(session.outputs().iter().all(|output| output.powered));
    assert_eq!(
        session
            .ask(Request::OutputPower {
                output: Some("HDMI-9".to_owned()),
                on: false,
            })
            .recv()
            .unwrap(),
        Response::Error("no output named HDMI-9 is on".to_owned())
    );
}

#[test]
fn the_shortcuts_are_listed_with_their_keys() {
    let session = Session::start();
    let Response::Shortcuts(shortcuts) = session.request(Request::Shortcuts) else {
        panic!("not the shortcuts");
    };
    assert!(
        shortcuts.contains(&ShortcutInfo {
            keys: "Super+Return".to_owned(),
            action: "terminal".to_owned(),
        }),
        "{shortcuts:?}"
    );
}

#[test]
fn the_rules_are_listed_with_the_windows_they_match() {
    let session = Session::start();
    session.change_settings(|desktop| {
        desktop.window_rules = vec![WindowRule {
            app_id: "ruled".to_owned(),
            above: true,
            workspace: Some(1),
            ..WindowRule::default()
        }];
    });
    let (_ruled, window) = session.open_window(Solid::new("ruled", 0xFF0000));
    let (_other, _) = session.open_window(Solid::new("other", 0x0000FF));
    let Response::Rules(rules) = session.request(Request::Rules) else {
        panic!("not the rules");
    };
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].does, ["workspace 1", "above"]);
    assert_eq!(rules[0].windows, [window.id]);
}

#[test]
fn a_program_is_started_with_its_arguments_as_they_are() {
    let session = Session::start();
    let directory = tempfile::tempdir().unwrap();
    let written = directory.path().join("it's written");
    session.request(Request::Spawn(vec![
        "sh".to_owned(),
        "-c".to_owned(),
        "printf '%s' \"$1\" > \"$2\"".to_owned(),
        "sh".to_owned(),
        "two words".to_owned(),
        written.to_string_lossy().into_owned(),
    ]));
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::fs::read_to_string(&written).unwrap_or_default() != "two words" {
        assert!(Instant::now() < deadline, "nothing was written");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_wait_ending_past_any_time_is_refused() {
    let session = Session::start();
    for request in [
        Request::WaitIdle {
            timeout: Duration::MAX,
        },
        Request::WaitWindow {
            pattern: "nowhere".to_owned(),
            timeout: Duration::MAX,
        },
    ] {
        let answer = session.answer(request);
        assert!(matches!(answer, Response::Error(_)), "{answer:?}");
    }
    assert!(session.alive());
}

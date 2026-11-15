use crate::support;
use std::time::Duration;

use meridian::WindowId;
use meridian::control::{Event, OutputChange, Request, Switch, WindowChange, WorkspaceTarget};

use support::{Session, Solid};

#[test]
fn subscribers_hear_windows_open_take_focus_and_close() {
    let session = Session::start();
    let events = session.subscribe(&["window"]);
    let (_client, window) = session.open_window(Solid::new("watched", 0xFF0000));
    session.request(Request::Close(window.id));
    session.wait_count(0);

    let mut changes = Vec::new();
    while let Ok(Event::Window {
        change,
        window: seen,
    }) = events.recv_timeout(Duration::from_secs(5))
    {
        assert_eq!(seen.id, window.id);
        changes.push(change);
        if change == WindowChange::Close {
            break;
        }
    }
    assert_eq!(changes.first(), Some(&WindowChange::Open));
    assert!(changes.contains(&WindowChange::Focus), "{changes:?}");
    assert_eq!(changes.last(), Some(&WindowChange::Close));
}

fn heard(events: &std::sync::mpsc::Receiver<Event>) -> Vec<Event> {
    let mut heard = Vec::new();
    while let Ok(event) = events.recv_timeout(Duration::from_millis(500)) {
        heard.push(event);
    }
    heard
}

fn window_changes(events: &[Event], id: WindowId) -> Vec<WindowChange> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Window { change, window } if window.id == id => Some(*change),
            _ => None,
        })
        .collect()
}

#[test]
fn subscribers_hear_a_window_change_state_workspace_and_place() {
    let session = Session::start();
    // Keeps the first workspace there once the watched window leaves it.
    let (_stays, _) = session.open_window(Solid::new("stays", 0x00FF00));
    let (_client, window) = session.open_window(Solid::new("watched", 0xFF0000).size(200, 100));
    session.settle();
    let events = session.subscribe(&["window"]);
    // Nothing is told before there is a change.
    session.settle();
    session.request(Request::Maximize(window.id, Switch::On));
    session.settle();
    session.request(Request::Maximize(window.id, Switch::Off));
    session.settle();
    session.move_window(window.id, 40, 50);
    session.settle();
    session.request(Request::MoveToWorkspace {
        window: window.id,
        workspace: WorkspaceTarget::Number(2),
    });
    session.settle();
    let changes = window_changes(&heard(&events), window.id);
    assert!(changes.contains(&WindowChange::State), "{changes:?}");
    assert!(changes.contains(&WindowChange::Frame), "{changes:?}");
    assert!(changes.contains(&WindowChange::Workspace), "{changes:?}");
    assert!(!changes.contains(&WindowChange::Open), "{changes:?}");
}

#[test]
fn subscribers_hear_only_the_kinds_and_changes_they_name() {
    let session = Session::start();
    let events = session.subscribe(&["window:open", "workspace", "overview", "output"]);
    let (_client, window) = session.open_window(Solid::new("watched", 0xFF0000));
    session.settle();
    session.request(Request::Workspaces(Some(2)));
    session.settle();
    session.request(Request::Overview(Some(Switch::On)));
    session.settle();
    session.request(Request::Plug {
        name: None,
        mode: None,
    });
    session.settle();
    let heard = heard(&events);
    assert_eq!(window_changes(&heard, window.id), [WindowChange::Open]);
    assert!(
        heard.iter().any(|event| matches!(
            event,
            Event::Workspace { workspace } if workspace.active == 2
        )),
        "{heard:?}"
    );
    assert!(heard.contains(&Event::Overview { open: true }), "{heard:?}");
    assert!(
        heard.iter().any(|event| matches!(
            event,
            Event::Output {
                change: OutputChange::Added,
                ..
            }
        )),
        "{heard:?}"
    );
}

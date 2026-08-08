mod support;

use std::time::Duration;

use meridian::control::{Event, Request, WindowChange};

use support::{Session, Solid};

#[test]
fn subscribers_hear_windows_open_take_focus_and_close() {
    let session = Session::start();
    let events = session.subscribe();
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

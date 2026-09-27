//! Windows opening as large as, and where, the last window of their app
//! was, within a run and from one run to the next.

mod support;

use std::path::Path;

use meridian::control::{Request, Switch};

use support::{Session, Solid, frame, solid::Running};

fn remembering(file: &Path) -> Session {
    let file = file.to_owned();
    Session::configured(move |config| config.places = Some(file))
}

fn kept() -> Solid {
    Solid::new("kept", 0xFF0000).size(300, 200)
}

fn placed(session: &Session, at: (i32, i32), size: (i32, i32)) -> (Running, meridian::WindowId) {
    let (client, window) = session.open_window(kept());
    session.move_window(window.id, at.0, at.1);
    session.request(Request::Resize {
        window: window.id,
        width: size.0,
        height: size.1,
    });
    session.settle();
    (client, window.id)
}

fn close(session: &Session, client: Running, id: meridian::WindowId) {
    let left = session.windows().len() - 1;
    session.request(Request::Close(id));
    drop(client);
    session.wait_count(left);
}

#[test]
fn a_window_opens_as_large_and_where_the_last_of_its_app_was() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("state/window-places");
    let session = remembering(&file);
    let (client, id) = placed(&session, (100, 80), (500, 390));
    close(&session, client, id);
    assert!(file.exists(), "nothing kept in {}", file.display());

    let (_client, window) = session.open_window(kept());
    session.settle();
    assert_eq!(frame(&session.window(window.id)), (100, 80, 500, 390));
    let (_other, other) = session.open_window(Solid::new("other", 0x0000FF).size(300, 200));
    assert_eq!((other.width, other.height), (300, 240));
}

#[test]
fn a_second_window_of_an_app_opens_where_new_windows_do() {
    let folder = tempfile::tempdir().unwrap();
    let session = remembering(&folder.path().join("window-places"));
    let (client, id) = placed(&session, (100, 80), (500, 390));
    close(&session, client, id);

    let (_first, first) = session.open_window(kept());
    let _second = session.open(kept());
    session.wait_count(2);
    session.settle();
    let second = session
        .windows()
        .into_iter()
        .find(|window| window.id != first.id)
        .unwrap();
    assert_eq!(frame(&session.window(first.id)), (100, 80, 500, 390));
    let (width, height) = session.size;
    assert_eq!(
        frame(&second),
        ((width - 500) / 2, (height - 390) / 2, 500, 390)
    );
}

#[test]
fn where_windows_are_is_kept_from_one_run_to_the_next() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("window-places");
    let session = remembering(&file);
    let (client, id) = placed(&session, (60, 50), (420, 300));
    session.maximize(id, Switch::On);
    session.settle();
    // Quit with the window still open.
    drop(session);
    drop(client);

    let session = remembering(&file);
    let (_client, window) = session.open_window(kept());
    session.settle();
    // Maximized again, over all the screen as windows tiling at the edges
    // are.
    let (width, height) = session.size;
    assert_eq!(
        frame(&session.window(window.id)),
        (8, 8, width - 16, height - 16)
    );
    session.maximize(window.id, Switch::Off);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), (60, 50, 420, 300));
}

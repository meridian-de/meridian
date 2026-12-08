//! Windows opening as large as the last window of their app was, and
//! maximized when it was, within a run and from one run to the next, where
//! new windows open.

use crate::support;
use std::path::Path;

use meridian::control::{Request, Switch, WindowInfo};

use support::{Session, Solid, frame, solid::Running, wait_until};

fn remembering(file: &Path) -> Session {
    let file = file.to_owned();
    Session::configured(move |config| config.window_sizes = Some(file))
}

fn kept() -> Solid {
    Solid::new("kept", 0xFF0000).size(300, 200)
}

fn placed_window(
    session: &Session,
    client: Solid,
    at: (i32, i32),
    size: (i32, i32),
) -> (Running, meridian::WindowId) {
    let (client, window) = session.open_window(client);
    session.move_window(window.id, at.0, at.1);
    session.request(Request::Resize {
        window: window.id,
        width: size.0,
        height: size.1,
    });
    session.settle();
    (client, window.id)
}

fn placed(session: &Session, at: (i32, i32), size: (i32, i32)) -> (Running, meridian::WindowId) {
    placed_window(session, kept(), at, size)
}

fn open_next(
    session: &Session,
    client: Solid,
    seen: &[meridian::WindowId],
) -> (Running, WindowInfo) {
    let running = session.open(client);
    session.wait_count(seen.len() + 1);
    session.settle();
    let window = session
        .windows()
        .into_iter()
        .find(|window| !seen.contains(&window.id))
        .expect("opened window");
    (running, window)
}

fn close(session: &Session, client: Running, id: meridian::WindowId) {
    let left = session.windows().len() - 1;
    session.request(Request::Close(id));
    drop(client);
    session.wait_count(left);
}

fn centred(session: &Session, (width, height): (i32, i32)) -> (i32, i32, i32, i32) {
    let (screen_width, screen_height) = session.size;
    (
        (screen_width - width) / 2,
        (screen_height - height) / 2,
        width,
        height,
    )
}

#[test]
fn a_window_opens_as_large_as_the_last_of_its_app_was_in_the_middle() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("state/window-sizes");
    let session = remembering(&file);
    let (client, id) = placed(&session, (100, 80), (500, 390));
    close(&session, client, id);
    // Written on a thread of its own.
    wait_until(
        || file.exists(),
        &format!("anything kept in {}", file.display()),
    );

    let (_client, window) = session.open_window(kept());
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        centred(&session, (500, 390))
    );
    let (_other, other) = session.open_window(Solid::new("other", 0x0000FF).size(300, 200));
    assert_eq!((other.width, other.height), (300, 240));
}

#[test]
fn a_window_maximized_as_meridian_quit_opens_maximized_the_next_time() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("window-sizes");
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
    // Over all the screen as windows tiling at the edges are.
    let (width, height) = session.size;
    assert_eq!(
        frame(&session.window(window.id)),
        (8, 8, width - 16, height - 16)
    );
    session.maximize(window.id, Switch::Off);
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        centred(&session, (420, 300))
    );
}

#[test]
fn a_second_window_of_an_app_last_maximized_opens_as_large_as_it_was() {
    let folder = tempfile::tempdir().unwrap();
    let session = remembering(&folder.path().join("window-sizes"));
    let (client, id) = placed(&session, (60, 50), (420, 300));
    session.maximize(id, Switch::On);
    session.settle();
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
    let (width, height) = session.size;
    assert_eq!(
        frame(&session.window(first.id)),
        (8, 8, width - 16, height - 16)
    );
    assert_eq!(frame(&second), centred(&session, (420, 300)));
}

#[test]
fn a_modal_dialog_opens_at_its_own_size_whatever_the_last_one_had() {
    let folder = tempfile::tempdir().unwrap();
    let session = remembering(&folder.path().join("window-sizes"));
    let (client, first) = session.open_window(kept().modal());
    session.request(Request::Resize {
        window: first.id,
        width: 500,
        height: 390,
    });
    session.settle();
    close(&session, client, first.id);

    let (_client, window) = session.open_window(kept().modal());
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        centred(&session, (300, 240))
    );
}

#[test]
fn an_app_whose_window_was_maximized_since_it_opened_keeps_no_maximized_size() {
    let folder = tempfile::tempdir().unwrap();
    let session = remembering(&folder.path().join("window-sizes"));
    let (client, window) = session.open_window(kept().maximized_at_start().keeping_size());
    session.settle();
    close(&session, client, window.id);

    let (_client, window) = session.open_window(kept());
    session.settle();
    session.maximize(window.id, Switch::Off);
    session.settle();
    let (width, height) = session.size;
    let (w, h) = (width * 2 / 3, height * 2 / 3);
    assert_eq!(
        frame(&session.window(window.id)),
        ((width - w) / 2, (height - h) / 2, w, h)
    );
}

#[test]
fn a_window_of_an_app_last_maximized_is_maximized_when_it_first_shows() {
    let folder = tempfile::tempdir().unwrap();
    let session = remembering(&folder.path().join("window-sizes"));
    let (client, id) = placed(&session, (60, 50), (420, 300));
    session.maximize(id, Switch::On);
    session.settle();
    close(&session, client, id);

    let _client = session.open(kept());
    let shown = session.wait_window("kept");
    let (width, height) = session.size;
    assert_eq!(frame(&shown), (8, 8, width - 16, height - 16));
}

#[test]
fn a_window_maximized_since_it_opened_leaves_its_app_no_size() {
    let folder = tempfile::tempdir().unwrap();
    let session = remembering(&folder.path().join("window-sizes"));
    let (client, window) = session.open_window(kept().maximized_at_start());
    session.settle();
    close(&session, client, window.id);

    // Maximized as the last one was, and the next beside it at its own size.
    let (_first, _) = session.open_window(kept());
    let _second = session.open(kept());
    session.wait_count(2);
    session.settle();
    let second = session
        .windows()
        .into_iter()
        .find(|window| !window.maximized)
        .expect("the second window, floating");
    assert_eq!(frame(&second), centred(&session, (300, 240)));
}

#[test]
fn a_window_of_a_fixed_size_keeps_it_whatever_its_app_s_last_was() {
    let folder = tempfile::tempdir().unwrap();
    let session = remembering(&folder.path().join("window-sizes"));
    let (client, id) = placed(&session, (60, 50), (500, 390));
    close(&session, client, id);

    let (_client, window) = session.open_window(kept().min_size(300, 200).max_size(300, 200));
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        centred(&session, (300, 240))
    );
}

#[test]
fn an_app_id_that_cannot_be_a_keyfile_group_is_not_kept() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("window-sizes");
    let session = remembering(&file);
    let (client, id) = placed(&session, (100, 80), (500, 390));
    close(&session, client, id);
    wait_until(|| file.exists(), "kept written");

    let bad = || Solid::new("bad]app", 0x00FF00).size(300, 200);
    let (client, bad_window) = session.open_window(bad());
    session.request(Request::Resize {
        window: bad_window.id,
        width: 460,
        height: 350,
    });
    session.settle();
    close(&session, client, bad_window.id);

    let (client, reopened_bad) = session.open_window(bad());
    session.settle();
    assert_eq!(
        frame(&session.window(reopened_bad.id)),
        centred(&session, (300, 240))
    );
    drop(client);
    drop(session);

    let written = std::fs::read_to_string(&file).unwrap();
    assert!(!written.contains("bad]app"), "unexpected group:\n{written}");

    let reloaded = remembering(&file);
    let (_client, window) = reloaded.open_window(kept());
    reloaded.settle();
    assert_eq!(
        frame(&reloaded.window(window.id)),
        centred(&reloaded, (500, 390))
    );
}

#[test]
fn tagged_windows_of_one_app_keep_separate_sizes_across_restarts() {
    let folder = tempfile::tempdir().expect("temp dir");
    let file = folder.path().join("window-sizes");
    let session = remembering(&file);

    let (client, id) = placed_window(&session, kept(), (80, 60), (500, 390));
    close(&session, client, id);
    let (client, id) = placed_window(&session, kept().tagged("inspector"), (80, 60), (420, 310));
    close(&session, client, id);
    let (client, id) = placed_window(&session, kept().tagged("palette"), (80, 60), (360, 280));
    close(&session, client, id);
    wait_until(|| file.exists(), "window sizes written");
    drop(session);

    let written = std::fs::read_to_string(&file).expect("read window sizes");
    assert!(written.contains("[kept]\n"), "missing untagged:\n{written}");
    assert!(
        written.contains("[kept:inspector]\n"),
        "missing inspector:\n{written}"
    );
    assert!(
        written.contains("[kept:palette]\n"),
        "missing palette:\n{written}"
    );

    let reloaded = remembering(&file);
    let (_main, main) = reloaded.open_window(kept());
    assert_eq!(
        frame(&reloaded.window(main.id)),
        centred(&reloaded, (500, 390))
    );

    let (_inspector, inspector) = open_next(&reloaded, kept().tagged("inspector"), &[main.id]);
    assert_eq!(frame(&inspector), centred(&reloaded, (420, 310)));

    let (_palette, palette) = open_next(
        &reloaded,
        kept().tagged("palette"),
        &[main.id, inspector.id],
    );
    assert_eq!(frame(&palette), centred(&reloaded, (360, 280)));
}

#[test]
fn a_tagged_window_does_not_block_maximizing_an_untagged_window_or_vice_versa() {
    let folder = tempfile::tempdir().expect("temp dir");
    let session = remembering(&folder.path().join("window-sizes"));

    let (client, id) = placed_window(&session, kept(), (60, 50), (420, 300));
    session.maximize(id, Switch::On);
    session.settle();
    close(&session, client, id);

    let (client, id) = placed_window(&session, kept().tagged("tools"), (60, 50), (360, 280));
    session.maximize(id, Switch::On);
    session.settle();
    close(&session, client, id);

    let (_tools, tools) = session.open_window(kept().tagged("tools"));
    let (_main, main) = open_next(&session, kept(), &[tools.id]);
    let (_second_tools, second_tools) =
        open_next(&session, kept().tagged("tools"), &[tools.id, main.id]);

    let (width, height) = session.size;
    let maximized = (8, 8, width - 16, height - 16);
    assert_eq!(frame(&session.window(tools.id)), maximized);
    assert_eq!(frame(&session.window(main.id)), maximized);
    assert_eq!(frame(&second_tools), centred(&session, (360, 280)));
}

#[test]
fn a_window_with_an_invalid_tag_is_not_kept_and_keeps_the_untagged_size_intact() {
    let folder = tempfile::tempdir().expect("temp dir");
    let file = folder.path().join("window-sizes");
    let session = remembering(&file);

    let (client, id) = placed(&session, (100, 80), (500, 390));
    close(&session, client, id);
    wait_until(|| file.exists(), "kept written");

    let (client, id) = placed_window(&session, kept().tagged("bad]tag"), (100, 80), (460, 350));
    close(&session, client, id);

    let (client, reopened_bad) = session.open_window(kept().tagged("bad]tag"));
    assert_eq!(
        frame(&session.window(reopened_bad.id)),
        centred(&session, (300, 240))
    );
    close(&session, client, reopened_bad.id);

    let (_client, reopened_main) = session.open_window(kept());
    assert_eq!(
        frame(&session.window(reopened_main.id)),
        centred(&session, (500, 390))
    );
    drop(session);

    let written = std::fs::read_to_string(&file).expect("read window sizes");
    assert!(!written.contains("bad]tag"), "unexpected group:\n{written}");
}

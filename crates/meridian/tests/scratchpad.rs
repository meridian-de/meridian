//! The scratchpad: windows sent into it leave the workspace, and show over
//! it, floating, while it is called up.

mod support;

use meridian::WindowId;

use support::{BACKGROUND, Session, Solid, close_to, solid::Running};

const RED: [u8; 3] = [0xCC, 0x00, 0x00];
const BLUE: [u8; 3] = [0x00, 0x00, 0xCC];

fn red_and_blue(session: &Session) -> [(Running, WindowId); 2] {
    let open = |app_id: &str, color: u32, x: i32| {
        let (client, window) = session.open_window(Solid::new(app_id, color).size(300, 200));
        session.move_window(window.id, x, 120);
        (client, window.id)
    };
    let red = open("red", 0xCC0000, 60);
    let blue = open("blue", 0x0000CC, 500);
    session.focus(blue.1);
    session.settle();
    [red, blue]
}

fn focused(session: &Session) -> Option<WindowId> {
    session
        .windows()
        .into_iter()
        .find(|window| window.focused)
        .map(|window| window.id)
}

fn color_at(session: &Session, id: WindowId) -> [u8; 3] {
    let (x, y) = session.window(id).center();
    session.screenshot().pixel(x, y)
}

fn chord(session: &Session, keys: &[&str]) {
    session.chord(keys);
    session.settle();
}

#[test]
fn a_window_sent_into_the_scratchpad_shows_over_the_workspace_while_it_is_called_up() {
    let session = Session::start();
    let [(_red_client, red), (_blue_client, blue)] = red_and_blue(&session);

    chord(&session, &["Super_L", "Shift_L", "grave"]);
    assert!(close_to(color_at(&session, blue), BACKGROUND));
    assert_eq!(focused(&session), Some(red));

    chord(&session, &["Super_L", "grave"]);
    assert!(close_to(color_at(&session, blue), BLUE));
    assert_eq!(focused(&session), Some(blue));
    // Under the scratchpad's dim, not as it shows by itself.
    assert!(!close_to(color_at(&session, red), RED));

    chord(&session, &["Super_L", "grave"]);
    assert!(close_to(color_at(&session, blue), BACKGROUND));
    assert!(close_to(color_at(&session, red), RED));
    assert_eq!(focused(&session), Some(red));
}

#[test]
fn a_window_sent_out_of_the_scratchpad_stays_on_the_workspace() {
    let session = Session::start();
    let [_red, (_blue_client, blue)] = red_and_blue(&session);
    chord(&session, &["Super_L", "Shift_L", "grave"]);
    chord(&session, &["Super_L", "grave"]);
    chord(&session, &["Super_L", "Shift_L", "grave"]);
    assert_eq!(focused(&session), Some(blue));
    assert!(close_to(color_at(&session, blue), BLUE));
    assert_eq!(session.window(blue).workspace, 1);
    chord(&session, &["Super_L", "grave"]);
    chord(&session, &["Super_L", "grave"]);
    assert!(close_to(color_at(&session, blue), BLUE));
}

#[test]
fn turning_to_a_window_of_the_workspace_sends_the_scratchpad_away() {
    let session = Session::start();
    let [(_red_client, red), (_blue_client, blue)] = red_and_blue(&session);
    chord(&session, &["Super_L", "Shift_L", "grave"]);
    chord(&session, &["Super_L", "grave"]);
    session.focus(red);
    session.settle();
    assert!(close_to(color_at(&session, red), RED));
    assert!(close_to(color_at(&session, blue), BACKGROUND));
}

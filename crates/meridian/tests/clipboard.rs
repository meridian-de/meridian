mod support;

use wayland_client::protocol::wl_surface::WlSurface;

use support::{
    Heard, Session, Solid,
    clipboard::{Controller, Held, window_clipboard, wlr_clipboard},
    solid::Running,
};

fn surface(client: &Running) -> WlSurface {
    match client
        .heard()
        .wait_for("the window", |heard| matches!(heard, Heard::Opened { .. }))
    {
        Heard::Opened { surface, .. } => surface,
        _ => unreachable!(),
    }
}

#[test]
fn text_put_on_the_clipboard_without_a_window_reaches_another_client() {
    let session = Session::start();
    let writer = Controller::new(session.connect());
    let reader = Controller::new(session.connect());
    writer.set("copied", false);
    reader.heard().wait_for("the text copied", |held| {
        *held == Held::Clipboard(Some("copied".to_owned()))
    });
}

#[test]
fn an_older_clipboard_manager_hears_what_is_copied() {
    let session = Session::start();
    let writer = Controller::new(session.connect());
    let manager = wlr_clipboard(session.connect());
    writer.set("copied", false);
    manager.heard().wait_for("the text copied", |held| {
        *held == Held::Clipboard(Some("copied".to_owned()))
    });
}

#[test]
fn a_selection_is_there_for_a_middle_click() {
    let session = Session::start();
    let writer = Controller::new(session.connect());
    let reader = Controller::new(session.connect());
    writer.set("selected", true);
    reader.heard().wait_for("the text selected", |held| {
        *held == Held::Primary(Some("selected".to_owned()))
    });
}

#[test]
fn the_clipboard_reaches_the_focused_window() {
    let session = Session::start();
    let (client, _window) = session.open_window(Solid::new("reader", 0x3584E4).with_input());
    session.settle();
    let seen = window_clipboard(&surface(&client));
    let writer = Controller::new(session.connect());
    writer.set("pasted", false);
    seen.wait_for("the text in the window", |text| {
        text.as_deref() == Some("pasted")
    });
}

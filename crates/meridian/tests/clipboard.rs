use std::time::{Duration, Instant};

use crate::support;
use wayland_client::protocol::wl_surface::WlSurface;

use support::{
    Heard, Session, Solid,
    clipboard::{
        Controller, Copied, Held, window_clipboard, window_copy, window_copy_as, window_offers,
        wlr_clipboard,
    },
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

#[test]
fn a_window_copies_for_a_click_it_was_sent() {
    let session = Session::start();
    let (client, window) = session.open_window(Solid::new("writer", 0x3584E4).with_input());
    session.settle();
    let (x, y) = window.center();
    session.click(x, y);
    let Heard::Pressed { serial } = client
        .heard()
        .wait_for("the click", |heard| matches!(heard, Heard::Pressed { .. }))
    else {
        unreachable!()
    };
    let copied = window_copy(&surface(&client), "copied", serial);
    let reader = Controller::new(session.connect());
    reader.heard().wait_for("the text copied", |held| {
        *held == Held::Clipboard(Some("copied".to_owned()))
    });
    copied.wait_for("the text read", |copied| *copied == Copied::Read);
}

#[test]
fn a_window_copying_in_countless_types_is_offered_the_first_few_hundred() {
    let session = Session::start();
    let (client, window) = session.open_window(Solid::new("writer", 0x3584E4).with_input());
    session.settle();
    let (x, y) = window.center();
    session.click(x, y);
    let Heard::Pressed { serial } = client
        .heard()
        .wait_for("the click", |heard| matches!(heard, Heard::Pressed { .. }))
    else {
        unreachable!()
    };
    let surface = surface(&client);
    let offers = window_offers(&surface);
    let mime_types: Vec<String> = (0..100_000)
        .map(|number| format!("application/x-type-{number}"))
        .collect();
    let started = Instant::now();
    let _copied = window_copy_as(&surface, "copied", &mime_types, serial);
    offers.wait_for("the types offered", |offered| offered == &mime_types[..256]);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(2), "taken in {took:?}");
}

#[test]
fn a_window_copying_for_input_it_was_never_sent_is_refused() {
    let session = Session::start();
    let (client, window) = session.open_window(Solid::new("writer", 0x3584E4).with_input());
    session.settle();
    let (x, y) = window.center();
    session.click(x, y);
    let Heard::Pressed { serial } = client
        .heard()
        .wait_for("the click", |heard| matches!(heard, Heard::Pressed { .. }))
    else {
        unreachable!()
    };
    let copied = window_copy(&surface(&client), "forged", serial.wrapping_add(1000));
    copied.wait_for("the copy refused", |copied| *copied == Copied::Cancelled);
    let reader = Controller::new(session.connect());
    session.settle();
    assert!(
        !reader
            .heard()
            .heard()
            .contains(&Held::Clipboard(Some("forged".to_owned()))),
        "the forged copy reached the clipboard"
    );
}

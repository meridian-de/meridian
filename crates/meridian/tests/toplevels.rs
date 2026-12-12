use crate::support;
use std::{
    num::NonZeroU32,
    thread,
    time::{Duration, Instant},
};

use meridian::{
    control::{Rect, Request, Switch, WindowInfo},
    settings::{Animations, MinimizeEffect, WindowRule},
};
use meridian_canvas::{Contrast, Edit, Glass, NodeData, NodeId, Rectangle};
use wayland_client::Proxy;

use support::{
    Session, Solid,
    canvas::Painted,
    close_to,
    heard::{Heard, Shell},
    solid::Running,
    toplevels::{Ask, BAR, Dock, Iconic, Listed, Picture, States, Told, list, stopped_list},
    wait_until,
};

fn told(app_id: &str, states: States, outputs: usize) -> impl Fn(&Told) -> bool {
    move |told| {
        matches!(told, Told::Toplevel(toplevel)
            if toplevel.app_id == app_id && toplevel.states == states && toplevel.outputs == outputs)
    }
}

fn closed(app_id: &str) -> impl Fn(&Told) -> bool {
    move |told| matches!(told, Told::Closed { app_id: gone } if gone == app_id)
}

const ACTIVATED: States = States {
    activated: true,
    maximized: false,
    minimized: false,
    fullscreen: false,
};

const NONE: States = States {
    activated: false,
    maximized: false,
    minimized: false,
    fullscreen: false,
};

#[test]
fn windows_come_and_go_with_stable_identifiers() {
    let session = Session::start();
    let (_early_client, early) = session.open_window(Solid {
        title: "Early".to_owned(),
        ..Solid::new("early", 0xFF0000)
    });
    let listing = list(session.connect());
    let listed = |app_id: &'static str, title: &'static str| move |heard: &Listed| matches!(heard, Listed::Toplevel { app_id: a, title: t, .. } if a == app_id && t == title);
    let Listed::Toplevel { identifier, .. } =
        listing.heard().wait_for("early", listed("early", "Early"))
    else {
        unreachable!()
    };

    let _late_client = session.open(Solid {
        title: "Late".to_owned(),
        ..Solid::new("late", 0x0000FF)
    });
    let Listed::Toplevel {
        identifier: late, ..
    } = listing.heard().wait_for("late", listed("late", "Late"))
    else {
        unreachable!()
    };
    assert_ne!(late, identifier);

    session.minimize(early.id, Switch::On);
    session.settle();
    assert!(
        !listing
            .heard()
            .heard()
            .iter()
            .any(|heard| matches!(heard, Listed::Closed { .. }))
    );

    session.request(Request::Close(early.id));
    listing.heard().wait_for("early closing", |heard| {
        *heard
            == Listed::Closed {
                identifier: identifier.clone(),
            }
    });
}

#[test]
fn a_listed_window_tells_its_new_title_under_the_same_identifier() {
    let session = Session::start();
    let (client, _window) = session.open_window(Solid {
        title: "Before".to_owned(),
        ..Solid::new("titled", 0xFF0000).with_input()
    });
    let listing = list(session.connect());
    let Listed::Toplevel { identifier, .. } = listing.heard().wait_for(
        "the window listed",
        |heard| matches!(heard, Listed::Toplevel { title, .. } if title == "Before"),
    ) else {
        unreachable!()
    };
    let Heard::Opened {
        shell: Shell::Toplevel(toplevel),
        ..
    } = client
        .heard()
        .wait_for("the window", |heard| matches!(heard, Heard::Opened { .. }))
    else {
        unreachable!()
    };
    toplevel.set_title("After".to_owned());
    toplevel
        .backend()
        .upgrade()
        .expect("the window's connection")
        .flush()
        .expect("the title sent");
    let retitled = listing.heard().wait_for(
        "the new title",
        |heard| matches!(heard, Listed::Toplevel { title, .. } if title == "After"),
    );
    assert_eq!(
        retitled,
        Listed::Toplevel {
            identifier,
            app_id: "titled".to_owned(),
            title: "After".to_owned(),
        }
    );
}

#[test]
fn a_stopped_list_hears_of_no_new_window_but_of_its_own_closing() {
    let session = Session::start();
    let (_early_client, early) = session.open_window(Solid::new("early", 0xFF0000));
    let listing = stopped_list(session.connect());
    listing
        .heard()
        .wait_for("the list finished", |heard| *heard == Listed::Finished);
    let heard = listing.heard().heard();
    let Some(Listed::Toplevel { identifier, .. }) = heard
        .iter()
        .find(|heard| matches!(heard, Listed::Toplevel { app_id, .. } if app_id == "early"))
    else {
        panic!("early was not listed before the list stopped: {heard:?}");
    };
    assert!(
        (1..=32).contains(&identifier.len())
            && identifier.bytes().all(|byte| byte.is_ascii_graphic()),
        "{identifier:?}"
    );

    let _late_client = session.open(Solid::new("late", 0x0000FF));
    session.settle();
    session.request(Request::Close(early.id));
    listing.heard().wait_for("early closing", |heard| {
        *heard
            == Listed::Closed {
                identifier: identifier.clone(),
            }
    });
    let heard = listing.heard().heard();
    assert!(
        !heard
            .iter()
            .any(|heard| matches!(heard, Listed::Toplevel { app_id, .. } if app_id == "late")),
        "{heard:?}"
    );
}

struct Docked {
    session: Session,
    left: WindowInfo,
    right: WindowInfo,
    dock: Dock,
    _clients: [Running; 2],
}

fn docked() -> Docked {
    // Maximized windows are maximized, not tiled over the screen as they
    // are while windows tile at the edges.
    let session = Session::configured(|config| config.desktop.behaviour.edge_tiling = false);
    let (left_client, left) = session.open_window(Solid::new("left", 0x3060C0));
    let (right_client, right) = session.open_window(Solid::new("right", 0xFF0000));
    let dock = Dock::new(session.connect());
    Docked {
        session,
        left,
        right,
        dock,
        _clients: [left_client, right_client],
    }
}

#[test]
fn windows_are_listed_with_their_state() {
    let Docked {
        session,
        left,
        right,
        dock,
        _clients,
    } = docked();
    let heard = dock.heard();
    heard.wait_for("left", told("left", NONE, 1));
    heard.wait_for("right", told("right", ACTIVATED, 1));

    let mark = heard.mark();
    session.maximize(left.id, Switch::On);
    let maximized = States {
        maximized: true,
        ..NONE
    };
    heard.wait_since(mark, "left maximized", told("left", maximized, 1));

    let mark = heard.mark();
    session.minimize(left.id, Switch::On);
    let minimized = States {
        minimized: true,
        ..maximized
    };
    heard.wait_since(mark, "left minimized", told("left", minimized, 1));

    session.request(Request::Close(right.id));
    heard.wait_for("right closing", closed("right"));
}

#[test]
fn the_dock_raises_minimizes_and_closes_windows() {
    let Docked {
        session,
        left,
        right,
        dock,
        _clients,
    } = docked();
    dock.heard().wait_for("right", told("right", ACTIVATED, 1));
    let window = |id| session.window(id);

    dock.ask("left", Ask::Activate);
    wait_until(|| window(left.id).focused, "left raised");

    dock.ask("left", Ask::Minimize);
    wait_until(|| window(left.id).minimized, "left minimized");
    assert!(window(right.id).focused);

    dock.ask("left", Ask::Unminimize);
    wait_until(|| window(left.id).focused, "left back");

    dock.ask("right", Ask::Maximize);
    wait_until(|| window(right.id).maximized, "right maximized");
    dock.ask("right", Ask::Unmaximize);
    wait_until(|| !window(right.id).maximized, "right restored");
    dock.ask("right", Ask::Fullscreen);
    wait_until(|| window(right.id).fullscreen, "right filling the output");
    dock.ask("right", Ask::Unfullscreen);
    wait_until(
        || !window(right.id).fullscreen,
        "right back from fullscreen",
    );

    dock.ask("right", Ask::Close);
    dock.heard().wait_for("right closing", closed("right"));
    session.wait_count(1);
}

#[test]
fn a_window_the_dock_brings_back_over_the_overview_closes_it() {
    let Docked {
        session,
        left,
        dock,
        _clients,
        ..
    } = docked();
    dock.heard().wait_for("right", told("right", ACTIVATED, 1));
    let overview_open = || match session.request(Request::Overview(None)) {
        meridian::control::Response::Overview { active, .. } => active,
        other => panic!("overview: {other:?}"),
    };
    session.minimize(left.id, Switch::On);
    session.settle();
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(overview_open, "the overview open");

    dock.ask("left", Ask::Unminimize);
    wait_until(|| session.window(left.id).focused, "left back");
    assert!(!overview_open(), "the overview stayed open");
    assert!(!session.window(left.id).minimized);

    session.request(Request::Overview(Some(Switch::On)));
    wait_until(overview_open, "the overview open again");
    dock.ask("right", Ask::Activate);
    wait_until(|| !overview_open(), "the overview closed for right");
}

#[test]
fn windows_leave_the_outputs_they_are_moved_off() {
    let Docked {
        session,
        left,
        dock,
        _clients,
        ..
    } = docked();
    let heard = dock.heard();
    heard.wait_for("left", told("left", NONE, 1));
    let mark = heard.mark();
    session.move_window(left.id, -5000, -5000);
    heard.wait_since(mark, "left off the output", told("left", NONE, 0));
}

#[test]
fn a_dock_is_told_which_window_a_dialog_belongs_to() {
    let session = Session::start();
    let dock = Dock::new(session.connect());
    let _client = session.open(Solid::new("parent", 0xFF0000).with_child());
    dock.heard().wait_for("the dialog's parent", |told| {
        matches!(told, Told::Toplevel(toplevel)
            if toplevel.title == "Dialog" && toplevel.parent.as_deref() == Some("parent"))
    });
}

fn icon(app_id: &str, name: Option<&str>, image: Option<Picture>) -> impl Fn(&Told) -> bool {
    move |told| {
        *told
            == Told::Icon {
                app_id: app_id.to_owned(),
                name: name.map(str::to_owned),
                image,
            }
    }
}

#[test]
fn the_dock_is_given_the_icons_windows_set() {
    let Docked {
        session,
        dock,
        _clients,
        ..
    } = docked();
    let heard = dock.heard();
    heard.wait_for("left without an icon", icon("left", None, None));
    let _named = session.open(Solid::new("named", 0xFF0000).icon("folder"));
    heard.wait_for("the named icon", icon("named", Some("folder"), None));
    let _drawn = session.open(Solid::new("drawn", 0xFF0000).icon_color(0x30_C060));
    let drawn = Picture {
        width: 16,
        height: 16,
        middle: 0xFF30_C060,
        top_left: 0xFF30_C060,
    };
    heard.wait_for("the drawn icon", icon("drawn", None, Some(drawn)));
}

#[test]
fn an_icon_is_taken_from_no_buffer_larger_than_the_dock_needs() {
    let Docked {
        session,
        dock,
        _clients,
        ..
    } = docked();
    let heard = dock.heard();
    let _drawn = session.open(
        Solid::new("drawn", 0xFF0000)
            .icon_color(0x30_C060)
            .icon_sides(&[2048, 64]),
    );
    let drawn = Picture {
        width: 64,
        height: 64,
        middle: 0xFF30_C060,
        top_left: 0xFF30_C060,
    };
    heard.wait_for("the smaller picture", icon("drawn", None, Some(drawn)));
    let _named = session.open(
        Solid::new("named", 0xFF0000)
            .icon("folder")
            .icon_color(0x30_C060)
            .icon_sides(&[2048]),
    );
    heard.wait_for("the name alone", icon("named", Some("folder"), None));
}

#[test]
fn a_dock_is_given_an_icon_as_it_was_set_whatever_its_memory_holds_after() {
    let session = Session::start();
    let _drawn = session.open(
        Solid::new("drawn", 0xFF0000)
            .icon_color(0x30_C060)
            .icon_memory_reused(),
    );
    session.settle();
    let dock = Dock::new(session.connect());
    let drawn = Picture {
        width: 16,
        height: 16,
        middle: 0xFF30_C060,
        top_left: 0xFF30_C060,
    };
    dock.heard()
        .wait_for("the icon as it was set", icon("drawn", None, Some(drawn)));
}

fn preview_of(app_id: &str) -> impl Fn(&Told) -> bool {
    move |told| matches!(told, Told::Preview { app_id: of, .. } if of == app_id)
}

#[test]
fn the_dock_is_given_a_picture_of_a_window_as_it_is_minimized() {
    let Docked {
        session,
        left,
        dock,
        _clients,
        ..
    } = docked();
    let heard = dock.heard();
    heard.wait_for("left", told("left", NONE, 1));
    let mark = heard.mark();
    session.minimize(left.id, Switch::On);
    let Told::Preview { picture, .. } = heard.wait_since(mark, "a preview", preview_of("left"))
    else {
        unreachable!()
    };
    assert_eq!(picture.width.max(picture.height), 256);
    let ratio = f64::from(picture.width) / f64::from(picture.height);
    assert!((ratio - f64::from(left.width) / f64::from(left.height)).abs() < 0.05);
    assert_eq!(picture.middle, 0xFF30_60C0);
    // The titlebar Meridian draws for it, above what it drew.
    assert_eq!(picture.top_left >> 24, 0xFF, "no titlebar");
    assert_ne!(picture.top_left, 0xFF30_60C0, "no titlebar");
    let minimized = States {
        minimized: true,
        ..NONE
    };
    let told = heard.heard().split_off(mark);
    let preview = told.iter().position(preview_of("left"));
    let handle = told.iter().position(told_state("left", minimized));
    assert!(
        handle.is_none() || preview < handle,
        "the handle said it was minimized first"
    );
}

fn drawn_while_minimized(live_previews: bool) -> (Session, Dock, Running, WindowInfo, bool) {
    let session = Session::configured(|config| config.desktop.live_previews = live_previews);
    let dock = Dock::new(session.connect());
    let (client, window) = session.open_window(Solid::new("live", 0x3060C0).hearing_frames());
    dock.heard().wait_for("live", told("live", ACTIVATED, 1));
    session.minimize(window.id, Switch::On);
    dock.heard().wait_for("a preview", preview_of("live"));
    session.settle();
    let mark = client.heard().mark();
    session.request(Request::Resize {
        window: window.id,
        width: 600,
        height: 300,
    });
    wait_until(
        || session.window(window.id).width == 600,
        "the window drawn in its new size",
    );
    thread::sleep(Duration::from_millis(300));
    let framed = client.heard().heard()[mark..]
        .iter()
        .any(|heard| matches!(heard, Heard::Framed(_)));
    (session, dock, client, window, framed)
}

#[test]
fn a_minimized_window_keeps_drawing_while_docks_show_it_live() {
    let (session, dock, _client, window, framed) = drawn_while_minimized(true);
    assert!(framed, "not asked to draw while minimized");
    let wide = |told: &Told| {
        matches!(told, Told::Live { app_id, picture, .. }
            if app_id == "live" && picture.width == 256 && picture.height < 160)
    };
    let Told::Live { picture, .. } = dock.heard().wait_for("a picture as it is now", wide) else {
        unreachable!()
    };
    assert_eq!(picture.middle, 0xFF30_60C0);
    // The right way up, its titlebar on top.
    assert_eq!(picture.top_left >> 24, 0xFF, "no titlebar");
    assert_ne!(picture.top_left, 0xFF30_60C0, "no titlebar");
    assert!(session.window(window.id).minimized);
}

#[test]
fn a_window_playing_while_minimized_plays_on_in_the_dock() {
    let session = Session::configured(|config| config.desktop.live_previews = true);
    let dock = Dock::new(session.connect());
    // Never settled: it keeps drawing.
    let _client = session.open(Solid::new("video", 0x3060C0).playing());
    let window = session.wait_window("video");
    dock.heard().wait_for("video", told("video", ACTIVATED, 1));
    session.minimize(window.id, Switch::On);
    dock.heard().wait_for("a preview", preview_of("video"));
    let mark = dock.heard().mark();
    thread::sleep(Duration::from_millis(500));
    let live: Vec<(u32, u32)> = dock.heard().heard()[mark..]
        .iter()
        .filter_map(|told| match told {
            Told::Live {
                app_id,
                picture,
                buffer,
            } if app_id == "video" => Some((picture.middle, *buffer)),
            _ => None,
        })
        .collect();
    assert!(live.len() >= 10, "{} pictures in half a second", live.len());
    for color in [0xFF30_60C0, 0xFFCF_9F3F] {
        assert!(
            live.iter().any(|&(middle, _)| middle == color),
            "never {color:08X}"
        );
    }
    let mut buffers: Vec<u32> = live.iter().map(|&(_, buffer)| buffer).collect();
    buffers.sort_unstable();
    buffers.dedup();
    assert!(buffers.len() <= 3, "drawn into {} buffers", buffers.len());
}

#[test]
fn a_minimized_window_kept_out_of_captures_stops_sending_live_previews() {
    let session = Session::configured(|config| config.desktop.live_previews = true);
    let dock = Dock::new(session.connect());
    let _client = session.open(Solid::new("secret", 0x3060C0).playing());
    let window = session.wait_window("secret");
    dock.heard()
        .wait_for("secret", told("secret", ACTIVATED, 1));
    session.minimize(window.id, Switch::On);
    dock.heard().wait_for("a preview", preview_of("secret"));
    dock.heard().wait_for(
        "an initial live preview",
        |told| matches!(told, Told::Live { app_id, .. } if app_id == "secret"),
    );

    session.change_settings(|desktop| {
        desktop.window_rules = vec![WindowRule {
            app_id: "secret".to_owned(),
            hidden_from_captures: true,
            ..WindowRule::default()
        }];
    });
    thread::sleep(Duration::from_millis(100));

    let mark = dock.heard().mark();
    session.request(Request::Resize {
        window: window.id,
        width: 520,
        height: 280,
    });
    wait_until(
        || session.window(window.id).width == 520,
        "the minimized window committed at its new size",
    );
    thread::sleep(Duration::from_millis(300));
    let leaked = dock.heard().heard()[mark..]
        .iter()
        .filter(|told| matches!(told, Told::Live { app_id, .. } if app_id == "secret"))
        .count();
    assert_eq!(
        leaked, 0,
        "capture-excluded minimized window sent {leaked} live dock previews"
    );
}

#[test]
fn a_minimized_window_rests_otherwise() {
    let (session, _dock, client, window, framed) = drawn_while_minimized(false);
    assert!(!framed, "asked to draw while minimized");
    let mark = client.heard().mark();
    session.minimize(window.id, Switch::Off);
    client
        .heard()
        .wait_since(mark, "asked to draw once back", |heard| {
            matches!(heard, Heard::Framed(_))
        });
}

fn told_state(app_id: &str, states: States) -> impl Fn(&Told) -> bool {
    move |told| matches!(told, Told::Toplevel(toplevel) if toplevel.app_id == app_id && toplevel.states == states)
}

#[test]
fn a_dock_started_later_is_given_a_picture_of_what_is_minimized() {
    let Docked {
        session,
        left,
        dock,
        _clients,
        ..
    } = docked();
    dock.heard().wait_for("left", told("left", NONE, 1));
    session.minimize(left.id, Switch::On);
    dock.heard().wait_for("a preview", preview_of("left"));
    let later = Dock::new(session.connect());
    let Told::Preview { picture, .. } = later.heard().wait_for("a preview", preview_of("left"))
    else {
        unreachable!()
    };
    assert_eq!(picture.middle, 0xFF30_60C0);
    session.settle();
    assert!(!later.heard().heard().iter().any(preview_of("right")));
}

#[test]
fn the_dock_is_told_how_round_windows_are() {
    let Docked {
        session,
        left,
        dock,
        _clients,
        ..
    } = docked();
    let heard = dock.heard();
    let corners = |radius: i32| move |told: &Told| matches!(told, Told::Corners { app_id, radius: told } if app_id == "left" && *told == radius);
    heard.wait_for("left round", corners(23));
    let mark = heard.mark();
    session.maximize(left.id, Switch::On);
    session.settle();
    heard.wait_since(mark, "left square maximized", corners(0));
    let mark = heard.mark();
    session.maximize(left.id, Switch::Off);
    session.settle();
    heard.wait_since(mark, "left round again", corners(23));
}

#[test]
fn the_dock_is_told_which_windows_are_tiled() {
    let Docked {
        session,
        dock,
        _clients,
        ..
    } = docked();
    let heard = dock.heard();
    let tiled = |tiled: bool| move |told: &Told| matches!(told, Told::Tiled { app_id, tiled: told } if app_id == "right" && *told == tiled);
    heard.wait_for("right untiled", tiled(false));
    let mark = heard.mark();
    session.chord(&["Super_L", "Left"]);
    heard.wait_since(mark, "right tiled", tiled(true));
    let mark = heard.mark();
    session.chord(&["Super_L", "Down"]);
    heard.wait_since(mark, "right untiled again", tiled(false));
}

#[test]
fn the_dock_is_told_each_window_by_its_listed_identifier() {
    let Docked {
        session,
        dock,
        _clients,
        ..
    } = docked();
    let listing = list(session.connect());
    let Listed::Toplevel { identifier, .. } = listing.heard().wait_for(
        "right listed",
        |heard| matches!(heard, Listed::Toplevel { app_id, .. } if app_id == "right"),
    ) else {
        unreachable!()
    };
    dock.heard().wait_for("right's identifier", |told| {
        matches!(told, Told::Identifier { app_id, identifier: told } if app_id == "right" && *told == identifier)
    });
}

#[test]
fn the_dock_is_told_which_workspace_each_window_is_on() {
    let Docked {
        session,
        dock,
        _clients,
        ..
    } = docked();
    let heard = dock.heard();
    let on = |name: &'static str| move |told: &Told| matches!(told, Told::Workspace { app_id, output, name: told } if app_id == "right" && !output.is_empty() && told == name);
    heard.wait_for("right on the first", on("1"));
    let mark = heard.mark();
    session.chord(&["Super_L", "Shift_L", "Page_Down"]);
    heard.wait_since(mark, "right moved to the second", on("2"));
}

#[test]
fn the_dock_is_told_where_windows_are() {
    let Docked {
        session,
        left,
        dock,
        _clients,
        ..
    } = docked();
    let heard = dock.heard();
    let box_of = |window: &WindowInfo| {
        let frame = (window.x, window.y, window.width, window.height);
        move |told: &Told| matches!(told, Told::Box { app_id, frame: at } if app_id == "left" && *at == frame)
    };
    heard.wait_for("left's box", box_of(&left));
    let mark = heard.mark();
    session.move_window(left.id, 40, 60);
    heard.wait_since(
        mark,
        "left's box moved",
        box_of(&WindowInfo {
            x: 40,
            y: 60,
            ..left.clone()
        }),
    );
    let mark = heard.mark();
    session.maximize(left.id, Switch::On);
    session.settle();
    heard.wait_since(
        mark,
        "left's box maximized",
        box_of(&session.window(left.id)),
    );
}

#[test]
fn a_window_minimizes_into_its_icon_on_the_dock() {
    let session = Session::start();
    let dock = Dock::with_bar(session.connect());
    let (_client, window) = session.open_window(Solid::new("iconic", 0x3060C0));
    dock.heard()
        .wait_for("iconic", told("iconic", ACTIVATED, 1));
    dock.show_icon("iconic", (100, 4, 40, 40));
    let icon = Rect {
        x: 100,
        y: session.size.1 - BAR + 4,
        width: 40,
        height: 40,
    };
    wait_until(
        || session.window(window.id).icon == Some(icon),
        "the icon's place",
    );
    session.minimize(window.id, Switch::On);
    session.settle();
    assert!(session.window(window.id).minimized);
    session.minimize(window.id, Switch::Off);
    session.settle();
    let back = session.window(window.id);
    assert!(back.focused && !back.minimized);
    assert_eq!((back.x, back.y), (window.x, window.y));
}

#[test]
fn a_dock_taking_an_icon_away_leaves_the_one_another_dock_shows() {
    let session = Session::start();
    let first = Dock::with_bar(session.connect());
    let second = Dock::with_bar(session.connect());
    let (_iconic, window) = session.open_window(Solid::new("iconic", 0x3060C0));
    let (_other, other) = session.open_window(Solid::new("other", 0xC06030));
    for dock in [&first, &second] {
        dock.heard().wait_for("other", told("other", ACTIVATED, 1));
    }
    first.show_icon("iconic", (100, 4, 40, 40));
    wait_until(
        || {
            session
                .window(window.id)
                .icon
                .is_some_and(|icon| icon.x == 100)
        },
        "the first dock's icon",
    );
    // Asked after the first, the second's icon for another window comes
    // once its taking away is done.
    second.show_icon("iconic", (0, 0, 0, 0));
    second.show_icon("other", (200, 4, 40, 40));
    wait_until(
        || session.window(other.id).icon.is_some(),
        "the second dock's icon",
    );
    assert_eq!(session.window(window.id).icon.map(|icon| icon.x), Some(100));
    first.show_icon("iconic", (0, 0, 0, 0));
    wait_until(
        || session.window(window.id).icon.is_none(),
        "the first dock's icon gone",
    );
}

fn slowed(minimize: MinimizeEffect) -> Session {
    Session::configured(|config| {
        config.desktop.animations = Animations {
            enabled: true,
            speed: 0.25,
            minimize,
            ..Animations::default()
        };
    })
}

#[test]
fn a_magic_lamp_bends_a_window_into_its_icon_and_back() {
    let session = slowed(MinimizeEffect::MagicLamp);
    let iconic = Iconic::new(&session, 0x3060C0);
    session.settle();
    let color = [0x30, 0x60, 0xC0];
    assert!(iconic.seen_bent(&session, true, color), "never bent going");
    session.settle();
    assert!(session.window(iconic.window.id).minimized);
    assert!(
        iconic.seen_bent(&session, false, color),
        "never bent coming back"
    );
    session.settle();
    let back = session.window(iconic.window.id);
    assert!(!back.minimized);
    let shot = session.screenshot();
    let (x, y) = (back.x + back.width / 2, back.y + back.height - 20);
    assert!(close_to(shot.pixel(x, y), color), "not drawn where it is");
}

#[test]
fn a_magic_lamp_bends_the_shadow_along_with_the_window() {
    let session = slowed(MinimizeEffect::MagicLamp);
    let iconic = Iconic::new(&session, 0x3060C0);
    session.settle();
    let window = &iconic.window;
    // In the shadow beside the window, level with the top of its content.
    let (x, y) = (window.x - 4, window.y + 50);
    let shaded = |pixel: [u8; 3]| pixel.iter().all(|&channel| channel < 200);
    assert!(
        shaded(session.screenshot().pixel(x, y)),
        "no shadow at rest"
    );
    session.minimize(window.id, Switch::On);
    let color = [0x30, 0x60, 0xC0];
    let deadline = Instant::now() + Duration::from_secs(4);
    let bent = loop {
        assert!(Instant::now() < deadline, "never bent");
        let shot = session.screenshot();
        let across = |row: i32| {
            (0..session.size.0)
                .filter(|&x| close_to(shot.pixel(x, row), color))
                .count()
        };
        let full = usize::try_from(window.width - 4).unwrap();
        let bottom = across(window.y + window.height - 10);
        if across(y) >= full && bottom > 0 && bottom + 40 < full {
            break shot.pixel(x, y);
        }
    };
    assert!(
        shaded(bent),
        "the shadow went as the window bent: {bent:02x?}"
    );
}

#[test]
fn a_window_coming_back_out_of_its_icon_has_the_shadow_of_the_one_in_use() {
    let session = slowed(MinimizeEffect::MagicLamp);
    let iconic = Iconic::new(&session, 0x3060C0);
    session.settle();
    let window = &iconic.window;
    let beside = |shot: &meridian::control::Image| {
        (4..40)
            .step_by(4)
            .map(|out| shot.pixel(window.x - out, window.y + 50))
            .collect::<Vec<_>>()
    };
    let in_use = beside(&session.screenshot());
    session.minimize(window.id, Switch::On);
    session.settle();
    session.request(Request::Focus(window.id));
    let color = [0x30, 0x60, 0xC0];
    let deadline = Instant::now() + Duration::from_secs(4);
    let coming = loop {
        assert!(Instant::now() < deadline, "never came back");
        let shot = session.screenshot();
        let across = |row: i32| {
            (0..session.size.0)
                .filter(|&x| close_to(shot.pixel(x, row), color))
                .count()
        };
        let full = usize::try_from(window.width - 4).unwrap();
        let bottom = across(window.y + window.height - 10);
        if across(window.y + 50) >= full && bottom > 0 && bottom + 40 < full {
            break beside(&shot);
        }
    };
    // As deep as at rest or, bent, deeper; the shadow of a window not in
    // use is lighter.
    for (rest, now) in in_use.iter().zip(&coming) {
        assert!(
            rest.iter()
                .zip(now)
                .all(|(rest, now)| *now <= rest.saturating_add(3)),
            "the shadow at rest {in_use:?}, coming back {coming:?}"
        );
    }
}

#[test]
fn a_window_coming_back_out_of_its_icon_shows_what_it_draws_under_its_glass_blurred() {
    let session = slowed(MinimizeEffect::MagicLamp);
    let dock = Dock::with_bar(session.connect());
    let mut painted = Painted::window(session.connect(), "iconic", 0);
    let id = |n: u32| NodeId(NonZeroU32::new(n).unwrap());
    let rect = |x: f32, width: f32| meridian_canvas::Rect {
        x,
        y: 0.0,
        width,
        height: 200.0,
    };
    let half = |x: f32, color: [f32; 4]| {
        NodeData::Rectangle(Rectangle {
            rect: rect(x, 150.0),
            radii: [0.0; 4],
            color,
            bottom: None,
            border: None,
        })
    };
    painted.edit(&[
        Edit::Size {
            width: 300,
            height: 200,
        },
        Edit::Node {
            id: id(1),
            node: half(0.0, [1.0, 0.0, 0.0, 1.0]),
        },
        Edit::Node {
            id: id(2),
            node: half(150.0, [0.0, 0.0, 1.0, 1.0]),
        },
        Edit::Node {
            id: id(3),
            node: NodeData::Glass(Glass {
                rect: rect(90.0, 120.0),
                radii: [0.0; 4],
                opacity: 1.0,
                contrast: Contrast::None,
                frost: 4,
                fade: 0.0,
            }),
        },
        Edit::Node {
            id: id(4),
            node: NodeData::Group(meridian_canvas::Group::default()),
        },
        Edit::Children {
            group: id(4),
            children: vec![id(1), id(2), id(3)],
        },
        Edit::Root(Some(id(4))),
    ]);
    wait_until(|| dock.knows("iconic"), "the dock told of the window");
    let window = session
        .windows()
        .into_iter()
        .find(|window| window.app_id == "iconic")
        .unwrap();
    dock.show_icon("iconic", (100, 4, 40, 40));
    wait_until(
        || session.window(window.id).icon.is_some(),
        "the icon's place",
    );
    session.settle();
    // Either side of the seam between the halves, under the glass.
    let (y, left, right) = (window.y + 10, window.x + 146, window.x + 154);
    let red = |[r, _, b]: [u8; 3]| r > 0xF0 && b < 0x10;
    let blue = |[r, _, b]: [u8; 3]| b > 0xF0 && r < 0x10;
    let sharp =
        |shot: &meridian::control::Image| red(shot.pixel(left, y)) && blue(shot.pixel(right, y));
    assert!(!sharp(&session.screenshot()), "not blurred at rest");
    session.minimize(window.id, Switch::On);
    session.settle();
    session.minimize(window.id, Switch::Off);
    // As long as the slowed way back takes, and its rest after.
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        assert!(
            !sharp(&session.screenshot()),
            "what is under the glass shows sharp on the way back"
        );
    }
    drop(painted);
}

fn seen_minimizing_over_the_window_below(minimize: MinimizeEffect) -> bool {
    let session = slowed(minimize);
    let (_under, under) = session.open_window(Solid::new("under", 0xC06030).size(900, 700));
    let iconic = Iconic::new(&session, 0x3060C0);
    session.settle();
    let window = &iconic.window;
    assert!(
        under.x < window.x
            && under.y < window.y
            && under.x + under.width > window.x + window.width
            && under.y + under.height > window.y + window.height,
        "{under:?} is not under {window:?}"
    );
    let shown = || {
        let shot = session.screenshot();
        (window.x..window.x + window.width)
            .step_by(4)
            .flat_map(|x| {
                (window.y..window.y + window.height)
                    .step_by(4)
                    .map(move |y| (x, y))
            })
            .filter(|&(x, y)| close_to(shot.pixel(x, y), [0x30, 0x60, 0xC0]))
            .count()
    };
    let at_rest = shown();
    session.minimize(window.id, Switch::On);
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut seen = false;
    while !seen && Instant::now() < deadline {
        let now = shown();
        seen = now > 0 && now < at_rest;
    }
    session.settle();
    assert!(session.window(under.id).focused);
    seen
}

#[test]
fn a_window_bends_into_its_icon_over_the_window_that_takes_the_focus() {
    assert!(seen_minimizing_over_the_window_below(
        MinimizeEffect::MagicLamp
    ));
}

#[test]
fn a_window_shrinks_into_its_icon_over_the_window_that_takes_the_focus() {
    assert!(seen_minimizing_over_the_window_below(MinimizeEffect::Scale));
}

#[test]
fn a_magic_lamp_follows_its_icon_as_the_dock_moves_it() {
    let session = slowed(MinimizeEffect::MagicLamp);
    let iconic = Iconic::new(&session, 0x3060C0);
    session.settle();
    let (width, height) = session.size;
    session.minimize(iconic.window.id, Switch::On);
    iconic.dock.show_icon("iconic", (width - 140, 4, 40, 40));
    // Just above the dock, where it has narrowed into the icon.
    let row = height - BAR - 2;
    let deadline = Instant::now() + Duration::from_secs(4);
    let poured = loop {
        assert!(Instant::now() < deadline, "never poured down to the dock");
        let shot = session.screenshot();
        let poured: Vec<i32> = (0..width)
            .filter(|&x| close_to(shot.pixel(x, row), [0x30, 0x60, 0xC0]))
            .collect();
        if !poured.is_empty() {
            break poured;
        }
    };
    assert!(
        poured.iter().all(|&x| x > width / 2),
        "poured into where the icon was, from {} to {}",
        poured[0],
        poured[poured.len() - 1]
    );
}

#[test]
fn a_window_only_shrinks_into_its_icon_otherwise() {
    let session = slowed(MinimizeEffect::Scale);
    let iconic = Iconic::new(&session, 0x3060C0);
    session.settle();
    assert!(!iconic.seen_bent(&session, true, [0x30, 0x60, 0xC0]));
}

#[test]
fn a_window_coming_back_out_of_its_icon_casts_its_shadow_no_further_than_at_rest() {
    let session = slowed(MinimizeEffect::MagicLamp);
    let iconic = Iconic::new(&session, 0x3060C0);
    session.settle();
    let window = &iconic.window;
    // How far above a top what shows differs from the ground beside the
    // window.
    let reach = |shot: &meridian::control::Image, top: i32| {
        let ground = shot.pixel(window.x - 120, window.y + 50);
        (1..80)
            .filter(|&up| {
                (window.x - 80..window.x + window.width + 80).any(|x| {
                    let pixel = shot.pixel(x, top - up);
                    pixel.iter().zip(ground).any(|(a, b)| a.abs_diff(b) > 2)
                })
            })
            .max()
            .unwrap_or(0)
    };
    let middle = window.x + window.width / 2;
    let rest = session.screenshot();
    let at_rest = reach(&rest, window.y);
    let titlebar = rest.pixel(middle, window.y + 4);
    session.minimize(window.id, Switch::On);
    session.settle();
    session.request(Request::Focus(window.id));
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut seen = 0;
    while Instant::now() < deadline && seen < 5 {
        let shot = session.screenshot();
        // Its top while it still pours out of the icon, below where it
        // rests: found from above, as below it the titlebar breaks around
        // the title.
        let Some(top) = (window.y - 10..window.y + window.height)
            .find(|&y| {
                close_to(shot.pixel(middle, y), titlebar)
                    && close_to(shot.pixel(middle, y + 4), titlebar)
            })
            .filter(|&top| top >= window.y + 10)
        else {
            continue;
        };
        seen += 1;
        let bent = reach(&shot, top);
        assert!(
            bent <= at_rest + 2,
            "the shadow reaches {bent} above the top bent, {at_rest} at rest"
        );
    }
    assert!(seen > 0, "never seen coming back");
}

#[test]
fn a_window_coming_back_out_of_its_icon_follows_a_drag_at_once() {
    let session = slowed(MinimizeEffect::MagicLamp);
    let iconic = Iconic::new(&session, 0x3060C0);
    session.settle();
    let window = &iconic.window;
    session.minimize(window.id, Switch::On);
    session.settle();
    session.minimize(window.id, Switch::Off);
    // Nearly out, the rest of the way slow enough to drag it in.
    std::thread::sleep(Duration::from_millis(1500));
    let (x, y) = (window.x + 100, window.y + 20);
    session.drag((x, y), (x + 150, y));
    let shot = session.screenshot();
    let (right, row) = (window.x + window.width + 75, window.y + 60);
    assert!(
        close_to(shot.pixel(right, row), [0x30, 0x60, 0xC0]),
        "not drawn where it was dragged"
    );
}

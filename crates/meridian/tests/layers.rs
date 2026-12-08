use crate::support;
use meridian::{
    WindowId,
    control::{KeyAction, LayerInfo, Rect, Request, Response, Switch},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer,
    zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity},
};

use support::{
    BACKGROUND, Decorations, Heard, Session, Solid, assert_color, close_to,
    layer_shell::{self, Asked, Misuse, Placed},
    solid::{Layered, Running, relayer},
    wait_until,
};

const GREEN: u32 = 0x00FF00;

fn usable(session: &Session) -> Rect {
    session.outputs()[0].usable
}

fn wait_usable(session: &Session, (x, y, width, height): (i32, i32, i32, i32)) {
    let wanted = Rect {
        x,
        y,
        width,
        height,
    };
    wait_until(|| usable(session) == wanted, &format!("{wanted:?} usable"));
}

fn layer(session: &Session, name: &str, height: i32, layered: Layered) -> Running {
    let client = session.open(
        Solid::new(name, 0x3060C0)
            .size(300, height)
            .layered(layered),
    );
    client
        .heard()
        .wait_for("the layer surface drawn", |heard| *heard == Heard::Drawn);
    session.settle();
    client
}

fn panel(session: &Session, zone: i32) -> Running {
    layer(
        session,
        "panel",
        32,
        Layered {
            anchor: Anchor::Top | Anchor::Left | Anchor::Right,
            zone,
            ..Layered::default()
        },
    )
}

fn frame(session: &Session, id: WindowId) -> (i32, i32, i32, i32) {
    let window = session.window(id);
    (window.x, window.y, window.width, window.height)
}

#[test]
fn a_panel_takes_its_zone_out_of_the_usable_area() {
    let session = Session::start();
    let (width, height) = session.size;
    wait_usable(&session, (0, 0, width, height));
    let panel = panel(&session, 32);
    wait_usable(&session, (0, 32, width, height - 32));

    // Maximized, tiled over what the panel leaves, with room around it.
    let (_client, window) = session.open_window(Solid::new("big", 0xFF0000));
    session.maximize(window.id, Switch::On);
    session.settle();
    assert_eq!(
        frame(&session, window.id),
        (8, 32 + 8, width - 16, height - 32 - 16)
    );

    panel.kill();
    wait_usable(&session, (0, 0, width, height));
    wait_until(
        || frame(&session, window.id) == (8, 8, width - 16, height - 16),
        "the window over the whole output again",
    );
}

#[test]
fn zones_on_opposite_edges_add_up() {
    let session = Session::start();
    let (width, height) = session.size;
    let _top = panel(&session, 32);
    let _dock = layer(
        &session,
        "dock",
        40,
        Layered {
            anchor: Anchor::Bottom | Anchor::Left | Anchor::Right,
            zone: 40,
            ..Layered::default()
        },
    );
    wait_usable(&session, (0, 32, width, height - 72));
}

#[test]
fn a_side_zone_fits_under_the_top_one_whichever_came_first() {
    let session = Session::start();
    let (width, height) = session.size;
    let side = session.open(Solid::new("side", 0x3060C0).size(40, 0).layered(Layered {
        anchor: Anchor::Left | Anchor::Top | Anchor::Bottom,
        zone: 40,
        ..Layered::default()
    }));
    side.heard()
        .wait_for("the side drawn", |heard| *heard == Heard::Drawn);
    let panel = panel(&session, 32);
    wait_usable(&session, (40, 32, width - 40, height - 32));
    let top = shown(&session, "panel");
    assert_eq!((top.x, top.width), (0, width));
    wait_until(
        || {
            let side = shown(&session, "side");
            (side.y, side.height) == (32, height - 32)
        },
        "the side under the panel",
    );
    relayer(&panel, |layer| layer.set_exclusive_zone(48));
    wait_until(
        || shown(&session, "side").y == 48,
        "the side under the taller panel",
    );
}

#[test]
fn a_zone_can_change_while_mapped() {
    let session = Session::start();
    let (width, height) = session.size;
    let panel = panel(&session, 32);
    wait_usable(&session, (0, 32, width, height - 32));
    relayer(&panel, |layer| layer.set_exclusive_zone(0));
    wait_usable(&session, (0, 0, width, height));
}

#[test]
fn a_fullscreen_window_in_front_covers_the_panels() {
    let session = Session::start();
    let _panel = panel(&session, 32);
    let (_game_client, game) = session.open_window(Solid::new("game", GREEN));
    session.fullscreen(game.id, Switch::On);
    let panel_shown = || {
        session.settle();
        let pixel = session.screenshot().pixel(session.size.0 / 2, 16);
        pixel[..3] != [0x00, 0xFF, 0x00]
    };
    assert!(!panel_shown());

    // A window in front smaller than the output leaves it covered, as a
    // dialog or a picture in picture does; one maximized does not.
    let (_other_client, other) = session.open_window(Solid::new("other", 0xFF0000));
    assert!(!panel_shown(), "shown with a small window in front");
    session.maximize(other.id, Switch::On);
    assert!(panel_shown(), "hidden with a maximized window in front");
    session.focus(game.id);
    assert!(!panel_shown());
    session.fullscreen(game.id, Switch::Off);
    assert!(panel_shown(), "hidden once the window left fullscreen");
}

#[test]
fn a_frameless_window_the_size_of_the_output_covers_it_as_a_fullscreen_one() {
    let session = Session::start();
    let _panel = panel(&session, 32);
    let (width, height) = session.size;
    let (_game_client, game) = session.open_window(
        Solid::new("game", GREEN)
            .decorations(Decorations::Client)
            .size(width, height),
    );
    session.settle();
    assert_eq!(frame(&session, game.id), (0, 0, width, height));
    let shot = session.screenshot();
    for (x, y) in [(width / 2, 16), (0, 0), (width - 1, height - 1)] {
        assert_eq!(shot.pixel(x, y)[..3], [0x00, 0xFF, 0x00], "at ({x}, {y})");
    }
}

#[test]
fn a_background_surface_covers_the_background() {
    let session = Session::start();
    let (width, height) = session.size;
    let _wallpaper = session.open(Solid::new("wallpaper", 0x3B4C66).layered(Layered {
        layer: Layer::Background,
        anchor: Anchor::all(),
        ..Layered::default()
    }));
    wait_until(
        || {
            let pixel = session.screenshot().pixel(width / 2, height / 2);
            pixel[..3] == [0x3B, 0x4C, 0x66]
        },
        "the background layer",
    );
    // Under the windows.
    let (_client, window) = session.open_window(Solid::new("window", 0xFF0000));
    assert_color(
        &session.screenshot(),
        (window.x + 20, window.y + 60),
        [0xFF, 0x00, 0x00],
    );
}

fn window(session: &Session, title: &str) -> (Running, WindowId) {
    let (client, window) = session.open_window(Solid::new(title, 0xFF0000).with_input());
    session.move_window(window.id, 200, 150);
    session.settle();
    (client, window.id)
}

#[track_caller]
fn typed(session: &Session, text: &str, receiver: &Running) {
    let mark = receiver.heard().mark();
    session.type_text(text);
    receiver
        .heard()
        .wait_since(mark, &format!("{text} typed"), |heard| {
            *heard == Heard::Text(text.to_owned())
        });
}

fn heard_text(client: &Running) -> bool {
    client
        .heard()
        .heard()
        .iter()
        .any(|heard| matches!(heard, Heard::Text(_)))
}

fn top_panel(session: &Session, keyboard: KeyboardInteractivity) -> Running {
    layer(
        session,
        "panel",
        40,
        Layered {
            anchor: Anchor::Top | Anchor::Left | Anchor::Right,
            keyboard,
            popup: true,
            ..Layered::default()
        },
    )
}

#[test]
fn a_panel_that_does_not_ask_never_gets_keys() {
    let session = Session::start();
    let panel = top_panel(&session, KeyboardInteractivity::None);
    let (victim, _) = window(&session, "victim");
    session.click(200, 20);
    session.settle();
    typed(&session, "a", &victim);
    assert!(!heard_text(&panel));
}

#[test]
fn escape_closes_the_menu_of_a_panel_that_does_not_ask_for_keys() {
    let session = Session::start();
    let panel = layer(
        &session,
        "panel",
        40,
        Layered {
            anchor: Anchor::Top | Anchor::Left | Anchor::Right,
            popup: true,
            menu: true,
            ..Layered::default()
        },
    );
    let (victim, _) = window(&session, "victim");
    session.click(18, 20);
    panel
        .heard()
        .wait_for("the popup", |heard| *heard == Heard::PopupShown);
    session.settle();
    let mark = victim.heard().mark();
    session.key("Escape", KeyAction::Tap);
    wait_until(
        || session.screenshot().pixel(60, 80)[..3] != [0xF0, 0xF0, 0xF0],
        "the popup to close",
    );
    let heard: Vec<Heard> = victim.heard().heard().into_iter().skip(mark).collect();
    assert!(
        !heard.iter().any(|heard| matches!(heard, Heard::Key { .. })),
        "the window heard the Escape: {heard:?}"
    );
    typed(&session, "a", &victim);
}

#[test]
fn an_on_demand_panel_gets_keys_while_it_is_used() {
    let session = Session::start();
    let panel = top_panel(&session, KeyboardInteractivity::OnDemand);
    let (victim, _) = window(&session, "victim");
    typed(&session, "a", &victim);

    session.click(300, 20);
    session.settle();
    typed(&session, "b", &panel);

    let (other, _) = window(&session, "other");
    typed(&session, "c", &other);
}

#[test]
fn a_panel_opens_a_popup() {
    let session = Session::start();
    let panel = top_panel(&session, KeyboardInteractivity::OnDemand);
    session.click(18, 20);
    panel
        .heard()
        .wait_for("the popup", |heard| *heard == Heard::PopupShown);
    session.settle();
    // Below the panel, where it asked.
    assert_color(&session.screenshot(), (60, 80), [0xF0, 0xF0, 0xF0]);
}

#[test]
fn a_panel_popup_is_drawn_once() {
    let session = Session::start();
    let panel = session.open(
        Solid::new("panel", 0x3060C0)
            .size(300, 40)
            // Black at half strength, which a second copy would darken.
            .tint(0x8000_0000)
            .layered(Layered {
                anchor: Anchor::Top | Anchor::Left | Anchor::Right,
                popup: true,
                ..Layered::default()
            }),
    );
    panel
        .heard()
        .wait_for("the layer surface drawn", |heard| *heard == Heard::Drawn);
    session.settle();
    session.click(18, 20);
    panel
        .heard()
        .wait_for("the popup", |heard| *heard == Heard::PopupShown);
    session.settle();
    assert_color(
        &session.screenshot(),
        (60, 80),
        BACKGROUND.map(|channel| channel / 2),
    );
}

fn bar(session: &Session, name: &str, layer_on: Layer, margin: i32) -> Running {
    layer(
        session,
        name,
        40,
        Layered {
            layer: layer_on,
            anchor: Anchor::Bottom,
            keyboard: KeyboardInteractivity::Exclusive,
            margin,
            ..Layered::default()
        },
    )
}

#[test]
fn exclusive_surfaces_hold_the_keyboard() {
    let session = Session::start();
    let (victim, window_id) = window(&session, "victim");
    typed(&session, "a", &victim);

    let top = bar(&session, "top", Layer::Top, 100);
    typed(&session, "b", &top);

    // Nothing a window can do takes it back.
    let click_window = || {
        let window = session.window(window_id);
        session.click(window.x + window.width / 2, window.y + window.height / 2);
        session.settle();
    };
    click_window();
    session.focus(window_id);
    session.chord(&["Alt_L", "Tab"]);
    session.settle();
    typed(&session, "c", &top);

    // Nor can a surface that only takes the keyboard when pressed on.
    let on_demand = layer(
        &session,
        "ondemand",
        40,
        Layered {
            anchor: Anchor::Bottom,
            keyboard: KeyboardInteractivity::OnDemand,
            margin: 200,
            ..Layered::default()
        },
    );
    session.click(session.size.0 / 2, session.size.1 - 220);
    session.settle();
    typed(&session, "d", &top);
    assert!(!heard_text(&on_demand));

    // One on a higher layer can, and gives it back when it goes.
    let overlay = bar(&session, "overlay", Layer::Overlay, 40);
    typed(&session, "e", &overlay);
    overlay.kill();
    session.settle();
    typed(&session, "f", &top);

    relayer(&top, |layer| {
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    });
    session.settle();
    typed(&session, "g", &victim);
    relayer(&top, |layer| {
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    });
    session.settle();
    typed(&session, "h", &top);

    // Under the windows, exclusive holds nothing.
    relayer(&top, |layer| layer.set_layer(Layer::Bottom));
    session.settle();
    click_window();
    typed(&session, "i", &victim);
}

#[test]
fn a_layer_surface_moved_to_another_layer_goes_over_those_there() {
    let session = Session::start();
    let open = |name: &str, color: u32, layer: Layer| {
        let client = session.open(Solid::new(name, color).size(300, 40).with_input().layered(
            Layered {
                layer,
                ..Layered::default()
            },
        ));
        client
            .heard()
            .wait_for("the layer surface drawn", |heard| *heard == Heard::Drawn);
        session.settle();
        client
    };
    let moved = open("moved", 0xFF0000, Layer::Top);
    let over = open("over", 0x3060C0, Layer::Overlay);
    let middle = (session.size.0 / 2, session.size.1 / 2);
    assert_color(&session.screenshot(), middle, [0x30, 0x60, 0xC0]);

    relayer(&moved, |layer| layer.set_layer(Layer::Overlay));
    session.settle();
    assert_color(&session.screenshot(), middle, [0xFF, 0x00, 0x00]);
    session.click(middle.0, middle.1);
    moved
        .heard()
        .wait_for("the click", |heard| matches!(heard, Heard::Pressed { .. }));
    assert!(
        !over
            .heard()
            .heard()
            .iter()
            .any(|heard| matches!(heard, Heard::Pressed { .. }))
    );
}

#[test]
fn the_overview_hides_the_top_bar_when_asked() {
    const PANEL: [u8; 3] = [0x30, 0x60, 0xC0];
    let session = Session::configured(|config| config.desktop.animations.enabled = false);
    let _panel = panel(&session, 32);
    let overview = |switch| {
        session.request(Request::Overview(Some(switch)));
        session.settle();
    };
    let on_bar = || close_to(session.screenshot().pixel(480, 16), PANEL);
    overview(Switch::On);
    assert!(on_bar(), "the bar over the overview");
    overview(Switch::Off);

    session.change_settings(|desktop| desktop.behaviour.overview_hides_top_bar = true);
    overview(Switch::On);
    assert!(!on_bar(), "the bar hidden");
    overview(Switch::Off);
    assert!(on_bar(), "the bar back");
}

#[test]
fn the_overview_over_a_fullscreen_window_shows_the_bar() {
    const PANEL: [u8; 3] = [0x30, 0x60, 0xC0];
    let session = Session::configured(|config| config.desktop.animations.enabled = false);
    let panel = layer(
        &session,
        "panel",
        32,
        Layered {
            anchor: Anchor::Top | Anchor::Left | Anchor::Right,
            zone: 32,
            popup: true,
            menu: true,
            ..Layered::default()
        },
    );
    let (_client, window) = window(&session, "game");
    session.fullscreen(window, Switch::On);
    session.settle();
    let on_bar = || close_to(session.screenshot().pixel(480, 16), PANEL);
    assert!(!on_bar(), "the bar over the fullscreen window");
    session.request(Request::Overview(Some(Switch::On)));
    session.settle();
    assert!(on_bar(), "the bar hidden in the overview");
    session.click(18, 16);
    panel
        .heard()
        .wait_for("the bar's popup", |heard| *heard == Heard::PopupShown);
    session.click(480, 400);
    session.request(Request::Overview(Some(Switch::Off)));
    session.settle();
    assert!(!on_bar(), "the bar left over the fullscreen window");
}

#[test]
fn the_bar_s_menu_over_a_fullscreen_window_brings_the_bar() {
    const PANEL: [u8; 3] = [0x30, 0x60, 0xC0];
    let session = Session::configured(|config| config.desktop.animations.enabled = false);
    let panel = layer(
        &session,
        "panel",
        32,
        Layered {
            anchor: Anchor::Top | Anchor::Left | Anchor::Right,
            zone: 32,
            popup: true,
            menu: true,
            ..Layered::default()
        },
    );
    let (_client, window) = window(&session, "game");
    session.fullscreen(window, Switch::On);
    session.settle();
    let on_bar = || close_to(session.screenshot().pixel(480, 16), PANEL);
    // Opened where the bar can be reached, then left open over the window.
    session.request(Request::Overview(Some(Switch::On)));
    session.settle();
    session.click(18, 16);
    panel
        .heard()
        .wait_for("the bar's popup", |heard| *heard == Heard::PopupShown);
    session.request(Request::Overview(Some(Switch::Off)));
    session.settle();
    assert!(on_bar(), "the bar hidden under its own menu");
    session.click(480, 400);
    session.settle();
    assert!(!on_bar(), "the bar left over the fullscreen window");
}

#[test]
fn the_layers_are_told_where_they_are() {
    let session = Session::start();
    let (width, _) = session.size;
    let _panel = panel(&session, 32);
    let Response::Layers(layers) = session.request(Request::Layers) else {
        panic!("not the layers");
    };
    let output = session.outputs()[0].name.clone();
    assert_eq!(
        layers,
        [LayerInfo {
            namespace: "panel".to_owned(),
            layer: "top".to_owned(),
            output,
            x: 0,
            y: 0,
            width,
            height: 32,
            keyboard: "none".to_owned(),
        }]
    );
}

fn desktop_with_menu(session: &Session, layer_on: Layer, menu: bool) -> Running {
    layer(
        session,
        "desktop",
        100,
        Layered {
            layer: layer_on,
            anchor: Anchor::all(),
            popup: true,
            menu,
            ..Layered::default()
        },
    )
}

fn menu_over_a_window(session: &Session, layer_on: Layer, menu: bool) -> (Running, Running) {
    let desktop = desktop_with_menu(session, layer_on, menu);
    let (client, window) = session.open_window(Solid::new("window", 0xFF0000).with_input());
    session.move_window(window.id, 0, 0);
    session.settle();
    let (width, height) = session.size;
    session.click(width - 50, height - 50);
    desktop
        .heard()
        .wait_for("the popup", |heard| *heard == Heard::PopupShown);
    session.settle();
    (desktop, client)
}

const MENU_INSIDE: (i32, i32) = (60, 60);

#[test]
fn a_menu_of_a_surface_under_the_windows_is_drawn_over_them() {
    for layer_on in [Layer::Background, Layer::Bottom] {
        let session = Session::start();
        let (_desktop, _window) = menu_over_a_window(&session, layer_on, false);
        assert_color(&session.screenshot(), MENU_INSIDE, [0xF0, 0xF0, 0xF0]);
    }
}

#[test]
fn a_press_on_a_menu_of_a_surface_under_the_windows_reaches_the_menu() {
    for (layer_on, menu) in [
        (Layer::Background, false),
        (Layer::Bottom, false),
        (Layer::Bottom, true),
    ] {
        let session = Session::start();
        let (desktop, window) = menu_over_a_window(&session, layer_on, menu);
        session.click(MENU_INSIDE.0, MENU_INSIDE.1);
        desktop.heard().wait_for("the press on the menu", |heard| {
            matches!(heard, Heard::Pressed { .. })
        });
        session.settle();
        assert!(
            !window
                .heard()
                .heard()
                .iter()
                .any(|heard| matches!(heard, Heard::Pressed { .. })),
            "the window under the menu was pressed ({layer_on:?}, menu {menu})"
        );
    }
}

#[test]
fn a_button_held_on_a_menu_keeps_the_pointer_on_it_until_let_go() {
    use meridian::control::{PointerAction, Request};
    const BTN_LEFT: u32 = 0x110;
    let session = Session::start();
    let (desktop, _window) = menu_over_a_window(&session, Layer::Bottom, true);
    let entered = |client: &Running| {
        client
            .heard()
            .heard()
            .iter()
            .filter(|heard| matches!(heard, Heard::Hovered { .. }))
            .count()
    };
    let to = |(x, y): (i32, i32)| {
        session.request(Request::Pointer(PointerAction::MoveTo {
            x: f64::from(x),
            y: f64::from(y),
        }));
    };
    to(MENU_INSIDE);
    session.settle();
    session.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
    session.settle();
    let on_menu = entered(&desktop);
    let (width, height) = session.size;
    // Over the rest of the same client's surface, which it would go to.
    to((width - 50, height - 50));
    session.settle();
    assert_eq!(entered(&desktop), on_menu, "the pointer left the menu");
    session.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
    session.settle();
    assert_eq!(entered(&desktop), on_menu + 1, "still on the menu let go");
}

#[test]
fn a_menu_of_a_surface_under_the_windows_is_not_shown_over_a_fullscreen_window() {
    let session = Session::start();
    let (_desktop, _window) = menu_over_a_window(&session, Layer::Bottom, false);
    let (_client, cover) = session.open_window(Solid::new("cover", 0x0000FF));
    session.fullscreen(cover.id, Switch::On);
    session.settle();
    assert_color(&session.screenshot(), MENU_INSIDE, [0x00, 0x00, 0xFF]);
}

fn desktop_taking(session: &Session, keyboard: KeyboardInteractivity) -> Running {
    layer(
        session,
        "desktop",
        100,
        Layered {
            layer: Layer::Bottom,
            anchor: Anchor::all(),
            keyboard,
            ..Layered::default()
        },
    )
}

#[test]
fn closing_the_last_window_gives_the_keyboard_to_the_desktop_surface() {
    let session = Session::start();
    let desktop = desktop_taking(&session, KeyboardInteractivity::OnDemand);
    let (_client, victim) = window(&session, "victim");
    session.request(Request::Close(victim));
    session.wait_count(0);
    session.settle();
    typed(&session, "d", &desktop);
}

#[test]
fn closing_a_window_with_another_left_gives_the_keyboard_to_that_one() {
    let session = Session::start();
    let desktop = desktop_taking(&session, KeyboardInteractivity::OnDemand);
    let (other, _) = window(&session, "other");
    let (_client, victim) = window(&session, "victim");
    session.request(Request::Close(victim));
    session.wait_count(1);
    session.settle();
    typed(&session, "o", &other);
    assert!(!heard_text(&desktop));
}

#[test]
fn a_desktop_surface_that_does_not_ask_for_keys_does_not_get_them() {
    let session = Session::start();
    let desktop = desktop_taking(&session, KeyboardInteractivity::None);
    let (_client, victim) = window(&session, "victim");
    session.request(Request::Close(victim));
    session.wait_count(0);
    session.settle();
    session.type_text("n");
    session.settle();
    assert!(!heard_text(&desktop));
}

#[test]
fn a_surface_over_the_windows_holding_the_keyboard_keeps_it_as_the_last_window_closes() {
    let session = Session::start();
    let desktop = desktop_taking(&session, KeyboardInteractivity::OnDemand);
    let (_client, victim) = window(&session, "victim");
    let bar = top_panel(&session, KeyboardInteractivity::Exclusive);
    session.request(Request::Close(victim));
    session.wait_count(0);
    session.settle();
    typed(&session, "e", &bar);
    assert!(!heard_text(&desktop));
}

#[test]
fn a_layer_surface_asked_for_wrongly_ends_its_client() {
    let session = Session::start();
    for (misuse, interface, code) in [
        (Misuse::UnknownLayer, "zwlr_layer_shell_v1", 1),
        (Misuse::SecondObject, "zwlr_layer_shell_v1", 0),
        (Misuse::Constructed, "zwlr_layer_shell_v1", 2),
        (Misuse::UnknownLayerSet, "zwlr_layer_shell_v1", 1),
        (Misuse::ZeroWidth, "zwlr_layer_surface_v1", 1),
        (Misuse::ZeroHeight, "zwlr_layer_surface_v1", 1),
        (Misuse::UnknownAnchor, "zwlr_layer_surface_v1", 2),
        (Misuse::OnDemandTooEarly, "zwlr_layer_surface_v1", 3),
        (Misuse::UnknownInteractivity, "zwlr_layer_surface_v1", 3),
        (Misuse::EdgeNotAnchored, "zwlr_layer_surface_v1", 4),
        (Misuse::TwoEdges, "zwlr_layer_surface_v1", 4),
        (Misuse::BufferBeforeAck, "zwlr_layer_surface_v1", 0),
        (Misuse::UnsentConfigure, "zwlr_layer_surface_v1", 0),
        (Misuse::PopupAdoptedTwice, "zwlr_layer_surface_v1", 0),
    ] {
        let error = layer_shell::misuse(session.connect(), misuse)
            .unwrap_or_else(|| panic!("{misuse:?} was let through"));
        assert_eq!(
            (error.object_interface.as_str(), error.code),
            (interface, code),
            "{misuse:?}: {}",
            error.message
        );
    }
    assert!(session.alive());
}

fn shown(session: &Session, namespace: &str) -> LayerInfo {
    let mut found = None;
    wait_until(
        || {
            let Response::Layers(layers) = session.request(Request::Layers) else {
                panic!("not the layers");
            };
            found = layers
                .into_iter()
                .find(|layer| layer.namespace == namespace && layer.width > 0);
            found.is_some()
        },
        &format!("{namespace} shown"),
    );
    found.expect("found above")
}

#[test]
fn an_unmapped_layer_surface_goes_back_to_the_layer_it_was_made_on() {
    let session = Session::start();
    let asked = Asked {
        size: (100, 20),
        anchor: Anchor::Top,
        ..Asked::default()
    };
    let mut placed = Placed::new(session.connect(), "moving", Layer::Top, asked);
    placed.draw((100, 20));
    placed.set_layer(Layer::Bottom);
    wait_until(
        || shown(&session, "moving").layer == "bottom",
        "the surface on the bottom layer",
    );
    placed.remap(asked, None);
    placed.draw((100, 20));
    wait_until(
        || shown(&session, "moving").layer == "top",
        "the surface back on the top layer",
    );
}

#[test]
fn a_layer_surface_of_a_set_width_between_side_anchors_is_centred_between_them() {
    let session = Session::start();
    let (width, _) = session.size;
    let mut placed = Placed::new(
        session.connect(),
        "set",
        Layer::Top,
        Asked {
            size: (200, 30),
            anchor: Anchor::Top | Anchor::Left | Anchor::Right,
            margin: [0, 0, 0, 100],
            ..Asked::default()
        },
    );
    assert_eq!(placed.configured(), (200, 30));
    placed.draw((200, 30));
    let shown = shown(&session, "set");
    assert_eq!(
        (shown.x, shown.y, shown.width),
        (100 + (width - 100 - 200) / 2, 0, 200)
    );
}

#[test]
fn a_layer_surface_drawing_narrower_than_told_is_centred_between_its_anchors() {
    let session = Session::start();
    let (width, _) = session.size;
    let mut placed = Placed::new(
        session.connect(),
        "narrow",
        Layer::Top,
        Asked {
            size: (0, 30),
            anchor: Anchor::Top | Anchor::Left | Anchor::Right,
            ..Asked::default()
        },
    );
    assert_eq!(placed.configured(), (width.unsigned_abs(), 30));
    placed.draw((400, 30));
    let shown = shown(&session, "narrow");
    assert_eq!((shown.x, shown.width), ((width - 400) / 2, 400));
}

#[test]
fn a_surface_in_a_corner_keeps_a_zone_only_along_the_edge_it_names() {
    let session = Session::start();
    let (width, height) = session.size;
    let corner = |edge| Asked {
        size: (100, 40),
        anchor: Anchor::Top | Anchor::Left,
        zone: 40,
        edge,
        ..Asked::default()
    };
    let mut unnamed = Placed::new(session.connect(), "unnamed", Layer::Top, corner(None));
    unnamed.draw((100, 40));
    shown(&session, "unnamed");
    assert_eq!(
        usable(&session),
        Rect {
            x: 0,
            y: 0,
            width,
            height
        }
    );
    let mut named = Placed::new(
        session.connect(),
        "named",
        Layer::Top,
        corner(Some(Anchor::Top)),
    );
    named.draw((100, 40));
    wait_usable(&session, (0, 40, width, height - 40));
}

#[test]
fn a_surface_asking_to_reach_past_the_zones_goes_under_the_panel() {
    let session = Session::start();
    let _panel = panel(&session, 32);
    let bar = |namespace, zone| {
        let mut placed = Placed::new(
            session.connect(),
            namespace,
            Layer::Bottom,
            Asked {
                size: (0, 50),
                anchor: Anchor::Top | Anchor::Left | Anchor::Right,
                zone,
                ..Asked::default()
            },
        );
        let (width, height) = placed.configured();
        placed.draw((width.cast_signed(), height.cast_signed()));
        placed
    };
    let _past = bar("past", -1);
    let _kept = bar("kept", 0);
    assert_eq!(shown(&session, "past").y, 0);
    assert_eq!(shown(&session, "kept").y, 32);
}

#[test]
fn a_surface_anchored_to_the_right_stays_its_margin_off_that_edge() {
    let session = Session::start();
    let (width, _) = session.size;
    let mut placed = Placed::new(
        session.connect(),
        "right",
        Layer::Top,
        Asked {
            size: (100, 30),
            anchor: Anchor::Top | Anchor::Right,
            margin: [0, 10, 0, 0],
            ..Asked::default()
        },
    );
    placed.draw((100, 30));
    let shown = shown(&session, "right");
    assert_eq!((shown.x, shown.y), (width - 110, 0));
}

#[test]
fn a_panel_mapped_later_still_moves_a_surface_avoiding_zones() {
    let session = Session::start();
    let mut notice = Placed::new(
        session.connect(),
        "notice",
        Layer::Top,
        Asked {
            size: (200, 40),
            anchor: Anchor::Top,
            ..Asked::default()
        },
    );
    notice.draw((200, 40));
    assert_eq!(shown(&session, "notice").y, 0);
    let _panel = panel(&session, 32);
    wait_until(
        || shown(&session, "notice").y == 32,
        "the notice under the panel",
    );
}

#[test]
fn a_layer_surface_drawing_nothing_stays_where_it_was_placed() {
    let session = Session::start();
    let _holder = Placed::new(
        session.connect(),
        "holder",
        Layer::Overlay,
        Asked {
            anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
            zone: -1,
            ..Asked::default()
        },
    );
    let Response::Layers(layers) = session.request(Request::Layers) else {
        panic!("not the layers");
    };
    let holder = layers
        .iter()
        .find(|layer| layer.namespace == "holder")
        .expect("the holder listed");
    assert_eq!((holder.x, holder.y), (0, 0));
}

fn mapped_top_layer(session: &Session, namespace: &str) -> Placed {
    let mut placed = Placed::new(
        session.connect(),
        namespace,
        Layer::Top,
        Asked {
            size: (120, 40),
            anchor: Anchor::Top,
            ..Asked::default()
        },
    );
    placed.draw((120, 40));
    placed
}

#[test]
fn destroying_a_layer_surface_dismisses_its_popups() {
    let session = Session::start();
    let mut layer = mapped_top_layer(&session, "panel");
    let menu = layer.popup((80, 60));
    let submenu = layer.child_popup(&menu, (60, 40));
    layer.destroy_layer();
    assert!(layer.popup_done(&menu));
    assert!(layer.popup_done(&submenu));
}

#[test]
fn unmapping_a_layer_surface_dismisses_its_popups() {
    let session = Session::start();
    let mut layer = mapped_top_layer(&session, "panel");
    let menu = layer.popup((80, 60));
    let submenu = layer.child_popup(&menu, (60, 40));
    layer.unmap();
    assert!(layer.popup_done(&menu));
    assert!(layer.popup_done(&submenu));
}

#[test]
fn unplugging_a_layer_surfaces_output_dismisses_its_popups() {
    let session = Session::start();
    let mut layer = mapped_top_layer(&session, "panel");
    let menu = layer.popup((80, 60));
    let submenu = layer.child_popup(&menu, (60, 40));
    session.request(Request::Unplug("HEADLESS-1".to_owned()));
    layer.roundtrip();
    assert!(layer.popup_done(&menu));
    assert!(layer.popup_done(&submenu));
}

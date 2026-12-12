use meridian_config::groups::{ControlCenter, CustomTile};

use super::*;

const LAMP: (Role, &str) = (Role::Panel, "Lamp");

fn lamp() -> CustomTile {
    CustomTile {
        id: "t".to_owned(),
        title: "Lamp".to_owned(),
        icon: "weather-clear-symbolic".to_owned(),
        kind: "toggle".to_owned(),
        command: "touch on".to_owned(),
        off_command: "rm on".to_owned(),
        check: "test -e on".to_owned(),
    }
}

fn laid_out(tiles: &[(&str, &str)]) -> Vec<(String, String)> {
    (tiles.iter())
        .map(|&(id, size)| (id.to_owned(), size.to_owned()))
        .collect()
}

fn with_lamp() -> Settings {
    Settings::start(
        Session::builder()
            .size(1600, 900)
            .config::<ControlCenter>(|center| {
                center.custom_tiles = vec![lamp()];
                center.layout = laid_out(&[("network", "medium"), ("custom:t", "small")]);
            }),
    )
    .at(Page::ControlCenter)
}

fn center(settings: &Settings) -> ControlCenter {
    settings.session.config().get()
}

#[test]
fn the_rows_of_a_page_go_up_and_down_within_their_range() {
    let settings = with_lamp();
    let rows = || center(&settings).visible_rows;
    let up = settings.place(Role::Button, "Increase");
    let down = settings.place(Role::Button, "Decrease");
    settings.click(up.0, up.1);
    wait_until("five rows", || rows() == 5);
    settings.click(up.0, up.1);
    wait_until("six rows", || rows() == 6);
    settings.click(up.0, up.1);
    settings.session.compositor().settle();
    assert_eq!(rows(), 6);
    settings.click(down.0, down.1);
    wait_until("five rows again", || rows() == 5);
}

#[test]
fn the_card_s_switches_are_kept() {
    let settings = with_lamp();
    settings.click_on(Role::ToggleButton, "Tint Tiles That Are On");
    wait_until("tiles not tinted", || !center(&settings).tint_tiles);
    assert!(center(&settings).top_row_glass);
    settings.click_on(Role::ToggleButton, "Top Row Background");
    wait_until("the top row unbacked", || !center(&settings).top_row_glass);
}

#[test]
fn a_tile_added_goes_at_the_end_of_the_card() {
    let settings = with_lamp();
    let (x, y) = settings.place(Role::Button, "Add Tile");
    settings.click_to_open(x, y);
    let compositor = settings.session.compositor();
    compositor.type_text("Fan");
    settings.keys(&["Tab"]);
    compositor.type_text("fan on");
    settings.keys(&["Return"]);
    wait_until("the tile kept", || {
        center(&settings).custom_tiles.len() == 2
    });
    let kept = center(&settings);
    let fan = &kept.custom_tiles[1];
    assert_eq!(
        (fan.title.as_str(), fan.kind.as_str(), fan.command.as_str()),
        ("Fan", "button", "fan on")
    );
    assert_eq!(
        kept.layout,
        laid_out(&[
            ("network", "medium"),
            ("custom:t", "small"),
            (&format!("custom:{}", fan.id), "small"),
        ]),
        "not put at the end"
    );
}

#[test]
fn a_tile_edited_keeps_its_id_and_its_other_commands() {
    let settings = with_lamp();
    let (x, y) = settings.place_within(&[LAMP], Role::Button, "Edit");
    settings.click_to_open(x, y);
    // Its title is chosen, and goes as it is typed over.
    settings.session.compositor().type_text("Desk Lamp");
    settings.keys(&["Return"]);
    let edited = CustomTile {
        title: "Desk Lamp".to_owned(),
        ..lamp()
    };
    wait_until("the tile edited", || {
        center(&settings).custom_tiles == [edited.clone()]
    });
}

#[test]
fn a_tile_removed_leaves_the_card() {
    let settings = with_lamp();
    settings.click_within(&[LAMP], Role::Button, "Remove");
    wait_until("the tile gone", || {
        let center = center(&settings);
        center.custom_tiles.is_empty() && center.layout == laid_out(&[("network", "medium")])
    });
}

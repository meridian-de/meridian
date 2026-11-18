use meridian_config::groups::{ControlCenter, CustomTile};

use super::*;

const ADD: (i32, i32) = (859, 377);
const FIRST_TILE: i32 = 446;
const EDIT_X: i32 = 799;
const REMOVE_X: i32 = 845;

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
    const UP: (i32, i32) = (848, 186);
    const DOWN: (i32, i32) = (808, 186);
    let settings = with_lamp();
    let rows = || center(&settings).visible_rows;
    settings.click(UP.0, UP.1);
    wait_until("five rows", || rows() == 5);
    settings.click(UP.0, UP.1);
    wait_until("six rows", || rows() == 6);
    settings.click(UP.0, UP.1);
    settings.session.compositor().settle();
    assert_eq!(rows(), 6);
    settings.click(DOWN.0, DOWN.1);
    wait_until("five rows again", || rows() == 5);
}

#[test]
fn the_card_s_switches_are_kept() {
    const SWITCH_X: i32 = 840;
    let settings = with_lamp();
    settings.click(SWITCH_X, 253);
    wait_until("tiles not tinted", || !center(&settings).tint_tiles);
    settings.click(SWITCH_X, 308);
    wait_until("the top row backed", || center(&settings).top_row_glass);
}

#[test]
fn a_tile_added_goes_at_the_end_of_the_card() {
    let settings = with_lamp();
    settings.click_to_open(ADD.0, ADD.1);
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
    settings.click_to_open(EDIT_X, FIRST_TILE);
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
    settings.click(REMOVE_X, FIRST_TILE);
    wait_until("the tile gone", || {
        let center = center(&settings);
        center.custom_tiles.is_empty() && center.layout == laid_out(&[("network", "medium")])
    });
}

//! The numbers the human interface guidelines give for the shell's parts,
//! written from the values the shell uses and from its settings' defaults
//! into `docs/hig/src/shell-values.txt`, which their chapters include by
//! name, and into the page listing them. The test fails while either file
//! differs from what the code holds; run it with `MERIDIAN_HIG_WRITE=1` to
//! write them again.

use meridian_config::groups::ControlCenter;
use meridian_testing::hig::{self, Cited};

use crate::bar::control_center::{CARD_ACROSS, CARD_RADIUS, TILE_RADIUS, controls, editing};

fn px(value: f32) -> String {
    format!("{value} px")
}

fn ranged(default: u32, range: std::ops::RangeInclusive<u32>, unit: &str) -> String {
    let (least, most) = range.into_inner();
    format!("{default}{unit}, from {least}{unit} to {most}{unit}")
}

fn control_center(cited: &mut Cited) {
    cited.value(
        "card-width",
        "How wide the Control Center's card is",
        px(CARD_ACROSS),
    );
    cited.value(
        "card-radius",
        "How round the Control Center's card is",
        px(CARD_RADIUS),
    );
    cited.value(
        "card-columns",
        "How many columns the Control Center's tiles are laid on",
        crate::control_center::layout::COLUMNS.to_string(),
    );
    cited.value(
        "card-tile",
        "How tall a tile on the card is",
        px(controls::CARD_TILES.height),
    );
    cited.value(
        "tile-radius",
        "How round a tile on the card is, and a level",
        px(TILE_RADIUS),
    );
    cited.value(
        "card-circle",
        "How large a tile's icon badge is on the card",
        px(controls::CARD_TILES.icon),
    );
    cited.value(
        "card-rows",
        "How many rows of tiles a page holds, and how many it can be set to",
        format!(
            "{}, from {} to {}",
            ControlCenter::default().visible_rows,
            ControlCenter::FEWEST_ROWS,
            ControlCenter::MAX_ROWS
        ),
    );
    cited.value(
        "reset-armed",
        "How long Reset waits for its second press",
        format!("{} s", editing::ARMED.as_secs()),
    );
}

fn cited() -> Cited {
    use meridian_config::groups::{Dock, Panel};
    let mut cited = Cited::default();
    let panel = Panel::default();
    cited.value(
        "panel-height",
        "How tall the panel is, and how tall it can be set",
        ranged(panel.height, Panel::HEIGHTS, " px"),
    );
    cited.value(
        "panel-width",
        "How wide a floating or attached panel is, of the display's width",
        ranged(panel.width, Panel::WIDTHS, "%"),
    );
    cited.value(
        "dock-icons",
        "How large the dock's icons are, and how large they can be set",
        ranged(Dock::default().icon_size, Dock::ICON_SIZES, " px"),
    );
    cited.value(
        "dock-radius",
        "How round the dock's plate is at the default icon size",
        px(crate::dock::view::plate_radius(
            Dock::default().icon_size as f32,
        )),
    );
    cited.value(
        "apps-icons",
        "How large an app's icon is on the apps' card",
        px(crate::search_card::browse::TILE_ICON),
    );
    control_center(&mut cited);
    cited.value(
        "notice-radius",
        "How round a notification is in the Control Center or a menu",
        px(crate::notice::RADIUS),
    );
    cited.value(
        "banner-radius",
        "How round a notification's banner is",
        px(crate::notice::BANNER_RADIUS),
    );
    cited
}

#[test]
fn the_guidelines_give_the_values_the_shell_uses() {
    hig::check(
        &cited(),
        "shell-values",
        "# Values of the shell\n\n\
         Every number the pages on Meridian's own parts give is one of these,\n\
         written from the values the shell is drawn with and from its settings'\n\
         defaults, so the two never differ.",
        "what the shell uses",
        "MERIDIAN_HIG_WRITE=1 cargo test -p meridian-shell hig",
    );
}

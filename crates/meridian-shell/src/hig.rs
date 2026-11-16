//! The numbers the human interface guidelines give for the shell's parts,
//! written from the values the shell uses and from its settings' defaults
//! into `docs/hig/src/shell-values.txt`, which their chapters include by
//! name, and into the page listing them. The test fails while either file
//! differs from what the code holds; run it with `MERIDIAN_HIG_WRITE=1` to
//! write them again.

use std::{fmt::Write as _, fs, path::Path};

const PAGES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/hig/src");
const SCHEMAS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data");

#[derive(Default)]
struct Cited {
    anchored: String,
    listed: Vec<(&'static str, &'static str, String)>,
}

impl Cited {
    fn value(&mut self, name: &'static str, what: &'static str, shown: String) {
        let _ = writeln!(self.anchored, "ANCHOR: {name}\n{shown}\nANCHOR_END: {name}");
        self.listed.push((name, what, shown));
    }

    fn page(&self) -> String {
        let mut page = String::from(
            "# Values of the shell\n\n\
             Every number the pages on Meridian's own parts give is one of these,\n\
             written from the values the shell is drawn with and from its settings'\n\
             defaults, so the two never differ.\n\n\
             | Name | Value | What it is |\n| --- | --- | --- |\n",
        );
        for (name, what, shown) in &self.listed {
            let _ = writeln!(page, "| `{name}` | {shown} | {what} |");
        }
        page
    }
}

fn px(value: f32) -> String {
    format!("{value} px")
}

fn key(schema: &str, name: &str) -> String {
    let path = Path::new(SCHEMAS).join(format!("org.meridian.{schema}.gschema.xml"));
    let text = fs::read_to_string(&path).expect("the shell's settings schemas are in data/");
    let start = text
        .find(&format!("<key name=\"{name}\""))
        .unwrap_or_else(|| panic!("{} has no key {name}", path.display()));
    let rest = &text[start..];
    rest[..rest.find("</key>").expect("a key is closed")].to_owned()
}

fn between<'a>(text: &'a str, open: &str) -> &'a str {
    let start = text.find(open).expect("the key holds what is looked for") + open.len();
    let rest = &text[start..];
    &rest[..rest.find(['"', '<']).expect("the value ends")]
}

fn default_of(schema: &str, name: &str) -> String {
    between(&key(schema, name), "<default>")
        .trim_matches('\'')
        .to_owned()
}

fn range_of(schema: &str, name: &str) -> (String, String, String) {
    let key = key(schema, name);
    (
        between(&key, "min=\"").to_owned(),
        between(&key, "max=\"").to_owned(),
        between(&key, "<default>").to_owned(),
    )
}

fn cited() -> Cited {
    use crate::bar::control_center::{CARD_ACROSS, CARD_RADIUS, controls, editing};
    use meridian_config::groups::ControlCenter;
    let mut cited = Cited::default();
    let (least, most, default) = range_of("panel", "height");
    cited.value(
        "panel-height",
        "How tall the panel is, and how tall it can be set",
        format!("{default} px, from {least} px to {most} px"),
    );
    let (least, most, default) = range_of("panel", "width");
    cited.value(
        "panel-width",
        "How wide a floating or attached panel is, of the display's width",
        format!("{default}%, from {least}% to {most}%"),
    );
    let (least, most, default) = range_of("dock", "icon-size");
    cited.value(
        "dock-icons",
        "How large the dock's icons are, and how large they can be set",
        format!("{default} px, from {least} px to {most} px"),
    );
    cited.value(
        "dock-radius",
        "How round the dock's plate is",
        px(crate::dock::view::PLATE_RADIUS),
    );
    cited.value(
        "grid-icons",
        "How large an icon on the app grid is",
        px(crate::app_grid::ICON_SIZE),
    );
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
        "card-circle",
        "How large a tile's round icon is on the card",
        px(controls::CARD_TILES.icon),
    );
    cited.value(
        "whole-tile",
        "How tall a tile is over the whole of a phone's screen",
        px(controls::WHOLE_TILES.height),
    );
    cited.value(
        "card-rows",
        "How many rows of tiles a page holds, and how many it can be set to",
        format!(
            "{}, from {} to {}",
            ControlCenter::default().visible_rows,
            ControlCenter::FEWEST_ROWS,
            ControlCenter::MOST_ROWS
        ),
    );
    cited.value(
        "reset-armed",
        "How long Reset waits for its second press",
        format!("{} s", editing::ARMED.as_secs()),
    );
    cited.value(
        "notice-radius",
        "How round a notification's banner is",
        px(crate::notice::RADIUS),
    );
    cited.value(
        "home-grid",
        "How many columns and rows home's pages have on a phone, held upright",
        default_of("mobile", "home-grid").replace('x', " × "),
    );
    cited.value(
        "home-dock",
        "How many apps a phone's dock holds at most",
        crate::mobile::MOST_DOCK_APPS.to_string(),
    );
    cited.value(
        "edge-band",
        "How far up from the bottom edge a finger starts an edge gesture",
        px(crate::mobile::EDGE_BAND),
    );
    cited
}

fn included(pages: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(pages).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|extension| extension == "md") {
            let text = fs::read_to_string(&path).unwrap_or_default();
            for rest in text.split("{{#include shell-values.txt:").skip(1) {
                let name: String = rest
                    .chars()
                    .take_while(|character| character.is_ascii_alphanumeric() || *character == '-')
                    .collect();
                names.push(name);
            }
        }
    }
    names
}

#[test]
fn the_guidelines_give_the_values_the_shell_uses() {
    let cited = cited();
    let pages = Path::new(PAGES);
    let written = [
        (pages.join("shell-values.txt"), cited.anchored.clone()),
        (pages.join("shell-values.md"), cited.page()),
    ];
    if std::env::var_os("MERIDIAN_HIG_WRITE").is_some() {
        for (path, text) in &written {
            if fs::read_to_string(path).ok().as_ref() != Some(text) {
                fs::write(path, text).expect("the guidelines' folder is writable");
            }
        }
    }
    for (path, text) in &written {
        let kept = fs::read_to_string(path).unwrap_or_default();
        assert!(
            kept == *text,
            "{} is not what the shell uses: run `MERIDIAN_HIG_WRITE=1 cargo test -p \
             meridian-shell hig` and commit it",
            path.display()
        );
    }
    let anchored: Vec<&str> = cited
        .anchored
        .lines()
        .filter_map(|line| line.strip_prefix("ANCHOR: "))
        .collect();
    for name in included(pages) {
        assert!(
            anchored.contains(&name.as_str()),
            "a chapter includes `{name}`, which shell-values.txt does not hold"
        );
    }
}

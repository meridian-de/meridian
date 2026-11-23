//! The numbers the human interface guidelines give, written from the
//! values the widgets use into `docs/hig/src/values.txt`, which their
//! chapters include by name, and into the page listing them. The test fails
//! while either file differs from what the code holds; run it with
//! `MERIDIAN_HIG_WRITE=1` to write them again.

use meridian_text::Font;
use std::{fmt::Write as _, fs, path::Path};

use meridian_motion::{SHAKE, SPRING_LOADING, Spring};
use meridian_style::{
    AVATARS, Choices, Color, DIM, DISABLED, LINE, Scheme, Shadow, Style, Tier, WINDOW_RADIUS,
    WindowShadow,
};

const PAGES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/hig/src");

#[derive(Default)]
struct Cited {
    anchored: String,
    listed: Vec<(&'static str, &'static str, String)>,
}

impl Cited {
    fn value(&mut self, name: &'static str, what: &'static str, shown: String) {
        self.anchor(name, &shown);
        self.listed.push((name, what, shown));
    }

    fn table(&mut self, name: &'static str, head: &[&str], rows: &[Vec<String>]) {
        let mut table = format!("| {} |\n", head.join(" | "));
        let _ = writeln!(table, "|{}", " --- |".repeat(head.len()));
        for row in rows {
            let _ = writeln!(table, "| {} |", row.join(" | "));
        }
        self.anchor(name, table.trim_end());
    }

    fn anchor(&mut self, name: &str, shown: &str) {
        let _ = writeln!(self.anchored, "ANCHOR: {name}\n{shown}\nANCHOR_END: {name}");
    }

    fn page(&self) -> String {
        let mut page = String::from(
            "# Values\n\n\
             Every number these pages give is one of these, written from the values\n\
             Meridian's widgets are drawn with, so the two never differ.\n\n\
             | Name | Value | What it is |\n| --- | --- | --- |\n",
        );
        for (name, what, shown) in &self.listed {
            let _ = writeln!(page, "| `{name}` | {shown} | {what} |");
        }
        page
    }
}

fn px(value: f32) -> String {
    format!("{} px", number(value))
}

fn share(value: f32) -> String {
    format!("{}%", number(value * 100.0))
}

fn number(value: f32) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    format!("{rounded}")
}

fn hex(color: Color) -> String {
    let byte = |channel: f32| (channel * 255.0).round() as u8;
    let shown = format!(
        "`#{:02x}{:02x}{:02x}`",
        byte(color[0]),
        byte(color[1]),
        byte(color[2])
    );
    if color[3] < 1.0 {
        format!("{shown} at {}", share(color[3]))
    } else {
        shown
    }
}

fn millis(spring: Spring) -> String {
    format!("{} ms", number((spring.response * 1000.0) as f32))
}

fn spring_named(spring: Spring) -> String {
    let name = [
        ("quick", Spring::QUICK),
        ("swift", Spring::SWIFT),
        ("smooth", Spring::SMOOTH),
        ("slow", Spring::SLOW),
    ]
    .into_iter()
    .find(|(_, named)| named.response.to_bits() == spring.response.to_bits());
    match name {
        Some((name, _)) => format!("the {name} spring, {}", millis(spring)),
        None => millis(spring),
    }
}

fn cast(shadow: Shadow) -> Vec<String> {
    vec![px(shadow.y), px(shadow.blur), share(shadow.color[3])]
}

fn style(scheme: Scheme) -> Style {
    Style::new(Choices {
        scheme,
        ..Choices::default()
    })
}

fn cited() -> Cited {
    let (light, dark) = (style(Scheme::Light), style(Scheme::Dark));
    let mut cited = Cited::default();
    colour(&mut cited, &light, &dark);
    glass(&mut cited, &light, &dark);
    type_and_motion(&mut cited);
    layout(&mut cited);
    form(&mut cited);
    scrollbar(&mut cited);
    sidebar(&mut cited);
    roundness(&mut cited);
    controls(&mut cited);
    containers(&mut cited);
    pill(&mut cited);
    room(&mut cited);
    cited
}

fn layout(cited: &mut Cited) {
    use crate::{app_window as window, navigation, preferences as page};
    cited.value(
        "toolbar",
        "How tall a page's toolbar is",
        px(window::TOOLBAR),
    );
    cited.value(
        "toolbar-sides",
        "Room at the toolbar's ends, and over and under its pills",
        px(window::TOOLBAR_SIDES),
    );
    cited.value(
        "toolbar-spacing",
        "Room between what is on the toolbar",
        px(window::TOOLBAR_SPACING),
    );
    cited.value(
        "toolbar-middle-least",
        "How wide a toolbar's title or path stays while actions can still leave it",
        px(crate::app_window::MIDDLE_LEAST),
    );
    cited.value(
        "large-title",
        "How tall a root page's large title row is",
        px(window::LARGE_TITLE),
    );
    cited.value(
        "split-width",
        "From how wide a window shows its panel beside its page",
        px(window::SPLIT_WIDTH),
    );
    cited.value(
        "panel-inset",
        "How far the side panel floats in from the window's edges",
        px(window::INSET),
    );
    cited.value(
        "panel-radius",
        "How round the side panel is",
        px(WINDOW_RADIUS - window::INSET / meridian_style::CONTINUOUS),
    );
    cited.table(
        "panel-widths",
        &["Panel", "Share of the window", "Least", "Most"],
        &[
            vec![
                "Sidebar".to_owned(),
                share(window::SIDEBAR_SHARE),
                px(window::SIDEBAR_LEAST),
                px(window::SIDEBAR_MOST),
            ],
            vec![
                "List".to_owned(),
                share(window::LIST_SHARE),
                px(window::LIST_LEAST),
                px(window::LIST_MOST),
            ],
        ],
    );
    cited.value(
        "page-least",
        "How wide a page stays beside a docked info sidebar",
        px(window::PAGE_LEAST),
    );
    cited.value(
        "corner-room",
        "How far what floats in a window's corner is from it",
        px(navigation::CORNER_ROOM),
    );
    cited.value(
        "capsule-room",
        "Room inside a capsule round its buttons, and between them",
        px(navigation::CAPSULE_ROOM),
    );
    cited.value(
        "capsule",
        "How tall a capsule is, as each pill on a toolbar is",
        px(navigation::CAPSULE),
    );
    cited.value(
        "content-most",
        "How wide a page's column of sections grows at most",
        px(page::PAGE_MOST),
    );
    cited.value(
        "section-spacing",
        "Room between a page's sections, and at its top and bottom",
        px(page::PAGE_SPACING),
    );
    cited.value("page-sides", "Room at a page's sides", px(page::PAGE_SIDES));
    cited.value(
        "narrow-page-sides",
        "Room at a page's sides in a narrow window",
        px(page::NARROW_PAGE_SIDES),
    );
    cited.value(
        "in-section-spacing",
        "Room between what is in a section",
        px(page::SECTION_SPACING),
    );
}

fn form(cited: &mut Cited) {
    use crate::layout::form;
    cited.value(
        "control-width",
        "How wide a slider or a field is at its row's end",
        px(form::CONTROL_WIDTH),
    );
    cited.value(
        "stacked-gap",
        "Room between a row's title and a control under it",
        px(form::STACKED_GAP),
    );
}

fn scrollbar(cited: &mut Cited) {
    cited.value(
        "scrollbar",
        "How thick a scrollbar is, and under the pointer",
        format!(
            "{} and {}",
            px(crate::tree::BAR_SLIM),
            px(crate::tree::BAR_WIDE)
        ),
    );
    cited.value(
        "scrollbar-thumb",
        "How long a scrollbar's thumb is",
        format!(
            "{} to {}",
            px(crate::tree::BAR_SHORTEST),
            px(crate::tree::BAR_LONGEST)
        ),
    );
    cited.value(
        "scroll-fade",
        "How far in from a scroll view's ends content running on past them fades out",
        px(crate::draw::SCROLL_FADE),
    );
}

fn sidebar(cited: &mut Cited) {
    use crate::{app_window as window, preferences as page};
    cited.table(
        "sidebar",
        &["Part", "Size"],
        &[
            vec!["A page's row, tall".to_owned(), px(page::SIDEBAR_ITEM)],
            vec!["Its corners".to_owned(), px(page::SIDEBAR_ITEM_RADIUS)],
            vec!["Between rows".to_owned(), px(page::SIDEBAR_SPACING)],
            vec![
                "From the panel's sides to a row".to_owned(),
                px(page::SIDEBAR_SIDES),
            ],
            vec![
                "Inside a row's ends".to_owned(),
                px(page::SIDEBAR_ITEM_SIDES),
            ],
            vec!["A row's icon".to_owned(), px(page::SIDEBAR_ICON)],
            vec![
                "From the icon to the name".to_owned(),
                px(page::SIDEBAR_ICON_SPACING),
            ],
            vec![
                "A section's title, tall".to_owned(),
                px(page::SIDEBAR_TITLE),
            ],
            vec!["Between sections".to_owned(), px(page::SIDEBAR_SECTIONS)],
        ],
    );
    cited.value(
        "panel-row-sides",
        "Room at the ends of the side panel's top row",
        px(window::PANEL_SIDES),
    );
    cited.value(
        "sidebar-slide",
        "The spring the sidebars slide and fade on",
        spring_named(window::SLIDE),
    );
}

fn roundness(cited: &mut Cited) {
    use crate::{
        app_window as window, button, controls as control, dialog, menu, navigation,
        preferences as page, rows,
    };
    let rows = [
        ("A window", WINDOW_RADIUS),
        (
            "The side panel",
            WINDOW_RADIUS - window::INSET / meridian_style::CONTINUOUS,
        ),
        ("A dialog", dialog::SHEET_RADIUS),
        ("An alert", dialog::ALERT_RADIUS),
        ("A sheet along a window's bottom", dialog::BOTTOM_RADIUS),
        ("A card list", control::LIST_RADIUS),
        (
            "A large button rounded short of its ends",
            button::LARGE_RADIUS,
        ),
        (
            "A regular button rounded short of its ends",
            button::REGULAR_RADIUS,
        ),
        (
            "A small button rounded short of its ends",
            button::SMALL_RADIUS,
        ),
        ("A toggle group", rows::TOGGLE_RADIUS),
        ("A toggle in it", rows::TOGGLE_RADIUS - rows::TOGGLE_PADDING),
        ("A spin button", rows::SPIN_BUTTON_RADIUS),
        ("A page's row in the sidebar", page::SIDEBAR_ITEM_RADIUS),
        ("A card of choices", rows::MENU_RADIUS),
        (
            "A choice on it",
            rows::MENU_RADIUS - rows::MENU_PADDING / meridian_style::CONTINUOUS,
        ),
        ("A menu", menu::RADIUS),
        ("A tab bar", navigation::TABS_RADIUS),
        (
            "A capsule, or a pill on the toolbar",
            navigation::CAPSULE / 2.0,
        ),
    ];
    let rows: Vec<Vec<String>> = rows
        .into_iter()
        .map(|(part, radius)| vec![part.to_owned(), px(radius)])
        .collect();
    cited.table("radii", &["Part", "Corners"], &rows);
    cited.value(
        "corner-span",
        "How far along each side a corner bends, of its radius",
        format!("{} times", corner_span()),
    );
}

fn corner_span() -> String {
    const COVERAGE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../meridian-renderer/src/shaders/coverage.glsl"
    );
    let shader = fs::read_to_string(COVERAGE).expect("the renderer's coverage shader");
    shader
        .lines()
        .find_map(|line| line.strip_prefix("const float CONTINUOUS = "))
        .and_then(|value| value.strip_suffix(';'))
        .expect("the shader names how far a corner bends")
        .to_owned()
}

fn switches_and_sliders(cited: &mut Cited) {
    use crate::controls as control;
    cited.value(
        "switch",
        "A switch's track",
        format!("{} × {}", px(control::SWITCH.0), px(control::SWITCH.1)),
    );
    cited.value(
        "switch-knob-off",
        "A switch's knob while it is off",
        px(control::SWITCH_KNOB_OFF),
    );
    cited.value(
        "switch-knob-on",
        "A switch's knob while it is on",
        px(control::SWITCH_KNOB_ON),
    );
    cited.value(
        "switch-ring",
        "The ring round a switch that is off",
        px(control::SWITCH_RING),
    );
    cited.value("check", "A check box or a radio", px(control::RADIO));
    cited.value(
        "check-ring",
        "The ring of one not chosen",
        px(control::RING),
    );
    cited.value("slider", "How tall a slider is", px(control::SLIDER));
    cited.value(
        "slider-track",
        "How thick a slider's track is",
        px(control::SLIDER_TRACK),
    );
    cited.value("slider-knob", "A slider's knob", px(control::SLIDER_KNOB));
    cited.value(
        "level-slider-radius",
        "How round a level slider is",
        px(control::LEVEL_RADIUS),
    );
    cited.value(
        "level-slider-least",
        "How much of a level slider its fill always covers",
        px(control::LEVEL_LEAST_FILL),
    );
}

fn controls(cited: &mut Cited) {
    use crate::{button, controls as control, rows};
    cited.table(
        "buttons",
        &["Button", "Height", "Corners, when not round"],
        &[
            vec![
                "Small".to_owned(),
                px(button::SMALL),
                px(button::SMALL_RADIUS),
            ],
            vec![
                "Regular".to_owned(),
                px(button::REGULAR),
                px(button::REGULAR_RADIUS),
            ],
            vec![
                "Large".to_owned(),
                px(button::LARGE),
                px(button::LARGE_RADIUS),
            ],
        ],
    );
    cited.value(
        "button-sides",
        "Room beside a button's words",
        px(button::SIDES),
    );
    cited.value("button-symbol", "A button's symbol", px(button::SYMBOL));
    cited.value("row", "How tall a row is at least", px(rows::ROW));
    cited.value("row-sides", "Room at a row's sides", px(rows::ROW_SIDES));
    cited.value(
        "row-spacing",
        "Room between what is side by side in a row",
        px(rows::ROW_SPACING),
    );
    cited.value(
        "list-radius",
        "How round a card list's corners are",
        px(control::LIST_RADIUS),
    );
    switches_and_sliders(cited);
    cited.value(
        "slider-held",
        "How much larger a slider's knob grows while held",
        format!("{}×", number(control::HELD_KNOB)),
    );
    cited.value(
        "progress",
        "How tall a progress bar is",
        px(control::PROGRESS),
    );
    cited.value("level", "How tall a level is", px(control::LEVEL));
    cited.value("tooltip", "How tall a tooltip is", px(control::TOOLTIP));
    cited.value(
        "tooltip-wait",
        "How long the pointer rests before a tooltip shows",
        format!("{} ms", crate::input::TOOLTIP_WAIT.as_millis()),
    );
    cited.value(
        "toggle",
        "How tall and wide a toggle of a toggle group is at least",
        px(rows::TOGGLE),
    );
    cited.value(
        "toggle-room",
        "Room inside a toggle group round its toggles",
        px(rows::TOGGLE_PADDING),
    );
    cited.value(
        "toggle-radius",
        "How round a toggle group is",
        px(rows::TOGGLE_RADIUS),
    );
    cited.value(
        "window-button",
        "A window's own button",
        px(crate::window_buttons::CIRCLE),
    );
    cited.value(
        "window-button-spacing",
        "Room between a window's own buttons",
        px(crate::window_buttons::SPACING),
    );
}

fn pill(cited: &mut Cited) {
    use crate::navigation;
    cited.value(
        "pill",
        "How tall the pill of actions on what is chosen is",
        px(navigation::PILL),
    );
    cited.value(
        "pill-bottom",
        "How far the pill of actions is from a window's bottom",
        px(navigation::PILL_BOTTOM),
    );
    cited.value(
        "pill-sides",
        "How far the pill of actions keeps from a window's sides",
        px(navigation::PILL_SIDES),
    );
    cited.value(
        "pill-most",
        "How wide the pill of actions grows at most",
        px(navigation::PILL_MOST),
    );
    cited.value(
        "pill-room",
        "How far the pill's actions are inside its ends",
        px(navigation::PILL_ROOM),
    );
    cited.value(
        "pill-symbol",
        "An action's symbol on the pill",
        px(navigation::PILL_SYMBOL),
    );
}

fn containers(cited: &mut Cited) {
    use crate::{dialog, menu, navigation, preferences};
    cited.value(
        "sheet-radius",
        "How round a dialog is",
        px(dialog::SHEET_RADIUS),
    );
    cited.value(
        "dialog-header",
        "How tall a dialog's header is",
        px(dialog::DIALOG_HEADER),
    );
    cited.value(
        "preferences-width",
        "How wide a dialog of settings is",
        px(preferences::SETTINGS_DIALOG_WIDTH),
    );
    cited.value(
        "alert-radius",
        "How round an alert is",
        px(dialog::ALERT_RADIUS),
    );
    cited.value(
        "alert-width",
        "How wide an alert is",
        px(dialog::ALERT_WIDTH),
    );
    cited.value(
        "dialog-room",
        "The room a dialog keeps on each side before it lies along the bottom",
        px(dialog::DIALOG_ROOM),
    );
    cited.value(
        "bottom-inset",
        "How far a sheet along the bottom keeps from the window's edges",
        px(dialog::BOTTOM_INSET),
    );
    cited.value(
        "bottom-radius",
        "How round a sheet along the bottom is",
        px(dialog::BOTTOM_RADIUS),
    );
    cited.value(
        "bottom-answer",
        "How tall an alert's answer along the bottom is",
        px(dialog::BOTTOM_ANSWER),
    );
    cited.value("toast", "How tall a toast is", px(dialog::TOAST));
    cited.value(
        "toast-bottom",
        "How far a toast is from the window's bottom",
        px(dialog::TOAST_BOTTOM),
    );
    cited.value(
        "banner",
        "How tall a banner of one line is",
        px(dialog::BANNER_HEIGHT),
    );
    cited.value("menu-radius", "How round a menu is", px(menu::RADIUS));
    cited.value("menu-item", "How tall a menu's item is", px(menu::ITEM));
    cited.value(
        "menu-room",
        "Room inside a menu round its items",
        px(menu::PADDING),
    );
    cited.value(
        "popover-radius",
        "How round the card of a combo row's or a button's choices is",
        px(crate::rows::MENU_RADIUS),
    );
    cited.value(
        "popover-item",
        "How tall a choice on that card is",
        px(crate::menu::ITEM),
    );
    cited.value(
        "popover-least",
        "How wide that card is at least",
        px(crate::rows::MENU_WIDTH),
    );
    cited.value(
        "empty-state-icon",
        "An empty state's icon",
        px(navigation::EMPTY_STATE_ICON),
    );
    cited.value(
        "tab-widths",
        "How wide a tab is, from its least to its most",
        format!(
            "{} to {}",
            px(navigation::TAB_LEAST),
            px(navigation::TAB_MOST)
        ),
    );
    cited.value(
        "empty-state-width",
        "How wide an empty state's words run at most",
        px(navigation::EMPTY_STATE_WIDTH),
    );
}

fn room(cited: &mut Cited) {
    use crate::{controls, dialog, menu, navigation, rows, table};
    cited.value(
        "tooltip-sides",
        "How far a tooltip's words are inside its ends",
        px(controls::TOOLTIP_SIDES),
    );
    cited.value(
        "spin-field",
        "How wide a spin row's field is",
        px(rows::SPIN_FIELD),
    );
    cited.value(
        "spin-button",
        "A spin row's round buttons",
        px(rows::SPIN_BUTTON),
    );
    cited.value(
        "spin-spacing",
        "Room between a spin row's field and buttons",
        px(rows::SPIN_SPACING),
    );
    cited.value(
        "alert-sides",
        "How far an alert's words are from its sides",
        px(dialog::ALERT_SIDES),
    );
    cited.value(
        "alert-top",
        "How far an alert's heading is from its top",
        px(dialog::ALERT_TOP),
    );
    cited.value(
        "answer-spacing",
        "Room between an alert's answers",
        px(dialog::ANSWER_SPACING),
    );
    cited.value(
        "bottom-answer-spacing",
        "Room between an alert's answers along the bottom",
        px(dialog::BOTTOM_ANSWER_SPACING),
    );
    cited.value(
        "toast-sides",
        "How far a toast keeps from the window's sides",
        px(dialog::TOAST_SIDES),
    );
    cited.value(
        "menu-item-sides",
        "How far a menu item's label is inside its ends",
        px(menu::ITEM_SIDES),
    );
    cited.value(
        "popover-room",
        "Room inside that card round its choices",
        px(rows::MENU_PADDING),
    );
    cited.value(
        "popover-item-sides",
        "How far a choice's words are inside its ends",
        px(rows::MENU_ROW_SIDES),
    );
    cited.value(
        "empty-state-spacing",
        "Room between an empty state's icon, title and words",
        px(navigation::EMPTY_STATE_SPACING),
    );
    cited.value(
        "tabs-room",
        "Room inside a tab bar round its tabs",
        px(navigation::TABS_ROOM),
    );
    cited.value(
        "index-width",
        "How wide an index's marks are",
        px(navigation::INDEX_WIDTH),
    );
    cited.value(
        "table-row",
        "How tall a table's rows and its titles are",
        px(table::ROW),
    );
    cited.value(
        "table-cell-sides",
        "Room at the sides of a table's cells",
        px(table::CELL_SIDES),
    );
}

fn colour(cited: &mut Cited, light: &Style, dark: &Style) {
    let accents: Vec<Vec<String>> = meridian_accent::NAMED
        .iter()
        .map(|preset| {
            let mut name = preset.name.to_owned();
            name[..1].make_ascii_uppercase();
            vec![name, hex(rgb(preset.color))]
        })
        .collect();
    cited.table("accents", &["Accent", "Colour"], &accents);
    cited.value(
        "accent-default",
        "The accent a session starts with",
        hex(light.accent.background),
    );
    let form = |name: &str, light: Color, dark: Color| vec![name.to_owned(), hex(light), hex(dark)];
    cited.table(
        "accent-forms",
        &["Form", "Light", "Dark"],
        &[
            form("Fill", light.accent.background, dark.accent.background),
            form("Button", light.accent.button, dark.accent.button),
            form("Soft", light.accent.soft, dark.accent.soft),
            form("Standing alone", light.accent.color, dark.accent.color),
        ],
    );
    signals_and_surfaces(cited, light, dark);
    shades(cited, light, dark);
}

fn signals_and_surfaces(cited: &mut Cited, light: &Style, dark: &Style) {
    let signals = [
        ("Destructive", light.destructive, dark.destructive),
        ("Success", light.success, dark.success),
        ("Warning", light.warning, dark.warning),
        ("Error", light.error, dark.error),
    ];
    let signals: Vec<Vec<String>> = signals
        .into_iter()
        .map(|(name, light, dark)| {
            vec![
                name.to_owned(),
                hex(light.background),
                hex(light.color),
                hex(dark.background),
                hex(dark.color),
            ]
        })
        .collect();
    cited.table(
        "signals",
        &[
            "Colour",
            "Light fill",
            "Light, standing alone",
            "Dark fill",
            "Dark, standing alone",
        ],
        &signals,
    );
    let surface = |name: &str, light: (Color, Color), dark: (Color, Color)| {
        vec![
            name.to_owned(),
            format!("{}, text {}", hex(light.0), hex(light.1)),
            format!("{}, text {}", hex(dark.0), hex(dark.1)),
        ]
    };
    cited.value(
        "surface-tint",
        "How much of the accent tinted surfaces take at most",
        share(meridian_accent::surface_tint(1.0)),
    );
    cited.table(
        "surfaces",
        &["Surface", "Light", "Dark"],
        &[
            surface(
                "Window's ground",
                (light.dialog.background, light.dialog.foreground),
                (dark.dialog.background, dark.dialog.foreground),
            ),
            surface(
                "Sidebar",
                (light.sidebar.background, light.sidebar.foreground),
                (dark.sidebar.background, dark.sidebar.foreground),
            ),
            surface(
                "Raised",
                (light.card.background, light.card.foreground),
                (dark.card.background, dark.card.foreground),
            ),
            surface(
                "Overlay",
                (light.overlay.background, light.overlay.foreground),
                (dark.overlay.background, dark.overlay.foreground),
            ),
            vec![
                "Segmented control's thumb".to_owned(),
                hex(light.thumb),
                hex(dark.thumb),
            ],
        ],
    );
}

fn shades(cited: &mut Cited, light: &Style, dark: &Style) {
    cited.value(
        "dim",
        "How much of its colour secondary text is",
        share(DIM),
    );
    cited.value(
        "line",
        "How much of the text's colour a hairline is",
        share(LINE),
    );
    cited.value(
        "disabled",
        "How much of its colour what cannot be used is",
        share(DISABLED),
    );
    let (page, dark_page, glass, row) = (
        light.controls(false),
        dark.controls(false),
        light.controls(true),
        light.list_row(),
    );
    let shades = [
        ("At rest", page.fill, dark_page.fill, glass.fill, row.fill),
        (
            "Under the pointer",
            page.hover,
            dark_page.hover,
            glass.hover,
            row.hover,
        ),
        (
            "Pressed",
            page.pressed,
            dark_page.pressed,
            glass.pressed,
            row.pressed,
        ),
    ];
    let shades: Vec<Vec<String>> = shades
        .into_iter()
        .map(|(state, page, dark_page, glass, row)| {
            vec![
                state.to_owned(),
                share(page),
                share(dark_page),
                share(glass),
                share(row),
            ]
        })
        .collect();
    cited.table(
        "control-shades",
        &[
            "State",
            "Control on a page, light",
            "Control on a page, dark",
            "Control on glass",
            "Row of a card list",
        ],
        &shades,
    );
    let (_, width) = light.focus_ring();
    cited.value("focus-ring-width", "The focus ring's width", px(width));
    cited.value(
        "item-hover",
        "How much of the accent's soft tint an item of many is under the pointer",
        share(crate::controls::WASH_HOVER),
    );
    cited.value(
        "item-chosen-hover",
        "How much of the accent's soft tint a chosen item of many is under the pointer",
        share(crate::controls::WASH_CHOSEN_HOVER),
    );
    cited.value(
        "selection-accent",
        "How much of the accent selected text is drawn over",
        share(light.selection()[3]),
    );
    cited.value(
        "avatar-colours",
        "How many colours avatars without a picture are painted in",
        AVATARS.len().to_string(),
    );
}

fn glass(cited: &mut Cited, light: &Style, dark: &Style) {
    let tiers = [
        ("Bar, dock, pill", Tier::Bar),
        ("Card", Tier::Card),
        ("Menu, tooltip", Tier::Menu),
        ("Dialog", Tier::Dialog),
        ("All of the screen", Tier::Backdrop),
    ];
    let rows: Vec<Vec<String>> = tiers
        .iter()
        .map(|&(name, tier)| {
            let (light, dark) = (light.glass(tier), dark.glass(tier));
            vec![
                name.to_owned(),
                light.frost.to_string(),
                hex(light.fill),
                hex(dark.fill),
            ]
        })
        .collect();
    cited.table(
        "glass-tiers",
        &["Tier", "Frost", "Light fill", "Dark fill"],
        &rows,
    );
    cited.value(
        "glass-rim-light",
        "The rim inside light glass",
        hex(light.glass(Tier::Card).rim),
    );
    cited.value(
        "glass-rim-dark",
        "The rim inside dark glass",
        hex(dark.glass(Tier::Card).rim),
    );
    cited.value(
        "glass-chosen",
        "How much of the accent a chosen control set into glass is",
        share(light.glass(Tier::Card).accent[3]),
    );
    let shadows = &light.shadows;
    let rows = [
        ("Bar, pill, menu", shadows.bar),
        ("Card", shadows.card),
        ("Dialog", shadows.dialog),
    ];
    let rows: Vec<Vec<String>> = rows
        .into_iter()
        .map(|(name, shadow)| [vec![name.to_owned()], cast(shadow)].concat())
        .collect();
    cited.table("shadows", &["Casts", "Down", "Blur", "Black"], &rows);
    cited.value(
        "window-radius",
        "How round a window's corners are",
        px(WINDOW_RADIUS),
    );
    let layers = |name: &str, shadow: WindowShadow| -> Vec<Vec<String>> {
        shadow
            .layers
            .iter()
            .map(|layer| {
                vec![
                    name.to_owned(),
                    px(layer.spread),
                    px(layer.deviation),
                    share(layer.alpha),
                ]
            })
            .collect()
    };
    cited.table(
        "window-shadow",
        &["Window", "Grown by", "Blurred by", "Black"],
        &[
            layers("With the focus", WindowShadow::ACTIVE),
            layers("Without it", WindowShadow::INACTIVE),
        ]
        .concat(),
    );
    let (on_light, on_dark) = (light.tile_on(), dark.tile_on());
    cited.value(
        "tile-on-light",
        "How much of the accent a tile that is on is, light",
        share(on_light.fill[3] / light.accent.color[3]),
    );
    cited.value(
        "tile-on-dark",
        "How much of the accent a tile that is on is, dark",
        share(on_dark.fill[3] / dark.accent.color[3]),
    );
    let (lit, _) = light.lit();
    cited.value(
        "lit",
        "How much of the accent what is lit on glass is",
        share(lit.fill[3] / light.accent.color[3]),
    );
}

fn type_and_motion(cited: &mut Cited) {
    let fonts = [
        ("Body text", Font::BODY),
        (
            "Headings, a section's title, a page's on the toolbar",
            Font::HEADING,
        ),
        ("A card's, an alert's or an empty page's title", Font::TITLE),
        ("A root page's large title", Font::LARGE_TITLE),
        ("Captions, a row's subtitle", Font::SMALL),
    ];
    let fonts: Vec<Vec<String>> = fonts
        .into_iter()
        .map(|(use_, font)| {
            // A description leaves the regular weight unwritten.
            let written = font.to_string();
            let written = if written.starts_with(|c: char| c.is_ascii_digit()) {
                format!("Regular {written}")
            } else {
                written
            };
            vec![use_.to_owned(), written]
        })
        .collect();
    cited.table("fonts", &["Text", "Weight and size"], &fonts);
    let springs = [
        (
            "Quick",
            Spring::QUICK,
            "Hovering, pressing, a small thing changing",
        ),
        ("Swift", Spring::SWIFT, "Menus, popovers and what leaves"),
        ("Smooth", Spring::SMOOTH, "Windows, cards, pages"),
        ("Slow", Spring::SLOW, "What takes the whole screen"),
    ];
    let springs: Vec<Vec<String>> = springs
        .into_iter()
        .map(|(name, spring, use_)| {
            vec![
                name.to_owned(),
                millis(spring),
                format!("{} ms", spring.settled_millis()),
                use_.to_owned(),
            ]
        })
        .collect();
    cited.table(
        "springs",
        &["Spring", "Response", "Settled", "For"],
        &springs,
    );
    cited.value(
        "shake",
        "How long a shake lasts, as a wrong password shakes its field",
        format!("{} ms", SHAKE.as_millis()),
    );
    cited.value(
        "spring-loading",
        "How long what is dragged rests over a place before it opens",
        format!("{} ms", SPRING_LOADING.as_millis()),
    );
}

fn rgb(color: u32) -> Color {
    let channel = |shift: u32| ((color >> shift) & 0xff) as f32 / 255.0;
    [channel(16), channel(8), channel(0), 1.0]
}

fn included(pages: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let mut folders = vec![pages.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "md") {
                let text = fs::read_to_string(&path).unwrap_or_default();
                for rest in text.split("{{#include values.txt:").skip(1) {
                    let name: String = rest
                        .chars()
                        .take_while(|character| {
                            character.is_ascii_alphanumeric() || *character == '-'
                        })
                        .collect();
                    names.push(name);
                }
            }
        }
    }
    names
}

#[test]
fn the_guidelines_give_the_values_the_widgets_use() {
    let cited = cited();
    let pages = Path::new(PAGES);
    let written = [
        (pages.join("values.txt"), cited.anchored.clone()),
        (pages.join("values.md"), cited.page()),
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
            "{} is not what the widgets use: run `MERIDIAN_HIG_WRITE=1 cargo test -p \
             meridian-toolkit --lib hig` and commit it",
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
            "a chapter includes `{name}`, which values.txt does not hold"
        );
    }
}

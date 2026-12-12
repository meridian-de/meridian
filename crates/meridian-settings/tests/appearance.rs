use super::*;
use meridian_testing::close_to;

// On the Themes and Fonts pages.
const TALL_HEIGHT: i32 = 2150;

const RED: [u8; 4] = [0xE0, 0x40, 0x40, 0xFF];
const BLUE: [u8; 4] = [0x30, 0x30, 0xA0, 0xFF];
const GREEN: [u8; 4] = [0x40, 0xA0, 0x40, 0xFF];
const YELLOW: [u8; 4] = [0xE0, 0xC0, 0x30, 0xFF];
const GREY: [u8; 4] = [0x80, 0x80, 0x80, 0xFF];
const WHITE: [u8; 4] = [0xF0, 0xF0, 0xF0, 0xFF];
const BLACK: [u8; 4] = [0x10, 0x10, 0x10, 0xFF];
const ACCENT: [u8; 3] = [0x0f, 0x8b, 0x8d];

fn picture_differs(settings: &Settings) -> bool {
    let row = settings.view(&[], Role::ToggleButton, "Different in Dark Style");
    let (_, y) = row.middle();
    let image = settings.session.compositor().screenshot();
    (row.x..row.x + row.width).any(|x| close_to(image.pixel(x, y), ACCENT, 12))
}

fn shown_tile(settings: &Settings, name: &str) -> Option<View> {
    let window = settings.session.compositor().window(settings.window);
    (settings.access().views(APPLICATION).into_iter())
        .find(|view| {
            view.name == name && [Role::Button as u32, Role::Panel as u32].contains(&view.role)
        })
        .map(|view| View {
            x: window.x + view.x,
            y: window.y + view.y,
            ..view
        })
}

fn tile_shows(settings: &Settings, name: &str, (across, down): (f64, f64), color: [u8; 4]) -> bool {
    shown_tile(settings, name).is_some_and(|tile| {
        let x = tile.x + (f64::from(tile.width) * across) as i32;
        let y = tile.y + (f64::from(tile.height) * down) as i32;
        let [red, green, blue, _] = color;
        close_to(settings.pixel(x, y), [red, green, blue], 12)
    })
}

fn pair_shows(settings: &Settings) -> bool {
    tile_shows(settings, "Pair", (0.2, 0.2), RED)
        && tile_shows(settings, "Pair", (0.85, 0.85), BLUE)
}

fn slider_end(settings: &Settings, name: &str) -> (i32, i32) {
    along(&settings.view(&[], Role::Slider, name), 0.97)
}

fn builder() -> SessionBuilder {
    Session::builder()
        .size(1600, 2200)
        .config::<groups::Windows>(|windows| {
            "close,minimize,maximize:".clone_into(&mut windows.button_layout);
        })
}

fn settings() -> Settings {
    Settings::start(builder())
        .tall(TALL_HEIGHT)
        .at(Page::Appearance)
}

fn picture(path: &std::path::Path, color: [u8; 4]) -> String {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    meridian_testing::Image {
        width: 64,
        height: 40,
        pixels: color.repeat(64 * 40),
    }
    .write_png(path)
    .unwrap();
    format!("file://{}", path.display())
}

fn install_wallpapers(session: &Session) -> (String, String, String) {
    let pictures = session.directory().join("share/backgrounds");
    let (day, night, plain) = (
        picture(&pictures.join("day.png"), RED),
        picture(&pictures.join("night.png"), BLUE),
        picture(&pictures.join("plain.png"), GREEN),
    );
    let path = |uri: &str| uri.trim_start_matches("file://").to_owned();
    let list = session
        .directory()
        .join("share/meridian/wallpapers/test.xml");
    std::fs::create_dir_all(list.parent().unwrap()).unwrap();
    std::fs::write(
        list,
        format!(
            "<wallpapers>\
             <wallpaper><name>Pair</name><filename>{}</filename>\
             <filename-dark>{}</filename-dark></wallpaper>\
             <wallpaper><name>Plain</name><filename>{}</filename></wallpaper>\
             </wallpapers>",
            path(&day),
            path(&night),
            path(&plain)
        ),
    )
    .unwrap();
    (day, night, plain)
}

fn pictures(session: &Session) -> (String, String) {
    let wallpaper = session.config().get::<groups::Wallpaper>();
    (wallpaper.picture, wallpaper.dark_picture)
}

fn wait_pictures(settings: &Settings, what: &str, set: impl Fn((String, String)) -> bool) {
    wait_until(what, || set(pictures(&settings.session)));
}

fn set_pictures(session: &Session, light: &str, dark: &str) {
    (session.config())
        .update::<groups::Wallpaper>(|wallpaper| {
            light.clone_into(&mut wallpaper.picture);
            dark.clone_into(&mut wallpaper.dark_picture);
        })
        .expect("the wallpaper written");
}

#[test]
fn dark_style_reaches_the_titlebars() {
    let settings = settings();
    let before = settings.titlebar();
    settings.click_on(Role::Button, "Dark");
    wait_until("the dark style", || {
        appearance(&settings).style == groups::Style::Dark
    });
    wait_until("the titlebar to darken", || {
        brightness(settings.titlebar()) < brightness(before)
    });
    settings.click_on(Role::Button, "Light");
    wait_until("the light style", || {
        appearance(&settings).style == groups::Style::Light
    });
}

#[test]
fn a_change_made_elsewhere_shows() {
    let settings = settings();
    // On the outline drawn round the dark card when it is chosen.
    let card = settings.view(&[], Role::Button, "Dark");
    let outline = (card.x - 2, card.y + card.height / 3);
    let before = settings.pixel(outline.0, outline.1);
    (settings.session.config())
        .update(|appearance: &mut groups::Appearance| appearance.style = groups::Style::Dark)
        .expect("the appearance written");
    wait_until("the dark card to be outlined", || {
        settings.pixel(outline.0, outline.1) != before
    });
}

#[test]
fn the_dark_style_on_a_schedule() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Dark Style on a Schedule");
    wait_until("the schedule on", || {
        appearance(&settings).dark_style_scheduled
    });
    // An hour later than it starts out.
    settings.click_within(
        &[(Role::Panel, "From"), (Role::Panel, "Hour")],
        Role::Button,
        "Increase",
    );
    wait_until("the schedule from 21:00", || {
        appearance(&settings).dark_style_from == 1260
    });
}

#[test]
fn the_dark_style_schedule_toggles_am_pm_in_twelve_hour_format() {
    let settings = settings();
    settings
        .session
        .config()
        .update(|panel: &mut groups::Panel| panel.clock_format = groups::HourFormat::TwelveHour)
        .expect("12-hour clock written");
    settings.click_on(Role::ToggleButton, "Dark Style on a Schedule");
    wait_until("the schedule on", || {
        appearance(&settings).dark_style_scheduled
    });
    let before = appearance(&settings).dark_style_from;
    assert_eq!(before, 1200);
    settings.click_within(&[(Role::Panel, "From")], Role::Button, "PM");
    wait_until("the schedule switched to AM", || {
        appearance(&settings).dark_style_from == 480
    });
}

#[test]
fn an_accent_color() {
    let settings = settings();
    settings.click_on(Role::Button, "Slate");
    wait_until("a slate accent", || {
        appearance(&settings).accent == groups::Accent::Slate
    });
}

#[test]
fn the_accent_taken_from_the_wallpaper_and_given_back() {
    let settings = settings();
    settings.click_on(Role::Button, "From Wallpaper");
    wait_until("the wallpaper's accent", || {
        appearance(&settings).accent_from_wallpaper
    });
    settings.click_on(Role::Button, "Violet");
    wait_until("a violet accent", || {
        let set = appearance(&settings);
        !set.accent_from_wallpaper && set.accent == groups::Accent::Violet
    });
}

#[test]
fn a_schedule_already_on_is_shut() {
    let settings = Settings::start(builder().config(|appearance: &mut groups::Appearance| {
        appearance.dark_style_scheduled = true;
    }))
    .tall(TALL_HEIGHT)
    .at(Page::Appearance);
    settings.view(&[], Role::Button, "Slate");
    assert!(
        !(settings.access().views(APPLICATION).iter()).any(|view| view.name == "From"),
        "its hours show"
    );
    settings.click_on(Role::Button, "Slate");
    wait_until("a slate accent", || {
        appearance(&settings).accent == groups::Accent::Slate
    });
}

#[test]
fn a_pair_of_pictures_is_chosen_from_its_tile() {
    let wallpapers = std::cell::OnceCell::new();
    let settings = Settings::prepared(builder(), |session| {
        let _ = wallpapers.set(install_wallpapers(session));
    })
    .tall(TALL_HEIGHT)
    .at(Page::Appearance);
    let (day, night, _) = wallpapers.get().unwrap();
    wait_until("the tile to show the pair", || pair_shows(&settings));
    settings.click_on(Role::Button, "Pair");
    wait_pictures(&settings, "the pair set", |(light, dark)| {
        light == *day && dark == *night
    });
}

#[test]
fn the_dark_style_gets_a_picture_of_its_own_until_the_switch_is_off() {
    let wallpapers = std::cell::OnceCell::new();
    let settings = Settings::prepared(builder(), |session| {
        let _ = wallpapers.set(install_wallpapers(session));
    })
    .tall(TALL_HEIGHT)
    .at(Page::Appearance);
    let (day, night, plain) = wallpapers.get().unwrap();
    wait_until("the tile to show the pair", || pair_shows(&settings));
    settings.click_on(Role::Button, "Pair");
    wait_pictures(&settings, "the pair set", |(light, _)| light == *day);
    settings.click_on(Role::ToggleButton, "Different in Dark Style");
    settings.click_on(Role::RadioButton, "The picture of the dark style");
    settings.click_on(Role::Button, "Plain");
    wait_pictures(&settings, "a dark picture of its own", |(light, dark)| {
        light == *day && dark == *plain
    });
    // The light style is in use, and its picture is half of the pair.
    settings.click_on(Role::ToggleButton, "Different in Dark Style");
    wait_pictures(&settings, "the pair's night", |(_, dark)| dark == *night);
}

#[test]
fn a_wallpaper_set_elsewhere_has_a_tile_while_it_is_set() {
    let wallpapers = std::cell::OnceCell::new();
    let settings = Settings::prepared(builder(), |session| {
        let _ = wallpapers.set(install_wallpapers(session));
    })
    .tall(TALL_HEIGHT)
    .at(Page::Appearance);
    let (_, _, plain) = wallpapers.get().unwrap();
    let other = picture(&settings.session.directory().join("other.png"), YELLOW);
    set_pictures(&settings.session, &other, "");
    wait_until("a tile of its own", || {
        tile_shows(&settings, "other.png", (0.5, 0.5), YELLOW)
    });
    settings.click_on(Role::Button, "Plain");
    wait_pictures(&settings, "the plain picture", |(light, _)| light == *plain);
    wait_until("its tile to go", || {
        shown_tile(&settings, "other.png").is_none()
    });
}

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const CHOOSER_XML: &str = r#"<node><interface name="org.freedesktop.portal.FileChooser">
  <method name="OpenFile">
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/>
    <arg type="o" direction="out"/>
  </method>
</interface></node>"#;

fn with_chooser() -> (Settings, Service) {
    use std::collections::HashMap;

    use zbus::zvariant::{OwnedObjectPath, OwnedValue};

    let mut portal = None;
    let settings = Settings::prepared(builder(), |session| {
        portal = Some(
            Service::builder(PORTAL)
                .object(PORTAL_PATH, CHOOSER_XML, |call| {
                    let (_, _, options): (String, String, HashMap<String, OwnedValue>) =
                        call.args();
                    let token: String =
                        meridian_loop::bus::get(&options, "handle_token").expect("handle_token");
                    let sender = call.sender.as_deref().unwrap_or_default();
                    let request = format!(
                        "{PORTAL_PATH}/request/{}/{token}",
                        sender.trim_start_matches(':').replace('.', "_")
                    );
                    Ok(Reply::with((
                        OwnedObjectPath::try_from(request).expect("a path"),
                    )))
                })
                .start(session.session_bus().address()),
        );
    })
    .tall(TALL_HEIGHT)
    .at(Page::Appearance);
    (settings, portal.expect("portal"))
}

fn choose(portal: &Service, paths: &[&std::path::Path]) {
    use std::collections::HashMap;

    use zbus::zvariant::OwnedValue;

    wait_until("the chooser asked", || {
        !portal.calls_to("OpenFile").is_empty()
    });
    let call = portal.calls_to("OpenFile").remove(0);
    let (parent, title, options): (String, String, HashMap<String, OwnedValue>) = call.args();
    assert!(
        parent
            .strip_prefix("wayland:")
            .is_some_and(|handle| !handle.is_empty()),
        "over no window: {parent:?}"
    );
    assert_eq!(title, "Add Pictures");
    let multiple: bool = meridian_loop::bus::get(&options, "multiple").expect("multiple");
    assert!(multiple);
    let token: String = meridian_loop::bus::get(&options, "handle_token").expect("handle_token");
    let sender = call.sender.expect("sender");
    let request = format!(
        "{PORTAL_PATH}/request/{}/{token}",
        sender.trim_start_matches(':').replace('.', "_")
    );
    let uris: Vec<String> = paths
        .iter()
        .map(|path| format!("file://{}", path.display()))
        .collect();
    let results = HashMap::from([("uris", value(uris))]);
    // To the caller alone, as the portal answers.
    portal
        .connection()
        .emit_signal(
            Some(sender.as_str()),
            request.as_str(),
            "org.freedesktop.portal.Request",
            "Response",
            &(0u32, results),
        )
        .expect("portal response emitted");
}

#[test]
fn a_picture_is_added() {
    let (settings, portal) = with_chooser();
    let chosen = settings.session.directory().join("holiday.png");
    picture(&chosen, YELLOW);
    settings.click_on(Role::Button, "Add Picture…");
    choose(&portal, &[&chosen]);
    let copy = settings
        .session
        .directory()
        .join("data/backgrounds/holiday.png");
    let copied = format!("file://{}", copy.display());
    wait_pictures(&settings, "the copy set", |(light, _)| light == copied);
    assert!(copy.exists());
    wait_until("its tile", || {
        tile_shows(&settings, "holiday.png", (0.5, 0.5), YELLOW)
    });
}

#[test]
fn several_pictures_are_added_at_once() {
    let (settings, portal) = with_chooser();
    let folder = settings.session.directory().join("picks");
    let (first, second) = (folder.join("first.png"), folder.join("second.png"));
    picture(&first, YELLOW);
    picture(&second, GREEN);
    settings.click_on(Role::Button, "Add Picture…");
    choose(&portal, &[&first, &second]);
    let added = settings.session.directory().join("data/backgrounds");
    let first = format!("file://{}", added.join("first.png").display());
    wait_pictures(&settings, "the first set", |(light, _)| light == first);
    assert!(added.join("second.png").exists());
    // The latest first.
    wait_until("their tiles", || {
        tile_shows(&settings, "second.png", (0.5, 0.5), GREEN)
            && tile_shows(&settings, "first.png", (0.5, 0.5), YELLOW)
    });
    let (first, second) = (
        shown_tile(&settings, "first.png").unwrap(),
        shown_tile(&settings, "second.png").unwrap(),
    );
    assert!(second.x < first.x, "{second:?} after {first:?}");
}

#[test]
fn a_picture_is_set_from_the_command_line() {
    let settings = settings();
    let chosen = settings.session.directory().join("holiday.png");
    picture(&chosen, YELLOW);
    let mut command = settings.session.command(SETTINGS);
    command.args(["--set-wallpaper", &chosen.display().to_string()]);
    assert!(command.status().unwrap().success());
    let copy = format!(
        "file://{}",
        settings
            .session
            .directory()
            .join("data/backgrounds/holiday.png")
            .display()
    );
    wait_pictures(&settings, "the copy set", |(light, dark)| {
        light == copy && dark == copy
    });
    wait_until("its tile", || {
        tile_shows(&settings, "holiday.png", (0.5, 0.5), YELLOW)
    });
}

#[test]
fn a_picture_is_set_from_the_command_line_without_a_window() {
    let session = builder().start();
    let chosen = session.directory().join("holiday.png");
    picture(&chosen, YELLOW);
    let mut command = session.command(SETTINGS);
    command.env("XDG_DATA_DIRS", system_data(&session));
    command.args(["--set-wallpaper", &chosen.display().to_string()]);
    assert!(command.status().unwrap().success());
    assert_eq!(
        pictures(&session).0,
        format!(
            "file://{}",
            session
                .directory()
                .join("data/backgrounds/holiday.png")
                .display()
        )
    );
    assert_eq!(session.compositor().windows(), []);
    let mut missing = session.command(SETTINGS);
    missing.args(["--set-wallpaper", "/nonexistent/picture.png"]);
    assert!(!missing.status().unwrap().success());
}

#[test]
fn a_picture_removed_is_brought_back_or_put_in_the_trash() {
    let added = std::cell::OnceCell::new();
    let settings = Settings::prepared(builder(), |session| {
        let path = session.directory().join("data/backgrounds/mine.png");
        let uri = picture(&path, YELLOW);
        set_pictures(session, &uri, &uri);
        let _ = added.set(path);
    })
    .tall(TALL_HEIGHT)
    .at(Page::Appearance);
    let path = added.get().unwrap();
    let mine = format!("file://{}", path.display());
    let tile = || tile_shows(&settings, "mine.png", (0.3, 0.7), YELLOW);
    let remove =
        || settings.click_within(&[(Role::Panel, "mine.png")], Role::Button, "Remove Picture");
    wait_until("its tile", tile);
    remove();
    // The pictures the system sets take its place.
    wait_until("another picture set", || {
        pictures(&settings.session).0 != mine
    });
    wait_until("its tile to go", || !tile());
    assert!(path.exists(), "deleted while it can be brought back");
    settings.click_on(Role::Button, "Undo");
    wait_pictures(&settings, "it set again", |(light, dark)| {
        light == mine && dark == mine
    });
    wait_until("its tile back", tile);
    remove();
    wait_until("its tile to go again", || !tile());
    // Leaving the page is the last chance to bring it back.
    settings.open(Page::Themes);
    let trashed = settings
        .session
        .directory()
        .join("data/Trash/files/mine.png");
    wait_until("it in the trash", || !path.exists() && trashed.exists());
}

#[test]
fn two_lines_of_tiles_until_all_are_asked_for() {
    let wallpapers = std::cell::OnceCell::new();
    let settings = Settings::prepared(builder(), |session| {
        let _ = wallpapers.set(install_wallpapers(session));
        // Added, the latest first: gray, yellow, blue, red, white and
        // black, and then the pair, before the green one installed.
        let folder = session.directory().join("data/backgrounds");
        for (name, color) in [
            ("black", BLACK),
            ("white", WHITE),
            ("red", RED),
            ("blue", BLUE),
            ("yellow", YELLOW),
            ("grey", GREY),
        ] {
            picture(&folder.join(format!("{name}.png")), color);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    })
    .tall(TALL_HEIGHT)
    .at(Page::Appearance);
    let (_, _, plain) = wallpapers.get().unwrap();
    let add = settings.view(&[], Role::Button, "Add Picture…");
    let mut last = None;
    wait_until("the pair last of the two lines", || {
        last = shown_tile(&settings, "Pair");
        pair_shows(&settings)
            && tile_shows(&settings, "grey.png", (0.5, 0.5), GREY)
            && shown_tile(&settings, "grey.png").is_some_and(|grey| grey.y == add.y)
            && shown_tile(&settings, "Plain").is_none()
    });
    let last = last.unwrap();
    assert!(last.y > add.y, "the pair on the first line");
    // Set, the one left out takes the last place shown.
    set_pictures(&settings.session, plain, plain);
    wait_until("the picture set in sight", || {
        tile_shows(&settings, "Plain", (0.5, 0.5), GREEN)
            && shown_tile(&settings, "Plain")
                .is_some_and(|tile| (tile.x, tile.y) == (last.x, last.y))
    });
    settings.click_on(Role::Button, "Show All");
    wait_until("every tile in its place", || {
        shown_tile(&settings, "Pair").is_some_and(|tile| (tile.x, tile.y) == (last.x, last.y))
            && shown_tile(&settings, "Plain").is_some_and(|tile| tile.x == add.x && tile.y > last.y)
    });
}

#[test]
fn the_background_header_stays_over_the_grid_scrolled() {
    let wallpapers = std::cell::OnceCell::new();
    let set = std::cell::OnceCell::new();
    let settings = Settings::prepared(builder(), |session| {
        let _ = wallpapers.set(install_wallpapers(session));
        let folder = session.directory().join("data/backgrounds");
        for (name, color) in [
            ("black", BLACK),
            ("white", WHITE),
            ("red", RED),
            ("blue", BLUE),
            ("yellow", YELLOW),
            ("grey", GREY),
        ] {
            picture(&folder.join(format!("{name}.png")), color);
        }
        // A picture of its own for each style, for the toggle to show.
        let elsewhere = session.directory().join("elsewhere");
        let day = picture(&elsewhere.join("day.png"), YELLOW);
        let night = picture(&elsewhere.join("night.png"), GREEN);
        set_pictures(session, &day, &night);
        let _ = set.set(day);
    })
    .at(Page::Appearance);
    let (_, night, _) = wallpapers.get().unwrap();
    let compositor = settings.session.compositor();
    let scroll = |steps| {
        compositor.move_pointer(600, 588);
        compositor.scroll(0.0, steps);
        compositor.settle();
    };
    scroll(5.0);
    settings.click_on(Role::Button, "Show All");
    scroll(3.0);
    // The pinned header's, under the toolbar, over its own header
    // scrolled under it.
    let pinned = (settings.views(&[], Role::RadioButton, "The picture of the dark style"))
        .into_iter()
        .max_by_key(|toggle| toggle.y)
        .unwrap();
    let (x, y) = pinned.middle();
    settings.click(x, y);
    settings.click_on(Role::Button, "Pair");
    let day = set.get().unwrap();
    wait_pictures(&settings, "the pair's night", |(light, dark)| {
        light == *day && dark == *night
    });
}

#[test]
fn a_night_picture_removed_leaves_the_day_s_for_both() {
    let pictures = std::cell::OnceCell::new();
    let settings = Settings::prepared(builder(), |session| {
        let folder = session.directory().join("data/backgrounds");
        let day = picture(&folder.join("day.png"), YELLOW);
        let night = picture(&folder.join("night.png"), GREEN);
        set_pictures(session, &day, &night);
        let _ = pictures.set(day);
    })
    .tall(TALL_HEIGHT)
    .at(Page::Appearance);
    // Each picture has its own tile, the day's first.
    wait_until("the night's tile", || {
        tile_shows(&settings, "night.png", (0.3, 0.7), GREEN)
    });
    // Set elsewhere, the pictures differ, and the switch says so.
    assert!(picture_differs(&settings), "the switch is off");
    settings.click_within(
        &[(Role::Panel, "night.png")],
        Role::Button,
        "Remove Picture",
    );
    let day = pictures.get().unwrap();
    wait_pictures(&settings, "the day's for both", |(light, dark)| {
        light == *day && dark == *day
    });
}

#[test]
fn pictures_set_elsewhere_with_none_listed_differ() {
    let settings = Settings::prepared(builder(), |session| {
        let folder = session.directory().join("elsewhere");
        let day = picture(&folder.join("day.png"), YELLOW);
        let night = picture(&folder.join("night.png"), GREEN);
        set_pictures(session, &day, &night);
    })
    .tall(TALL_HEIGHT)
    .at(Page::Appearance);
    wait_until("the switch on", || picture_differs(&settings));
}

#[test]
fn glass_clear_and_tinted() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Glass");
    wait_until("glass", || glass(&settings).enabled);
    let (x, y) = slider_end(&settings, "Clarity");
    settings.click(x, y);
    wait_until("clear glass", || glass(&settings).clarity > 0.9);
    let (x, y) = slider_end(&settings, "Refraction");
    settings.click(x, y);
    wait_until("glass bending the most", || {
        glass(&settings).refraction > 0.9
    });
    assert!(!glass(&settings).refraction_outward);
    settings.click_on(Role::ToggleButton, "Bend Outward");
    wait_until("glass bending outward", || {
        glass(&settings).refraction_outward
    });
    assert!(glass(&settings).tint);
    settings.click_on(Role::ToggleButton, "Tint with Accent");
    wait_until("untinted glass", || !glass(&settings).tint);
    settings.click_on(Role::ToggleButton, "Tint with Accent");
    wait_until("tinted glass", || glass(&settings).tint);
    let (x, y) = slider_end(&settings, "Tint Strength");
    settings.click(x, y);
    wait_until("strongly tinted glass", || {
        glass(&settings).tint_strength > 0.9
    });
}

#[test]
fn surfaces_tinted_apart_from_glass() {
    let settings = settings();
    let surfaces = || settings.session.config().get::<groups::Surfaces>();
    assert!(surfaces().tint);
    let (x, y) = slider_end(&settings, "Surface Tint Strength");
    settings.click(x, y);
    wait_until("strongly tinted surfaces", || {
        surfaces().tint_strength > 0.9
    });
    settings.click_on(Role::ToggleButton, "Tint Surfaces with Accent");
    wait_until("untinted surfaces", || !surfaces().tint);
    assert!(glass(&settings).tint);
}

#[test]
fn surfaces_shadows_can_be_turned_off() {
    let settings = settings();
    let surfaces = || settings.session.config().get::<groups::Surfaces>();
    assert!(!surfaces().shadows);
    settings.click_on(Role::ToggleButton, "Shadows");
    wait_until("shadows on", || surfaces().shadows);
    settings.click_on(Role::ToggleButton, "Shadows");
    wait_until("shadows off", || !surfaces().shadows);
}

#[test]
fn corners_by_steps_and_simple() {
    let settings = settings();
    let corners = || appearance(&settings).corners;
    let slider = settings.view(&[], Role::Slider, "Corner Size");
    let (x, y) = along(&slider, 0.97);
    settings.click(x, y);
    wait_until("the largest corners", || {
        corners() == groups::Corners::Largest
    });
    let (x, y) = along(&slider, 0.3);
    settings.click(x, y);
    wait_until("small corners", || corners() == groups::Corners::Small);
    settings.click_on(Role::ToggleButton, "Simple Corners");
    wait_until("simple corners", || appearance(&settings).simple_corners);
}

#[test]
fn a_shell_kept_dark() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Always Dark");
    wait_until("the shell kept dark", || appearance(&settings).shell_dark);
}

#[test]
fn a_layout_set_elsewhere_is_kept_until_changed() {
    let settings = settings();
    assert_eq!(windows(&settings).button_layout, "close,minimize,maximize:");
    // Read as buttons on the left, which a new set of buttons keeps.
    settings.choose("Titlebar Buttons", &["Home", "Down"]);
    wait_until("the new set", || {
        windows(&settings).button_layout == "close,minimize:appmenu"
    });
}

const FOCUSED: (Role, &str) = (Role::Panel, "Focused Window");

fn turn_focused(settings: &Settings) {
    settings.click_within(&[FOCUSED], Role::Button, "Increase");
}

#[test]
fn no_window_borders() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Window Borders");
    wait_until("no borders", || !borders(&settings).enabled);
}

#[test]
fn a_border_of_its_own_for_the_focused_window() {
    let settings = settings();
    settings.click_on(Role::Panel, "Window Borders");
    settings.click_on(Role::ToggleButton, "Default Colors");
    wait_until("colours of its own", || !borders(&settings).default_colors);
    // The width's, above the gradients'.
    let (x, y) = settings.views(&[], Role::Button, "Increase")[0].middle();
    settings.click(x, y);
    wait_until("a wider border", || borders(&settings).width == 2);
    turn_focused(&settings);
    wait_until("the gradient turned", || {
        borders(&settings).focused.angle == 60
    });
    let (x, y) = settings.place_within(&[FOCUSED], Role::Button, "End Color");
    settings.click_to_open(x, y);
    settings.click_on(Role::RadioButton, "#e01b24");
    wait_until("the end colour picked", || {
        let focused = borders(&settings).focused;
        focused.start == "#3584e4" && focused.end != "#9141ac"
    });
}

#[test]
fn the_colours_wait_for_default_colours_to_be_off() {
    let settings = settings();
    settings.click_on(Role::Panel, "Window Borders");
    turn_focused(&settings);
    settings.session.compositor().settle();
    assert_eq!(borders(&settings).focused.angle, 45);
}

#[test]
fn border_width_and_gradient_angle_accept_typed_digits() {
    let settings = settings();
    settings.click_on(Role::Panel, "Window Borders");
    settings.click_on(Role::ToggleButton, "Default Colors");
    wait_until("colors of its own", || !borders(&settings).default_colors);
    let width = settings.view(&[(Role::Panel, "Width")], Role::Entry, "Width");
    let (wx, wy) = width.middle();
    settings.click(wx, wy);
    settings.keys(&["Home", "Delete"]);
    settings.session.compositor().type_text("4");
    settings.keys(&["Return"]);
    wait_until("typed border width applied", || {
        borders(&settings).width == 4
    });
    settings.click_within(&[FOCUSED], Role::Entry, "Angle");
    settings.keys(&["Home", "Delete", "Delete"]);
    settings.session.compositor().type_text("90");
    settings.keys(&["Return"]);
    wait_until("typed gradient angle applied", || {
        borders(&settings).focused.angle == 90
    });
}

#[test]
fn animation_speed() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Animations");
    wait_until("animations", || motion(&settings).animations);
    let (x, y) = slider_end(&settings, "Animation Speed");
    settings.click(x, y);
    wait_until("animations to be faster", || motion(&settings).speed > 1.8);
}

#[test]
fn minimize_effect() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Animations");
    wait_until("animations", || motion(&settings).animations);
    let effect = || motion(&settings).minimize_effect;
    assert_eq!(effect(), groups::MinimizeEffect::MagicLamp);
    settings.choose("Minimize Effect", &["Home"]);
    wait_until("scaling", || effect() == groups::MinimizeEffect::Scale);
    settings.choose("Minimize Effect", &["End"]);
    wait_until("the magic lamp", || {
        effect() == groups::MinimizeEffect::MagicLamp
    });
}

#[test]
fn titlebar_buttons_are_drawn_where_asked() {
    let settings = settings();
    settings.choose("Button Placement", &["Home"]);
    wait_until("the buttons on the right", || {
        windows(&settings).button_layout == "appmenu:minimize,maximize,close"
    });
    settings.choose("Titlebar Buttons", &["Home", "Down"]);
    wait_until("two buttons", || {
        windows(&settings).button_layout == "appmenu:minimize,close"
    });
    // Right to left: close, then minimize.
    let compositor = settings.session.compositor();
    let beside = compositor.window(settings.beside);
    let right = beside.x + beside.width - FIRST_SLOT;
    compositor.click(right - SLOT_STEP, beside.y + TITLEBAR / 2);
    wait_until("the window beside to minimize", || {
        compositor.window(settings.beside).minimized
    });
}

fn open_themes(settings: &Settings) {
    settings.open(Page::Themes);
    let icons = settings.view(&[], Role::ComboBox, "Icons");
    let (_, y) = icons.middle();
    wait_until("the themes listed", || {
        let image = settings.session.compositor().screenshot();
        (icons.x..icons.x + 54)
            .flat_map(|x| (y - 8..y + 8).map(move |y| (x, y)))
            .map(|(x, y)| brightness(image.pixel(x, y)))
            .min()
            .is_some_and(|darkest| darkest < 240)
    });
}

fn with_themes() -> Settings {
    let settings = Settings::prepared(builder(), |session| {
        let data = session.directory().join("data");
        let file = |path: &str, content: &str| {
            let path = data.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        file(
            "icons/zz-icons/index.theme",
            "[Icon Theme]\nName=Zz Icons\nDirectories=16x16/apps\n",
        );
        file(
            "icons/zz-cursor/index.theme",
            "[Icon Theme]\nName=Zz Cursor\n",
        );
        file("icons/zz-cursor/cursors/left_ptr", "");
        file("themes/Zz/gtk-3.0/gtk.css", "");
    })
    .tall(TALL_HEIGHT);
    open_themes(&settings);
    settings
}

fn pick_last_cursor(settings: &Settings) {
    settings.click_on(Role::Button, "Adwaita");
    settings.keys(&["End", "Return"]);
}

#[test]
fn themes_installed_are_offered() {
    let settings = with_themes();
    settings.choose("Icons", &["End"]);
    wait_until("the icons picked", || themes(&settings).icons == "zz-icons");
    pick_last_cursor(&settings);
    wait_until("the cursor picked", || {
        themes(&settings).cursor == "zz-cursor"
    });
    settings.choose("GTK 3 Apps", &["End"]);
    wait_until("the GTK 3 theme picked", || themes(&settings).gtk == "Zz");
}

#[test]
fn a_cursor_for_the_light_style_alone_until_the_switch_is_off() {
    let settings = with_themes();
    // The light style is in use, so its cursor is the one shown.
    settings.click_on(Role::ToggleButton, "Different in Dark Style");
    pick_last_cursor(&settings);
    let cursors = || {
        let themes = themes(&settings);
        (themes.cursor, themes.dark_cursor)
    };
    wait_until("a cursor for the light style", || {
        cursors() == ("zz-cursor".to_owned(), "Adwaita".to_owned())
    });
    // Off, the cursor of the style in use is the only one.
    settings.click_on(Role::ToggleButton, "Different in Dark Style");
    wait_until("one cursor", || {
        cursors() == ("zz-cursor".to_owned(), String::new())
    });
}

#[test]
fn a_larger_cursor() {
    let settings = settings();
    open_themes(&settings);
    settings.choose("Cursor Size", &["End"]);
    wait_until("the largest cursor", || themes(&settings).cursor_size == 96);
}

#[test]
fn how_text_is_drawn() {
    let settings = settings();
    settings.click_on(Role::PageTab, "Fonts");
    settings.choose("Hinting", &["End"]);
    wait_until("full hinting", || {
        fonts(&settings).hinting == groups::Hinting::Full
    });
    settings.choose("Antialiasing", &["End"]);
    wait_until("subpixel antialiasing", || {
        fonts(&settings).antialiasing == groups::Antialiasing::Subpixel
    });
    settings.click_on(Role::Button, "Increase");
    wait_until("text a step larger", || {
        (fonts(&settings).text_scaling - 1.05).abs() < 1e-9
    });
}

fn search_fonts(settings: &Settings, search: &str) {
    settings.click_on(Role::PageTab, "Fonts");
    let (x, y) = settings.place(Role::Button, "Interface");
    settings.click_to_open(x, y);
    settings.session.compositor().type_text(search);
    settings.session.compositor().settle();
}

#[test]
fn the_arrows_pick_a_font_and_return_chooses_it() {
    let settings = settings();
    search_fonts(&settings, "liberation");
    // Mono, Sans, Serif; the font in use is none of them.
    settings.keys(&["Down", "Down", "Down", "Up", "Return"]);
    wait_until("the font chosen", || {
        fonts(&settings).interface == "Liberation Sans 11"
    });
}

#[test]
fn return_chooses_the_first_font_found() {
    let settings = settings();
    search_fonts(&settings, "liberation se");
    settings.keys(&["Return"]);
    wait_until("the font chosen", || {
        fonts(&settings).interface == "Liberation Serif 11"
    });
}

use super::*;

const LIGHT_CARD: (i32, i32) = (424, 181);
const DARK_CARD: (i32, i32) = (764, 181);
// Where the dark card's outline is drawn when it is chosen.
const DARK_OUTLINE: (i32, i32) = (603, 181);
const SCHEDULE_SWITCH: (i32, i32) = (884, 355);
const LATER_FROM: (i32, i32) = (770, 410);
const ACCENT_Y: i32 = 438;
const ACCENT_X: i32 = 294;
const ACCENT_STEP: i32 = 30;
// After the nine named accents.
const WALLPAPER_ACCENT: i32 = ACCENT_X + 8 * ACCENT_STEP;
// The first line of tiles, four across, Add Picture first, and in the
// first wallpaper's tile its upper left and lower right, and the button
// of a picture added; the second and third lines, and the button under
// two lines that shows them all.
const TILES_Y: i32 = 578;
const TILE_X: [i32; 4] = [346, 512, 678, 844];
const UPPER_LEFT: (i32, i32) = (450, 545);
const LOWER_RIGHT: (i32, i32) = (575, 615);
const REMOVE_PICTURE: (i32, i32) = (570, 550);
const SECOND_TILES_Y: i32 = 686;
const THIRD_TILES_Y: i32 = 794;
const SHOW_ALL: (i32, i32) = (591, 761);
// On the toast a picture removed tells of.
const UNDO: (i32, i32) = (530, 2093);
// In a window of the usual size, Show All four steps of the wheel
// down, and three more down, the Dark toggle of the header kept at the
// top, and the pair's tile.
const SCROLLED_SHOW_ALL: (i32, i32) = (595, 445);
const PINNED_DARK: (i32, i32) = (890, 65);
const SCROLLED_PAIR: (i32, i32) = (410, 258);
const PICTURE_DIFFERS: (i32, i32) = (882, 665);
// In the Background group's header while the switch is on.
const DARK_PICTURE: (i32, i32) = (891, 507);
const GLASS_SWITCH: (i32, i32) = (882, 886);
const CLARITY_END: (i32, i32) = (891, 941);
const TINT_SWITCH: (i32, i32) = (882, 996);
const TINT_END: (i32, i32) = (891, 1051);
const SHELL_DARK_SWITCH: (i32, i32) = (882, 1106);
const TITLEBAR_BUTTONS: i32 = 1223;
const BUTTON_PLACEMENT: i32 = 1278;
const ANIMATIONS_SWITCH: (i32, i32) = (881, 1452);
const SPEED_END: (i32, i32) = (892, 1506);
const MINIMIZE_EFFECT: i32 = 1561;
// On the Themes and Fonts pages.
const ICONS: i32 = 84;
const GTK_3: i32 = 139;
const FIRST_CURSOR: (i32, i32) = (410, 268);
const CURSOR_DIFFERS: (i32, i32) = (882, 370);
const CURSOR_SIZE: i32 = 425;
const HINTING: i32 = 327;
const ANTIALIASING: i32 = 382;
const MORE_SCALING: (i32, i32) = (888, 437);
const FONTS_IN_SIDEBAR: (i32, i32) = (80, 670);
const INTERFACE_FONT: i32 = 84;
const TALL_HEIGHT: i32 = 2150;

const RED: [u8; 4] = [0xE0, 0x40, 0x40, 0xFF];
const BLUE: [u8; 4] = [0x30, 0x30, 0xA0, 0xFF];
const GREEN: [u8; 4] = [0x40, 0xA0, 0x40, 0xFF];
const YELLOW: [u8; 4] = [0xE0, 0xC0, 0x30, 0xFF];
const GREY: [u8; 4] = [0x80, 0x80, 0x80, 0xFF];
const WHITE: [u8; 4] = [0xF0, 0xF0, 0xF0, 0xFF];
const BLACK: [u8; 4] = [0x10, 0x10, 0x10, 0xFF];
const ACCENT: [u8; 4] = [0x0f, 0x8b, 0x8d, 0xFF];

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
        .join("share/gnome-background-properties/test.xml");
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

fn close_to(pixel: [u8; 3], color: [u8; 4]) -> bool {
    pixel
        .iter()
        .zip(color)
        .all(|(&have, want)| have.abs_diff(want) <= 12)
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
    settings.click(DARK_CARD.0, DARK_CARD.1);
    wait_until("the dark style", || {
        appearance(&settings).style == groups::Style::Dark
    });
    wait_until("the titlebar to darken", || {
        brightness(settings.titlebar()) < brightness(before)
    });
    settings.click(LIGHT_CARD.0, LIGHT_CARD.1);
    wait_until("the light style", || {
        appearance(&settings).style == groups::Style::Light
    });
}

#[test]
fn a_change_made_elsewhere_shows() {
    let settings = settings();
    let before = settings.pixel(DARK_OUTLINE.0, DARK_OUTLINE.1);
    (settings.session.config())
        .update(|appearance: &mut groups::Appearance| appearance.style = groups::Style::Dark)
        .expect("the appearance written");
    wait_until("the dark card to be outlined", || {
        settings.pixel(DARK_OUTLINE.0, DARK_OUTLINE.1) != before
    });
}

#[test]
fn the_dark_style_on_a_schedule() {
    let settings = settings();
    let collapsed = settings.pixel(LATER_FROM.0, LATER_FROM.1);
    settings.click(SCHEDULE_SWITCH.0, SCHEDULE_SWITCH.1);
    wait_until("the schedule on", || {
        appearance(&settings).dark_style_scheduled
    });
    wait_until("the schedule's times", || {
        settings.pixel(LATER_FROM.0, LATER_FROM.1) != collapsed
    });
    settings.click(LATER_FROM.0, LATER_FROM.1);
    wait_until("the schedule from 21:00", || {
        appearance(&settings).dark_style_from == 1260
    });
}

#[test]
fn an_accent_color() {
    let settings = settings();
    settings.click(ACCENT_X + 7 * ACCENT_STEP, ACCENT_Y);
    wait_until("a slate accent", || {
        appearance(&settings).accent == groups::Accent::Slate
    });
}

#[test]
fn the_accent_taken_from_the_wallpaper_and_given_back() {
    let settings = settings();
    settings.click(WALLPAPER_ACCENT, ACCENT_Y);
    wait_until("the wallpaper's accent", || {
        appearance(&settings).accent_from_wallpaper
    });
    settings.click(ACCENT_X + 2 * ACCENT_STEP, ACCENT_Y);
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
    settings.click(ACCENT_X + 7 * ACCENT_STEP, ACCENT_Y);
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
    wait_until("the tile to show the pair", || {
        close_to(settings.pixel(UPPER_LEFT.0, UPPER_LEFT.1), RED)
            && close_to(settings.pixel(LOWER_RIGHT.0, LOWER_RIGHT.1), BLUE)
    });
    settings.click(TILE_X[1], TILES_Y);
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
    wait_until("the tile to show the pair", || {
        close_to(settings.pixel(UPPER_LEFT.0, UPPER_LEFT.1), RED)
    });
    settings.click(TILE_X[1], TILES_Y);
    wait_pictures(&settings, "the pair set", |(light, _)| light == *day);
    settings.click(PICTURE_DIFFERS.0, PICTURE_DIFFERS.1);
    settings.click(DARK_PICTURE.0, DARK_PICTURE.1);
    settings.click(TILE_X[2], TILES_Y);
    wait_pictures(&settings, "a dark picture of its own", |(light, dark)| {
        light == *day && dark == *plain
    });
    // The light style is in use, and its picture is half of the pair.
    settings.click(PICTURE_DIFFERS.0, PICTURE_DIFFERS.1);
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
        close_to(settings.pixel(TILE_X[1], TILES_Y), YELLOW)
    });
    settings.click(TILE_X[3], TILES_Y);
    wait_pictures(&settings, "the plain picture", |(light, _)| light == *plain);
    wait_until("its tile to go", || {
        close_to(settings.pixel(UPPER_LEFT.0, UPPER_LEFT.1), RED)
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
    use glib::prelude::*;

    let mut portal = None;
    let settings = Settings::prepared(builder(), |session| {
        portal = Some(
            Service::builder(PORTAL)
                .object(PORTAL_PATH, CHOOSER_XML, |call| {
                    let (_, _, options) = call
                        .parameters
                        .get::<(String, String, glib::VariantDict)>()
                        .unwrap();
                    let token: String = options.lookup("handle_token").unwrap().unwrap();
                    let sender = call.sender.as_deref().unwrap_or_default();
                    let request = format!(
                        "{PORTAL_PATH}/request/{}/{token}",
                        sender.trim_start_matches(':').replace('.', "_")
                    );
                    Ok(Some(
                        (glib::variant::ObjectPath::try_from(request).unwrap(),).to_variant(),
                    ))
                })
                .start(session.session_bus().address()),
        );
    })
    .tall(TALL_HEIGHT)
    .at(Page::Appearance);
    (settings, portal.unwrap())
}

fn choose(portal: &Service, paths: &[&std::path::Path]) {
    use glib::prelude::*;

    wait_until("the chooser asked", || {
        !portal.calls_to("OpenFile").is_empty()
    });
    let call = portal.calls_to("OpenFile").remove(0);
    let (parent, title, options) = call
        .parameters
        .get::<(String, String, glib::VariantDict)>()
        .unwrap();
    assert!(
        parent
            .strip_prefix("wayland:")
            .is_some_and(|handle| !handle.is_empty()),
        "over no window: {parent:?}"
    );
    assert_eq!(title, "Add Pictures");
    let multiple: bool = options.lookup("multiple").unwrap().unwrap();
    assert!(multiple);
    let token: String = options.lookup("handle_token").unwrap().unwrap();
    let sender = call.sender.unwrap();
    let request = format!(
        "{PORTAL_PATH}/request/{}/{token}",
        sender.trim_start_matches(':').replace('.', "_")
    );
    let uris: Vec<String> = paths
        .iter()
        .map(|path| format!("file://{}", path.display()))
        .collect();
    let results = glib::VariantDict::new(None);
    results.insert("uris", &uris);
    // To the caller alone, as the portal answers.
    portal
        .connection()
        .emit_signal(
            Some(&sender),
            &request,
            "org.freedesktop.portal.Request",
            "Response",
            Some(&glib::Variant::tuple_from_iter([
                0u32.to_variant(),
                results.end(),
            ])),
        )
        .unwrap();
    portal
        .connection()
        .flush_sync(gio::Cancellable::NONE)
        .unwrap();
}

#[test]
fn a_picture_is_added() {
    let (settings, portal) = with_chooser();
    let chosen = settings.session.directory().join("holiday.png");
    picture(&chosen, YELLOW);
    settings.click(TILE_X[0], TILES_Y);
    choose(&portal, &[&chosen]);
    let copy = settings
        .session
        .directory()
        .join("data/backgrounds/holiday.png");
    let copied = format!("file://{}", copy.display());
    wait_pictures(&settings, "the copy set", |(light, _)| light == copied);
    assert!(copy.exists());
    wait_until("its tile", || {
        close_to(settings.pixel(TILE_X[1], TILES_Y), YELLOW)
    });
}

#[test]
fn several_pictures_are_added_at_once() {
    let (settings, portal) = with_chooser();
    let folder = settings.session.directory().join("picks");
    let (first, second) = (folder.join("first.png"), folder.join("second.png"));
    picture(&first, YELLOW);
    picture(&second, GREEN);
    settings.click(TILE_X[0], TILES_Y);
    choose(&portal, &[&first, &second]);
    let added = settings.session.directory().join("data/backgrounds");
    let first = format!("file://{}", added.join("first.png").display());
    wait_pictures(&settings, "the first set", |(light, _)| light == first);
    assert!(added.join("second.png").exists());
    // The latest first.
    wait_until("their tiles", || {
        close_to(settings.pixel(TILE_X[1], TILES_Y), GREEN)
            && close_to(settings.pixel(TILE_X[2], TILES_Y), YELLOW)
    });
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
        close_to(settings.pixel(TILE_X[1], TILES_Y), YELLOW)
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
    assert!(session.compositor().windows().is_empty());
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
    let tile = || close_to(settings.pixel(TILE_X[1], TILES_Y), YELLOW);
    wait_until("its tile", tile);
    settings.click(REMOVE_PICTURE.0, REMOVE_PICTURE.1);
    // The pictures the system sets take its place.
    wait_until("another picture set", || {
        pictures(&settings.session).0 != mine
    });
    wait_until("its tile to go", || !tile());
    assert!(path.exists(), "deleted while it can be brought back");
    settings.click(UNDO.0, UNDO.1);
    wait_pictures(&settings, "it set again", |(light, dark)| {
        light == mine && dark == mine
    });
    wait_until("its tile back", tile);
    settings.click(REMOVE_PICTURE.0, REMOVE_PICTURE.1);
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
    let pair = (TILE_X[3] - 40, SECOND_TILES_Y);
    wait_until("the pair last of the two lines", || {
        close_to(settings.pixel(pair.0, pair.1), RED)
            && close_to(settings.pixel(TILE_X[1], TILES_Y), GREY)
    });
    // Set, the one left out takes the last place shown.
    set_pictures(&settings.session, plain, plain);
    wait_until("the picture set in sight", || {
        close_to(settings.pixel(TILE_X[3], SECOND_TILES_Y), GREEN)
    });
    settings.click(SHOW_ALL.0, SHOW_ALL.1);
    wait_until("every tile in its place", || {
        close_to(settings.pixel(pair.0, pair.1), RED)
            && close_to(settings.pixel(TILE_X[0], THIRD_TILES_Y), GREEN)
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
    scroll(4.0);
    settings.click(SCROLLED_SHOW_ALL.0, SCROLLED_SHOW_ALL.1);
    scroll(3.0);
    settings.click(PINNED_DARK.0, PINNED_DARK.1);
    settings.click(SCROLLED_PAIR.0, SCROLLED_PAIR.1);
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
        close_to(settings.pixel(TILE_X[1], TILES_Y), GREEN)
    });
    // Set elsewhere, the pictures differ, and the switch says so.
    assert!(
        close_to(
            settings.pixel(PICTURE_DIFFERS.0 - 4, PICTURE_DIFFERS.1),
            ACCENT
        ),
        "the switch is off"
    );
    settings.click(REMOVE_PICTURE.0, REMOVE_PICTURE.1);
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
    wait_until("the switch on", || {
        close_to(
            settings.pixel(PICTURE_DIFFERS.0 - 4, PICTURE_DIFFERS.1),
            ACCENT,
        )
    });
}

#[test]
fn glass_clear_and_tinted() {
    let settings = settings();
    settings.click(GLASS_SWITCH.0, GLASS_SWITCH.1);
    wait_until("glass", || glass(&settings).enabled);
    settings.click(CLARITY_END.0, CLARITY_END.1);
    wait_until("clear glass", || glass(&settings).clarity > 0.9);
    settings.click(TINT_SWITCH.0, TINT_SWITCH.1);
    wait_until("tinted glass", || glass(&settings).tint);
    settings.click(TINT_END.0, TINT_END.1);
    wait_until("strongly tinted glass", || {
        glass(&settings).tint_strength > 0.9
    });
}

#[test]
fn a_shell_kept_dark() {
    let settings = settings();
    settings.click(SHELL_DARK_SWITCH.0, SHELL_DARK_SWITCH.1);
    wait_until("the shell kept dark", || appearance(&settings).shell_dark);
}

#[test]
fn a_layout_set_elsewhere_is_kept_until_changed() {
    let settings = settings();
    assert_eq!(windows(&settings).button_layout, "close,minimize,maximize:");
    // Read as buttons on the left, which a new set of buttons keeps.
    settings.pick(TITLEBAR_BUTTONS, &["Home", "Down"]);
    wait_until("the new set", || {
        windows(&settings).button_layout == "close,minimize:appmenu"
    });
}

const BORDERS: i32 = 1333;
const BORDERS_SWITCH: i32 = 882;
const DEFAULT_COLORS: i32 = 1388;
const WIDER: (i32, i32) = (890, 1441);
const FOCUSED_END: (i32, i32) = (766, 1496);
const FOCUSED_TURNED: (i32, i32) = (890, 1496);
const PALETTE_RED: (i32, i32) = (480, 1052);

#[test]
fn no_window_borders() {
    let settings = settings();
    settings.click(BORDERS_SWITCH, BORDERS);
    wait_until("no borders", || !borders(&settings).enabled);
}

#[test]
fn a_border_of_its_own_for_the_focused_window() {
    let settings = settings();
    settings.click(ROW_X, BORDERS);
    settings.click(SWITCH_X, DEFAULT_COLORS);
    wait_until("colours of its own", || !borders(&settings).default_colors);
    settings.click(WIDER.0, WIDER.1);
    wait_until("a wider border", || borders(&settings).width == 2);
    settings.click(FOCUSED_TURNED.0, FOCUSED_TURNED.1);
    wait_until("the gradient turned", || {
        borders(&settings).focused.angle == 60
    });
    settings.click(FOCUSED_END.0, FOCUSED_END.1);
    settings.click(PALETTE_RED.0, PALETTE_RED.1);
    wait_until("the end colour picked", || {
        let focused = borders(&settings).focused;
        focused.start == "#3584e4" && focused.end != "#9141ac"
    });
}

#[test]
fn the_colours_wait_for_default_colours_to_be_off() {
    let settings = settings();
    settings.click(ROW_X, BORDERS);
    settings.session.compositor().settle();
    settings.click(FOCUSED_TURNED.0, FOCUSED_TURNED.1);
    settings.session.compositor().settle();
    assert_eq!(borders(&settings).focused.angle, 45);
}

#[test]
fn animation_speed() {
    let settings = settings();
    settings.click(ANIMATIONS_SWITCH.0, ANIMATIONS_SWITCH.1);
    wait_until("animations", || motion(&settings).animations);
    settings.click(SPEED_END.0, SPEED_END.1);
    wait_until("animations to be faster", || motion(&settings).speed > 1.8);
}

#[test]
fn minimize_effect() {
    let settings = settings();
    settings.click(ANIMATIONS_SWITCH.0, ANIMATIONS_SWITCH.1);
    wait_until("animations", || motion(&settings).animations);
    let effect = || motion(&settings).minimize_effect;
    settings.pick(MINIMIZE_EFFECT, &["End"]);
    wait_until("the magic lamp", || {
        effect() == groups::MinimizeEffect::MagicLamp
    });
    settings.pick(MINIMIZE_EFFECT, &["Home"]);
    wait_until("scaling", || effect() == groups::MinimizeEffect::Scale);
}

#[test]
fn titlebar_buttons_are_drawn_where_asked() {
    let settings = settings();
    settings.pick(BUTTON_PLACEMENT, &["Home"]);
    wait_until("the buttons on the right", || {
        windows(&settings).button_layout == "appmenu:minimize,maximize,close"
    });
    settings.pick(TITLEBAR_BUTTONS, &["Home", "Down"]);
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
    wait_until("the themes listed", || {
        let image = settings.session.compositor().screenshot();
        (269..309)
            .flat_map(|x| (76..92).map(move |y| (x, y)))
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
    settings.click(FIRST_CURSOR.0, FIRST_CURSOR.1);
    settings.keys(&["End", "Return"]);
}

#[test]
fn themes_installed_are_offered() {
    let settings = with_themes();
    settings.pick(ICONS, &["End"]);
    wait_until("the icons picked", || themes(&settings).icons == "zz-icons");
    pick_last_cursor(&settings);
    wait_until("the cursor picked", || {
        themes(&settings).cursor == "zz-cursor"
    });
    settings.pick(GTK_3, &["End"]);
    wait_until("the GTK 3 theme picked", || themes(&settings).gtk == "Zz");
}

#[test]
fn a_cursor_for_the_light_style_alone_until_the_switch_is_off() {
    let settings = with_themes();
    // The light style is in use, so its cursor is the one shown.
    settings.click(CURSOR_DIFFERS.0, CURSOR_DIFFERS.1);
    pick_last_cursor(&settings);
    let cursors = || {
        let themes = themes(&settings);
        (themes.cursor, themes.dark_cursor)
    };
    wait_until("a cursor for the light style", || {
        cursors() == ("zz-cursor".to_owned(), "Adwaita".to_owned())
    });
    // Off, the cursor of the style in use is the only one.
    settings.click(CURSOR_DIFFERS.0, CURSOR_DIFFERS.1);
    wait_until("one cursor", || {
        cursors() == ("zz-cursor".to_owned(), String::new())
    });
}

#[test]
fn a_larger_cursor() {
    let settings = settings();
    open_themes(&settings);
    settings.pick(CURSOR_SIZE, &["End"]);
    wait_until("the largest cursor", || themes(&settings).cursor_size == 96);
}

#[test]
fn how_text_is_drawn() {
    let settings = settings();
    settings.click(FONTS_IN_SIDEBAR.0, FONTS_IN_SIDEBAR.1);
    settings.pick(HINTING, &["End"]);
    wait_until("full hinting", || {
        fonts(&settings).hinting == groups::Hinting::Full
    });
    settings.pick(ANTIALIASING, &["End"]);
    wait_until("subpixel antialiasing", || {
        fonts(&settings).antialiasing == groups::Antialiasing::Subpixel
    });
    settings.click(MORE_SCALING.0, MORE_SCALING.1);
    wait_until("text a step larger", || {
        (fonts(&settings).text_scaling - 1.05).abs() < 1e-9
    });
}

fn search_fonts(settings: &Settings, search: &str) {
    settings.click(FONTS_IN_SIDEBAR.0, FONTS_IN_SIDEBAR.1);
    settings.click_to_open(ROW_X, INTERFACE_FONT);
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

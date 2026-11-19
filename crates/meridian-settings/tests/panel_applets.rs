use super::*;

const REMOVE: (Role, &str) = (Role::Button, "Remove");
const ADD_APPLET: (Role, &str) = (Role::Button, "Add Applet");
const APPLET_MENU: (Role, &str) = (Role::Button, "Menu");
const CENTER: (Role, &str) = (Role::Panel, "Center");
const ADDING: (Role, &str) = (Role::Dialog, "Add Applet");

fn open_menu(settings: &Settings, name: &str) {
    let (x, y) = settings.place_within(&[(Role::Panel, name)], APPLET_MENU.0, APPLET_MENU.1);
    settings.click_to_open(x, y);
}

fn open_settings(settings: &Settings, name: &str) {
    let (x, y) = settings.place_within(&[(Role::Panel, name)], APPLET_MENU.0, APPLET_MENU.1);
    settings.open_applet_settings(x, y);
}

fn remove(settings: &Settings, name: &str) {
    settings.click_within(&[(Role::Panel, name)], REMOVE.0, REMOVE.1);
}

fn add_to_center(settings: &Settings) {
    let (x, y) = settings.place_within(&[CENTER], ADD_APPLET.0, ADD_APPLET.1);
    settings.click_to_open(x, y);
}

fn pick_weather(settings: &Settings) {
    let (x, y) = settings.place_within(&[ADDING], Role::Button, "Weather");
    settings.click_to_open(x, y);
}

fn add_repository(settings: &Settings) {
    let (x, y) = settings.place(Role::Button, "Add Source");
    settings.click_to_open(x, y);
    let (x, y) = settings.place(Role::MenuItem, "Add Git Repository…");
    settings.click_to_open(x, y);
}

fn settings() -> Settings {
    Settings::start(Session::builder().size(1600, 1500))
        .tall(1500)
        .at(Page::Panel)
}

fn layout(settings: &Settings) -> Vec<(String, String)> {
    let mut layouts = panel(settings).layouts;
    layouts.remove("").unwrap_or_default()
}

fn placed(lane: &str, instance: &str) -> (String, String) {
    (lane.to_owned(), instance.to_owned())
}

fn holds(layout: &[(String, String)], instance: &str) -> bool {
    layout.iter().any(|(_, placed)| placed == instance)
}

fn in_a_row(layout: &[(String, String)], run: &[(&str, &str)]) -> bool {
    let run: Vec<(String, String)> = (run.iter())
        .map(|&(lane, instance)| placed(lane, instance))
        .collect();
    layout.windows(run.len()).any(|window| window == run)
}

fn alone(instance: &'static str) -> impl FnOnce(&mut groups::Panel) {
    move |panel| {
        panel.layouts = groups::Panel::laid_out(&[("start", instance)]);
        panel.enabled_applets = enabled_from(instance, "local", "");
    }
}

fn settings_of(
    instance: &str,
    values: &[(&str, AppletValue)],
) -> BTreeMap<String, BTreeMap<String, AppletValue>> {
    let values = (values.iter())
        .map(|(key, value)| ((*key).to_owned(), value.clone()))
        .collect();
    BTreeMap::from([(instance.to_owned(), values)])
}

fn lviv() -> AppletValue {
    AppletValue::Text("Lviv".to_owned())
}

fn enabled(settings: &Settings) -> BTreeMap<String, groups::EnabledApplet> {
    panel(settings).enabled_applets
}

fn enabled_from(id: &str, source: &str, commit: &str) -> BTreeMap<String, groups::EnabledApplet> {
    let from = groups::EnabledApplet {
        source: source.to_owned(),
        commit: commit.to_owned(),
    };
    BTreeMap::from([(id.to_owned(), from)])
}

#[test]
fn removing_one() {
    let settings = settings();
    assert!(layout(&settings).contains(&placed("start", "search")));
    remove(&settings, "Search");
    wait_until("Search to go", || !holds(&layout(&settings), "search"));
}

#[test]
fn moving_one_to_a_lane_from_its_menu() {
    let settings = settings();
    open_menu(&settings, "Search");
    settings.click_on(Role::MenuItem, "Move to End");
    wait_until("Search at the end", || {
        let layout = layout(&settings);
        layout.contains(&placed("end", "search")) && !layout.contains(&placed("start", "search"))
    });
}

#[test]
fn resetting_them() {
    let settings = settings();
    remove(&settings, "Search");
    wait_until("Search to go", || !holds(&layout(&settings), "search"));
    let (x, y) = settings.place(Role::Button, "Reset to Defaults");
    settings.click_to_open(x, y);
    settings.click_on(Role::Button, "Reset");
    wait_until("Search back first", || {
        layout(&settings).first() == Some(&placed("start", "search"))
    });
}

#[test]
fn adding_a_second_clock() {
    let settings = settings();
    add_to_center(&settings);
    settings.click_within(&[ADDING], Role::Button, "Clock");
    wait_until("a second clock", || {
        in_a_row(
            &layout(&settings),
            &[("center", "privacy"), ("center", "clock#2")],
        )
    });
}

#[test]
fn the_tray_is_not_added_twice() {
    let settings = settings();
    let before = layout(&settings);
    add_to_center(&settings);
    settings.click_within(&[ADDING], Role::Panel, "Tray");
    settings.keys(&["Escape"]);
    assert_eq!(layout(&settings), before);
}

#[test]
fn an_applet_that_cannot_be_read_is_listed_and_not_picked() {
    let settings = Settings::prepared(Session::builder().size(1600, 1500), |session| {
        let folder = session.directory().join("data/meridian/applets/broken");
        std::fs::create_dir_all(&folder).expect("the applet's folder");
        std::fs::write(
            folder.join("applet.ini"),
            "[Applet]\nId=someone/broken\nName=Broken\n",
        )
        .expect("a manifest with no program");
    })
    .tall(1500)
    .at(Page::Panel);
    let before = layout(&settings);
    add_to_center(&settings);
    let warning = || {
        let image = settings.session.compositor().screenshot();
        (100..1400).find_map(|y| {
            (300..700)
                .find(|&x| {
                    // Amber, in either style.
                    let [r, g, b] = image.pixel(x, y).map(i32::from);
                    r > b + 80 && r >= g && g > b + 30
                })
                .map(|x| (x, y))
        })
    };
    wait_until("a warning in the list", || warning().is_some());
    let (_, y) = warning().expect("a warning");
    settings.click(800, y);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(layout(&settings), before);
    assert!(warning().is_some(), "the list closed");
}

#[test]
fn a_display_with_applets_of_its_own() {
    let settings = Settings::start(Session::builder().size(1600, 1500).outputs(2))
        .tall(1500)
        .at(Page::Panel);
    let (x, y) = settings.place(Role::ComboBox, "Display");
    settings.click_to_open(x, y);
    settings.keys(&["End", "Return"]);
    settings.click_on(Role::ToggleButton, "Applets of Its Own");
    let first_on = |connector: &str| {
        let layouts = panel(&settings).layouts;
        layouts
            .get(connector)
            .and_then(|layout| layout.first().cloned())
    };
    wait_until("the second display's own layout", || {
        first_on("HEADLESS-2") == Some(placed("start", "search"))
    });
    remove(&settings, "Search");
    wait_until("Search to go from the second display only", || {
        first_on("HEADLESS-2") == Some(placed("start", "workspaces"))
            && first_on("") == Some(placed("start", "search"))
    });
}

#[test]
fn a_program_offered_twice_is_enabled_from_the_source_picked() {
    let settings = Settings::prepared(Session::builder().size(1600, 1500), |session| {
        let directory = session.directory();
        for (folder, name) in [
            (directory.join("data/meridian/applets/weather"), "Weather"),
            (directory.join("fork"), "Weather Fork"),
        ] {
            std::fs::create_dir_all(&folder).expect("the applet's folder");
            std::fs::write(
                folder.join("applet.ini"),
                format!("[Applet]\nId=someone/weather\nName={name}\nExec=run\n"),
            )
            .expect("the manifest");
        }
        let fork = groups::AppletSource {
            kind: groups::AppletSourceKind::Folder,
            location: directory.join("fork").display().to_string(),
        };
        (session.config())
            .update(|panel: &mut groups::Panel| {
                panel.applet_sources = BTreeMap::from([("fork".to_owned(), fork)]);
            })
            .expect("the panel's settings written");
    })
    .tall(1500)
    .at(Page::Panel);
    add_to_center(&settings);
    let (x, y) = settings.place_within(&[ADDING], Role::Button, "Weather Fork");
    settings.click_to_open(x, y);
    settings.click_on(Role::Button, "Enable");
    wait_until("the weather enabled from the fork", || {
        enabled(&settings) == enabled_from("someone/weather", "fork", "")
    });
}

fn weather_placed(instances: &[&str]) -> Settings {
    let placed: Vec<(String, String)> = (instances.iter())
        .map(|instance| placed("center", instance))
        .collect();
    Settings::prepared(
        Session::builder()
            .size(1600, 1500)
            .config::<groups::Panel>(move |panel| {
                panel.layouts = BTreeMap::from([(String::new(), placed)]);
                panel.enabled_applets = enabled_from("someone/weather", "local", "");
            }),
        |session| {
            let folder = session.directory().join("data/meridian/applets/weather");
            std::fs::create_dir_all(&folder).expect("the applet's folder");
            std::fs::write(
                folder.join("applet.ini"),
                "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n",
            )
            .expect("the manifest");
        },
    )
    .tall(1500)
    .at(Page::Panel)
}

#[test]
fn a_program_placed_nowhere_is_no_longer_approved() {
    let settings = weather_placed(&["someone/weather"]);
    remove(&settings, "Weather");
    wait_until("the weather no longer approved", || {
        enabled(&settings).is_empty()
    });
}

#[test]
fn a_program_still_placed_stays_approved() {
    let settings = weather_placed(&["someone/weather", "someone/weather#2"]);
    let (x, y) = settings.views(&[(Role::Panel, "Weather")], REMOVE.0, REMOVE.1)[0].middle();
    settings.click(x, y);
    wait_until("the second weather alone", || {
        layout(&settings) == [placed("center", "someone/weather#2")]
    });
    assert_eq!(
        enabled(&settings),
        enabled_from("someone/weather", "local", "")
    );
}

#[test]
fn a_program_revoked_is_taken_off() {
    let settings = weather_placed(&["someone/weather"]);
    let (x, y) =
        settings.place_within(&[(Role::Panel, "Approved Applets")], Role::Button, "Revoke");
    settings.click_to_open(x, y);
    settings.click_within(
        &[(Role::Alert, "Revoke “Weather”?")],
        Role::Button,
        "Revoke",
    );
    wait_until("the weather revoked", || enabled(&settings).is_empty());
    assert!(layout(&settings).is_empty());
}

#[test]
fn adding_a_program_once_it_may_run() {
    let settings = Settings::prepared(Session::builder().size(1600, 1500), |session| {
        let folder = session.directory().join("data/meridian/applets/weather");
        std::fs::create_dir_all(&folder).expect("the applet's folder");
        std::fs::write(
            folder.join("applet.ini"),
            "[Applet]\nId=someone/weather\nName=Weather\n\
             Description=The weather where you are\nExec=run\n",
        )
        .expect("the manifest");
    })
    .tall(1500)
    .at(Page::Panel);
    add_to_center(&settings);
    pick_weather(&settings);
    settings.click_on(Role::Button, "Cancel");
    settings.session.compositor().settle();
    assert!(!holds(&layout(&settings), "someone/weather"));
    add_to_center(&settings);
    pick_weather(&settings);
    settings.click_on(Role::Button, "Enable");
    wait_until("the weather placed", || {
        layout(&settings).contains(&placed("center", "someone/weather"))
    });
    assert_eq!(
        enabled(&settings),
        enabled_from("someone/weather", "local", "")
    );
}

fn git(folder: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(["-c", "user.name=A", "-c", "user.email=a@example.org"])
        .args(args)
        .current_dir(folder)
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).expect("git writes text")
}

fn commit_weather(repository: &std::path::Path, name: &str) -> String {
    std::fs::write(
        repository.join("applet.ini"),
        format!("[Applet]\nId=someone/weather\nName={name}\nExec=run\n"),
    )
    .expect("the manifest");
    git(repository, &["add", "."]);
    git(repository, &["commit", "--quiet", "-m", name]);
    git(repository, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn with_repository(session: &Session) -> String {
    let origin = session.directory().join("origin");
    std::fs::create_dir_all(&origin).expect("the repository");
    git(&origin, &["init", "--quiet"]);
    let commit = commit_weather(&origin, "Weather");
    let clone = session.directory().join("cache/meridian/applets/weather");
    std::fs::create_dir_all(clone.parent().expect("a parent")).expect("the cache");
    git(
        session.directory(),
        &[
            "clone",
            "--quiet",
            origin.to_str().expect("a path"),
            clone.to_str().expect("a path"),
        ],
    );
    git(&clone, &["checkout", "--quiet", "--detach"]);
    commit
}

fn add_source(session: &Session) {
    let weather = groups::AppletSource {
        kind: groups::AppletSourceKind::Git,
        location: session.directory().join("origin").display().to_string(),
    };
    (session.config())
        .update(|panel: &mut groups::Panel| {
            panel.applet_sources = BTreeMap::from([("weather".to_owned(), weather)]);
        })
        .expect("the panel's settings written");
}

#[test]
fn a_program_from_a_repository_at_the_commit_approved() {
    let mut commit = String::new();
    let settings = Settings::prepared(Session::builder().size(1600, 1500), |session| {
        commit = with_repository(session);
        add_source(session);
    })
    .tall(1500)
    .at(Page::Panel);
    add_to_center(&settings);
    pick_weather(&settings);
    settings.click_on(Role::Button, "Enable");
    wait_until("the weather enabled at commit", || {
        enabled(&settings) == enabled_from("someone/weather", "weather", &commit)
    });
    assert!(
        settings
            .session
            .directory()
            .join("state/meridian/applets/weather")
            .join(&commit)
            .join("applet.ini")
            .is_file()
    );
}

fn enabled_from_repository(session: &Session) {
    let commit = with_repository(session);
    add_source(session);
    (session.config())
        .update(|panel: &mut groups::Panel| {
            panel.enabled_applets = enabled_from("someone/weather", "weather", &commit);
        })
        .expect("the panel's settings written");
}

const UPDATING: (Role, &str) = (Role::Alert, "Update “weather”?");

fn update_source(settings: &Settings) {
    let (x, y) = settings.place_within(&[(Role::Panel, "weather")], Role::Button, "Update");
    settings.click_to_open(x, y);
}

#[test]
fn a_repository_updated_once_its_commits_are_approved() {
    let settings = Settings::prepared(Session::builder().size(1600, 1500), enabled_from_repository)
        .tall(1500)
        .at(Page::Panel);
    let newer = commit_weather(&settings.session.directory().join("origin"), "Weather 2");
    update_source(&settings);
    settings.click_within(&[UPDATING], Role::Button, "Update");
    wait_until("the weather enabled at newer", || {
        enabled(&settings) == enabled_from("someone/weather", "weather", &newer)
    });
    let checkouts = settings
        .session
        .directory()
        .join("state/meridian/applets/weather");
    assert!(checkouts.join(&newer).join("applet.ini").is_file());
}

#[test]
fn an_update_leaving_an_applet_out_says_so() {
    let settings = Settings::prepared(Session::builder().size(1600, 1500), enabled_from_repository)
        .tall(1500)
        .at(Page::Panel);
    let origin = settings.session.directory().join("origin");
    std::fs::write(
        origin.join("applet.ini"),
        "[Applet]\nId=someone/clouds\nName=Clouds\nExec=run\n",
    )
    .expect("the manifest");
    git(&origin, &["commit", "--quiet", "-am", "Clouds"]);
    let newer = git(&origin, &["rev-parse", "HEAD"]).trim().to_owned();
    update_source(&settings);
    settings.click_within(&[UPDATING], Role::Button, "Update");
    wait_until("the weather enabled at newer", || {
        enabled(&settings) == enabled_from("someone/weather", "weather", &newer)
    });
}

#[test]
fn an_update_s_changes_are_shown_before_it_is_taken() {
    let settings = Settings::prepared(Session::builder().size(1600, 1500), |session| {
        enabled_from_repository(session);
        let directory = session.directory();
        let viewer = directory.join("viewer");
        std::fs::write(
            &viewer,
            format!(
                "#!/bin/sh\ncp \"$1\" '{}'\n",
                directory.join("shown").display()
            ),
        )
        .expect("the viewer");
        std::fs::set_permissions(&viewer, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("its mode");
        let applications = directory.join("data/applications");
        std::fs::create_dir_all(&applications).expect("the applications");
        std::fs::write(
            applications.join("viewer.desktop"),
            format!(
                "[Desktop Entry]\nType=Application\nName=Viewer\nExec={} %f\n\
                 MimeType=text/x-patch;\n",
                viewer.display()
            ),
        )
        .expect("its entry");
        std::fs::create_dir_all(directory.join("config")).expect("the configuration");
        std::fs::write(
            directory.join("config/mimeapps.list"),
            "[Default Applications]\ntext/x-patch=viewer.desktop\n",
        )
        .expect("the default");
    })
    .tall(1500)
    .at(Page::Panel);
    let newer = commit_weather(&settings.session.directory().join("origin"), "Weather 2");
    update_source(&settings);
    settings.click_on(Role::Button, "Show Changes");
    let shown = settings.session.directory().join("shown");
    wait_until("the changes shown", || {
        std::fs::read_to_string(&shown).is_ok_and(|shown| shown.contains("+Name=Weather 2"))
    });
    settings.click_within(&[UPDATING], Role::Button, "Update");
    wait_until("the weather enabled at newer", || {
        enabled(&settings) == enabled_from("someone/weather", "weather", &newer)
    });
}

#[test]
fn adding_a_repository() {
    let settings = Settings::prepared(Session::builder().size(1600, 1500), |session| {
        let origin = session.directory().join("origin");
        std::fs::create_dir_all(&origin).expect("the repository");
        git(&origin, &["init", "--quiet"]);
        commit_weather(&origin, "Weather");
    })
    .tall(1500)
    .at(Page::Panel);
    let origin = settings.session.directory().join("origin");
    add_repository(&settings);
    settings
        .session
        .compositor()
        .type_text(origin.to_str().expect("a path"));
    settings.keys(&["Return"]);
    wait_until("the repository added", || {
        let sources = panel(&settings).applet_sources;
        sources.len() == 1
            && sources.get("origin").is_some_and(|source| {
                source.kind == groups::AppletSourceKind::Git
                    && source.location == origin.display().to_string()
            })
    });
    let clone = settings
        .session
        .directory()
        .join("cache/meridian/applets/origin");
    wait_until("the repository cloned", || {
        clone.join("applet.ini").is_file()
    });
}

#[test]
fn an_unencrypted_repository_is_added_after_a_warning() {
    const ADDRESS: &str = "http://example.org/weather";
    let session = Session::builder().size(1600, 1500).accessible().start();
    let origin = session.directory().join("origin");
    std::fs::create_dir_all(&origin).expect("the repository");
    git(&origin, &["init", "--quiet"]);
    commit_weather(&origin, "Weather");
    // The address is fetched from the repository here.
    let settings = Settings::launched(
        session,
        &[
            ("GIT_CONFIG_COUNT", "1".to_owned()),
            (
                "GIT_CONFIG_KEY_0",
                format!("url.{}.insteadOf", origin.display()),
            ),
            ("GIT_CONFIG_VALUE_0", ADDRESS.to_owned()),
        ],
    )
    .tall(1500)
    .at(Page::Panel);
    add_repository(&settings);
    settings.session.compositor().type_text(ADDRESS);
    settings.keys(&["Return"]);
    settings.wait_still();
    assert!(panel(&settings).applet_sources.is_empty());
    settings.click_on(Role::Button, "Add Anyway");
    wait_until("the repository added", || {
        let sources = panel(&settings).applet_sources;
        sources.len() == 1
            && sources
                .get("weather")
                .is_some_and(|source| source.location == ADDRESS)
    });
    let clone = settings
        .session
        .directory()
        .join("cache/meridian/applets/weather");
    wait_until("the repository cloned", || {
        clone.join("applet.ini").is_file()
    });
}

#[test]
fn the_focused_window_shown_without_its_icon() {
    let settings = settings();
    open_settings(&settings, "Focused Window");
    settings.click_on(Role::ToggleButton, "Show the Icon");
    wait_until("the icon hidden", || !panel(&settings).window_icon);
}

#[test]
fn a_program_set_as_its_manifest_says() {
    let settings = Settings::prepared(
        Session::builder()
            .size(1600, 1500)
            .config::<groups::Panel>(alone("someone/weather")),
        |session| {
            let folder = session.directory().join("data/meridian/applets/weather");
            std::fs::create_dir_all(&folder).expect("the applet's folder");
            std::fs::write(
                folder.join("applet.ini"),
                "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n\n\
                 [Setting city]\nType=text\nName=City\nDefault=Kyiv\n\n\
                 [Setting units]\nType=choice\nName=Units\nChoices=metric;imperial;\n\n\
                 [Setting alerts]\nType=switch\nName=Alerts\nDefault=true\n",
            )
            .expect("the manifest");
        },
    )
    .tall(1500)
    .at(Page::Panel);
    open_settings(&settings, "Weather");
    settings.click_on(Role::ToggleButton, "Alerts");
    wait_until("alerts kept", || {
        panel(&settings).applet_settings
            == settings_of("someone/weather", &[("alerts", AppletValue::Switch(false))])
    });
}

#[test]
fn a_program_removed_has_its_folders_deleted() {
    let settings = Settings::prepared(
        Session::builder()
            .size(1600, 1500)
            .config::<groups::Panel>(|panel| {
                panel.layouts = groups::Panel::laid_out(&[
                    ("start", "someone/weather"),
                    ("start", "someone/weather#2"),
                ]);
            })
            .config::<groups::Panel>(|panel| {
                panel.enabled_applets = BTreeMap::from([(
                    "someone/weather".to_owned(),
                    groups::EnabledApplet {
                        source: "local".to_owned(),
                        commit: String::new(),
                    },
                )]);
            }),
        |session| {
            let folder = session.directory().join("data/meridian/applets/weather");
            std::fs::create_dir_all(&folder).expect("the applet's folder");
            std::fs::write(
                folder.join("applet.ini"),
                "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n",
            )
            .expect("the manifest");
        },
    )
    .tall(1500)
    .at(Page::Panel);
    let states = settings
        .session
        .directory()
        .join("state/meridian/applet-state");
    let (state, other) = (
        states.join("someone%2Fweather"),
        states.join("someone%2Fweather%232"),
    );
    for folder in [&state, &other] {
        std::fs::create_dir_all(folder).expect("a state folder");
        std::fs::write(folder.join("kept"), "x").expect("what it kept");
    }
    let (x, y) = settings.views(&[(Role::Panel, "Weather")], REMOVE.0, REMOVE.1)[0].middle();
    settings.click(x, y);
    wait_until("its folder deleted", || !state.exists());
    assert!(other.join("kept").exists());
}

#[test]
fn a_secret_setting_is_kept_in_the_keyring() {
    use std::collections::HashMap;

    use glib::{prelude::*, variant::ObjectPath};

    const SERVICE_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Service">
  <method name="OpenSession">
    <arg type="s" direction="in"/><arg type="v" direction="in"/>
    <arg type="v" direction="out"/><arg type="o" direction="out"/>
  </method>
  <method name="ReadAlias">
    <arg type="s" direction="in"/><arg type="o" direction="out"/>
  </method>
  <method name="Unlock">
    <arg type="ao" direction="in"/>
    <arg type="ao" direction="out"/><arg type="o" direction="out"/>
  </method>
</interface></node>"#;
    const COLLECTION_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Collection">
  <method name="CreateItem">
    <arg type="a{sv}" direction="in"/><arg type="(oayays)" direction="in"/>
    <arg type="b" direction="in"/>
    <arg type="o" direction="out"/><arg type="o" direction="out"/>
  </method>
</interface></node>"#;
    const SESSION_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Session">
  <method name="Close"/>
</interface></node>"#;
    const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
    const OPENED: &str = "/org/freedesktop/secrets/session/s1";
    let path = |path: &str| ObjectPath::try_from(path).expect("a path");
    let mut keyring = None;
    let settings = Settings::prepared(
        Session::builder()
            .size(1600, 1500)
            .config::<groups::Panel>(alone("someone/weather")),
        |session| {
            let folder = session.directory().join("data/meridian/applets/weather");
            std::fs::create_dir_all(&folder).expect("the applet's folder");
            std::fs::write(
                folder.join("applet.ini"),
                "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n\n\
                 [Setting token]\nType=secret\nName=Token\n",
            )
            .expect("the manifest");
            keyring = Some(
                Service::builder("org.freedesktop.secrets")
                    .object("/org/freedesktop/secrets", SERVICE_XML, move |call| {
                        Ok(Some(match call.method.as_str() {
                            "OpenSession" => ("".to_variant(), path(OPENED)).to_variant(),
                            "ReadAlias" => (path(LOGIN),).to_variant(),
                            "Unlock" => (vec![path(LOGIN)], path("/")).to_variant(),
                            _ => return Ok(None),
                        }))
                    })
                    .object(LOGIN, COLLECTION_XML, move |_| {
                        Ok(Some((path(&format!("{LOGIN}/1")), path("/")).to_variant()))
                    })
                    .object(OPENED, SESSION_XML, |_| Ok(None))
                    .start(session.session_bus().address()),
            );
        },
    )
    .tall(1500);
    let keyring = keyring.expect("the keyring");
    let mut again = settings.session.command(SETTINGS);
    again.args(["panel", "someone/weather"]);
    assert!(again.status().expect("meridian-settings runs").success());
    settings.session.compositor().settle();
    let (x, y) = settings.place(Role::Button, "Token");
    settings.click_to_open(x, y);
    settings.session.compositor().type_text("s3cret");
    settings.keys(&["Return"]);
    wait_until("the secret kept", || {
        !keyring.calls_to("CreateItem").is_empty()
    });
    let created = keyring.calls_to("CreateItem").remove(0).parameters;
    let properties: HashMap<String, glib::Variant> =
        created.child_value(0).get().expect("its properties");
    let attributes: HashMap<String, String> = properties["org.freedesktop.Secret.Item.Attributes"]
        .get()
        .expect("its attributes");
    assert_eq!(attributes["instance"], "someone/weather");
    assert_eq!(attributes["key"], "token");
    assert_eq!(attributes["xdg:schema"], "org.meridian.Applet");
    let secret = created.child_value(1).child_value(2);
    assert_eq!(secret.fixed_array::<u8>().expect("bytes"), b"s3cret");
    let token = || {
        let mut kept = panel(&settings).applet_settings;
        kept.remove("someone/weather")
            .and_then(|mut kept| kept.remove("token"))
    };
    wait_until(
        "a mark of it kept",
        || matches!(token(), Some(AppletValue::Text(mark)) if mark.starts_with("kept ")),
    );
    assert!(!format!("{:?}", panel(&settings).applet_settings).contains("s3cret"));
}

#[test]
fn a_program_removed_has_its_secrets_deleted() {
    use std::collections::HashMap;

    use glib::{prelude::*, variant::ObjectPath};

    const SERVICE_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Service">
  <method name="ReadAlias">
    <arg type="s" direction="in"/><arg type="o" direction="out"/>
  </method>
  <method name="Unlock">
    <arg type="ao" direction="in"/>
    <arg type="ao" direction="out"/><arg type="o" direction="out"/>
  </method>
</interface></node>"#;
    const COLLECTION_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Collection">
  <method name="SearchItems">
    <arg type="a{ss}" direction="in"/><arg type="ao" direction="out"/>
  </method>
</interface></node>"#;
    const ITEM_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Item">
  <method name="Delete"><arg type="o" direction="out"/></method>
</interface></node>"#;
    const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
    const ITEM: &str = "/org/freedesktop/secrets/collection/login/1";
    let path = |path: &str| ObjectPath::try_from(path).expect("a path");
    let mut keyring = None;
    let settings = Settings::prepared(
        Session::builder()
            .size(1600, 1500)
            .config::<groups::Panel>(alone("someone/weather"))
            .config::<groups::Panel>(|panel| {
                panel.applet_settings = BTreeMap::from([(
                    "someone/weather".to_owned(),
                    BTreeMap::from([("token".to_owned(), AppletValue::Text("kept 1".to_owned()))]),
                )]);
            }),
        |session| {
            let folder = session.directory().join("data/meridian/applets/weather");
            std::fs::create_dir_all(&folder).expect("the applet's folder");
            std::fs::write(
                folder.join("applet.ini"),
                "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n\n\
                 [Setting token]\nType=secret\nName=Token\n",
            )
            .expect("the manifest");
            keyring = Some(
                Service::builder("org.freedesktop.secrets")
                    .object("/org/freedesktop/secrets", SERVICE_XML, move |call| {
                        Ok(Some(match call.method.as_str() {
                            "ReadAlias" => (path(LOGIN),).to_variant(),
                            "Unlock" => (vec![path(LOGIN)], path("/")).to_variant(),
                            _ => return Ok(None),
                        }))
                    })
                    .object(LOGIN, COLLECTION_XML, move |call| {
                        let (wanted,): (HashMap<String, String>,) =
                            call.parameters.get().expect("attributes");
                        let found =
                            wanted.get("instance").map(String::as_str) == Some("someone/weather");
                        let items = if found { vec![path(ITEM)] } else { Vec::new() };
                        Ok(Some((items,).to_variant()))
                    })
                    .object(ITEM, ITEM_XML, move |_| Ok(Some((path("/"),).to_variant())))
                    .start(session.session_bus().address()),
            );
        },
    )
    .tall(1500)
    .at(Page::Panel);
    let keyring = keyring.expect("the keyring");
    remove(&settings, "Weather");
    wait_until("its secret deleted", || {
        keyring
            .calls_to("Delete")
            .iter()
            .any(|call| call.path == ITEM)
    });
}

#[test]
fn a_program_moved_to_the_dock_keeps_its_settings() {
    let settings = Settings::prepared(
        Session::builder()
            .size(1600, 1500)
            .config::<groups::Panel>(alone("someone/weather"))
            .config::<groups::Panel>(|panel| {
                panel.applet_settings = BTreeMap::from([(
                    "someone/weather".to_owned(),
                    BTreeMap::from([("city".to_owned(), AppletValue::Text("Lviv".to_owned()))]),
                )]);
            }),
        |session| {
            let folder = session.directory().join("data/meridian/applets/weather");
            std::fs::create_dir_all(&folder).expect("the applet's folder");
            std::fs::write(
                folder.join("applet.ini"),
                "[Applet]\nId=someone/weather\nName=Weather\nExec=run\nPlaces=panel;dock;\n\n\
                 [Setting city]\nType=text\nName=City\nDefault=Kyiv\n",
            )
            .expect("the manifest");
        },
    )
    .tall(1500)
    .at(Page::Panel);
    open_menu(&settings, "Weather");
    settings.click_on(Role::MenuItem, "Move to Dock");
    wait_until("the weather in the dock", || {
        dock_applets(&settings)
            .iter()
            .any(|(_, applet)| applet == "someone/weather")
    });
    assert!(!holds(&layout(&settings), "someone/weather"));
    assert_eq!(
        panel(&settings).applet_settings,
        settings_of("someone/weather", &[("city", lviv())])
    );
}

#[test]
fn a_program_placed_elsewhere_moved_to_the_dock_is_copied() {
    let settings = Settings::prepared(
        Session::builder()
            .size(1600, 1500)
            .config::<groups::Panel>(|panel| {
                panel.layouts = BTreeMap::from([
                    (
                        String::new(),
                        groups::Panel::laid_out(&[("start", "someone/weather")])
                            .remove("")
                            .unwrap_or_default(),
                    ),
                    (
                        "OTHER-1".to_owned(),
                        groups::Panel::laid_out(&[("end", "someone/weather")])
                            .remove("")
                            .unwrap_or_default(),
                    ),
                ]);
            })
            .config::<groups::Panel>(|panel| {
                panel.enabled_applets = BTreeMap::from([(
                    "someone/weather".to_owned(),
                    groups::EnabledApplet {
                        source: "local".to_owned(),
                        commit: String::new(),
                    },
                )]);
            })
            .config::<groups::Panel>(|panel| {
                panel.applet_settings = BTreeMap::from([(
                    "someone/weather".to_owned(),
                    BTreeMap::from([("city".to_owned(), AppletValue::Text("Lviv".to_owned()))]),
                )]);
            }),
        |session| {
            let folder = session.directory().join("data/meridian/applets/weather");
            std::fs::create_dir_all(&folder).expect("the applet's folder");
            std::fs::write(
                folder.join("applet.ini"),
                "[Applet]\nId=someone/weather\nName=Weather\nExec=run\nPlaces=panel;dock;\n\n\
                 [Setting city]\nType=text\nName=City\nDefault=Kyiv\n",
            )
            .expect("the manifest");
        },
    )
    .tall(1500)
    .at(Page::Panel);
    open_menu(&settings, "Weather");
    settings.click_on(Role::MenuItem, "Move to Dock");
    wait_until("another weather in the dock", || {
        dock_applets(&settings)
            .iter()
            .any(|(_, applet)| applet == "someone/weather#2")
    });
    let mut kept = settings_of("someone/weather", &[("city", lviv())]);
    kept.extend(settings_of("someone/weather#2", &[("city", lviv())]));
    assert_eq!(panel(&settings).applet_settings, kept);
}

#[test]
fn an_instance_removed_but_placed_elsewhere_keeps_its_settings() {
    let settings = Settings::prepared(
        Session::builder()
            .size(1600, 1500)
            .config::<groups::Panel>(|panel| {
                panel.layouts = BTreeMap::from([
                    (
                        String::new(),
                        groups::Panel::laid_out(&[("start", "someone/weather")])
                            .remove("")
                            .unwrap_or_default(),
                    ),
                    (
                        "OTHER-1".to_owned(),
                        groups::Panel::laid_out(&[("end", "someone/weather")])
                            .remove("")
                            .unwrap_or_default(),
                    ),
                ]);
            })
            .config::<groups::Panel>(|panel| {
                panel.enabled_applets = BTreeMap::from([(
                    "someone/weather".to_owned(),
                    groups::EnabledApplet {
                        source: "local".to_owned(),
                        commit: String::new(),
                    },
                )]);
            })
            .config::<groups::Panel>(|panel| {
                panel.applet_settings = BTreeMap::from([(
                    "someone/weather".to_owned(),
                    BTreeMap::from([("city".to_owned(), AppletValue::Text("Lviv".to_owned()))]),
                )]);
            }),
        |session| {
            let folder = session.directory().join("data/meridian/applets/weather");
            std::fs::create_dir_all(&folder).expect("the applet's folder");
            std::fs::write(
                folder.join("applet.ini"),
                "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n\n\
                 [Setting city]\nType=text\nName=City\nDefault=Kyiv\n",
            )
            .expect("the manifest");
        },
    )
    .tall(1500)
    .at(Page::Panel);
    remove(&settings, "Weather");
    wait_until("the weather gone from every display's layout", || {
        !holds(&layout(&settings), "someone/weather")
    });
    settings.wait_still();
    assert_eq!(
        panel(&settings).applet_settings,
        settings_of("someone/weather", &[("city", lviv())])
    );
}

#[test]
fn a_program_s_own_icon_shows_on_its_row() {
    let settings = Settings::prepared(
        Session::builder()
            .size(1600, 1500)
            .config::<groups::Panel>(alone("someone/weather")),
        |session| {
            let folder = session.directory().join("data/meridian/applets/weather");
            std::fs::create_dir_all(&folder).expect("the applet's folder");
            std::fs::write(
                folder.join("applet.ini"),
                "[Applet]\nId=someone/weather\nName=Weather\nIcon=red.png\nExec=run\n",
            )
            .expect("the manifest");
            meridian_testing::Image {
                width: 32,
                height: 32,
                pixels: [0xE0, 0x20, 0x20, 0xFF].repeat(32 * 32),
            }
            .write_png(&folder.join("red.png"))
            .expect("the icon");
        },
    )
    .tall(1500)
    .at(Page::Panel);
    let (_, row_y) = settings.place_within(&[(Role::Panel, "Left")], Role::Panel, "Weather");
    wait_until("the red icon on the applet's row", || {
        let image = settings.session.compositor().screenshot();
        (row_y - 15..row_y + 15).any(|y| {
            (300..800).any(|x| {
                let [red, green, blue] = image.pixel(x, y);
                red > 200 && green < 60 && blue < 60
            })
        })
    });
}

#[test]
fn an_applet_named_on_the_command_line_has_its_settings_open() {
    let settings = Settings::prepared(
        Session::builder()
            .size(1600, 1500)
            .config::<groups::Panel>(alone("someone/weather")),
        |session| {
            let folder = session.directory().join("data/meridian/applets/weather");
            std::fs::create_dir_all(&folder).expect("the applet's folder");
            std::fs::write(
                folder.join("applet.ini"),
                "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n\n\
                 [Setting city]\nType=text\nName=City\nDefault=Kyiv\n\n\
                 [Setting units]\nType=choice\nName=Units\nChoices=metric;imperial;\n\n\
                 [Setting alerts]\nType=switch\nName=Alerts\nDefault=true\n",
            )
            .expect("the manifest");
        },
    )
    .tall(1500);
    let mut again = settings.session.command(SETTINGS);
    again.args(["panel", "someone/weather"]);
    assert!(again.status().expect("meridian-settings runs").success());
    settings.session.compositor().settle();
    settings.click_on(Role::ToggleButton, "Alerts");
    wait_until("alerts kept", || {
        panel(&settings).applet_settings
            == settings_of("someone/weather", &[("alerts", AppletValue::Switch(false))])
    });
}

fn first_row(settings: &Settings) -> (i32, i32) {
    let (_, middle) = settings.views(&[(Role::Panel, "Left")], REMOVE.0, REMOVE.1)[0].middle();
    (middle - ROW_HALF, 2 * ROW_HALF)
}

const ROW_HALF: i32 = 20;

fn band(image: &meridian_testing::Image, (top, height): (i32, i32)) -> Vec<[u8; 3]> {
    (top..top + height)
        .flat_map(|y| (380..700).map(move |x| (x, y)))
        .map(|(x, y)| image.pixel(x, y))
        .collect()
}

#[test]
fn an_applet_put_in_while_another_page_shows_is_there_once_back() {
    let settings = Settings::prepared(
        Session::builder()
            .size(1600, 1500)
            .config::<groups::Panel>(alone("someone/weather")),
        |session| {
            std::fs::create_dir_all(session.directory().join("data/meridian/applets"))
                .expect("the applets folder");
        },
    )
    .tall(1500)
    .at(Page::Panel);
    let compositor = settings.session.compositor();
    let row = first_row(&settings);
    let not_found = band(&compositor.screenshot(), row);
    settings.open(Page::Mouse);
    let folder = settings
        .session
        .directory()
        .join("data/meridian/applets/weather");
    std::fs::create_dir_all(&folder).expect("the applet's folder");
    std::fs::write(
        folder.join("applet.ini"),
        "[Applet]\nId=someone/weather\nName=Weather\nDescription=The weather\nExec=run\n",
    )
    .expect("the manifest");
    settings.open(Page::Panel);
    wait_until("the row naming the weather", || {
        band(&compositor.screenshot(), row) != not_found
    });
}

#[test]
fn a_program_s_file_setting_is_cleared() {
    let settings = Settings::prepared(
        Session::builder()
            .size(1600, 1500)
            .config::<groups::Panel>(alone("someone/picture"))
            .config::<groups::Panel>(|panel| {
                panel.applet_settings = BTreeMap::from([(
                    "someone/picture".to_owned(),
                    BTreeMap::from([(
                        "picture".to_owned(),
                        AppletValue::Text("/a/picture.png".to_owned()),
                    )]),
                )]);
            }),
        |session| {
            let folder = session.directory().join("data/meridian/applets/picture");
            std::fs::create_dir_all(&folder).expect("the applet's folder");
            std::fs::write(
                folder.join("applet.ini"),
                "[Applet]\nId=someone/picture\nName=Picture\nExec=run\n\n\
                 [Setting picture]\nType=file\nName=Picture\nFilters=image/png;\n",
            )
            .expect("the manifest");
        },
    )
    .tall(1500)
    .at(Page::Panel);
    open_settings(&settings, "Picture");
    settings.click_on(Role::Button, "Clear");
    wait_until("picture kept", || {
        panel(&settings).applet_settings
            == settings_of(
                "someone/picture",
                &[("picture", AppletValue::Text(String::new()))],
            )
    });
}

#[test]
fn an_applet_put_in_while_the_page_is_open() {
    let settings = Settings::prepared(
        Session::builder()
            .size(1600, 1500)
            .config::<groups::Panel>(alone("someone/weather")),
        |session| {
            std::fs::create_dir_all(session.directory().join("data/meridian/applets"))
                .expect("the applets folder");
        },
    )
    .tall(1500)
    .at(Page::Panel);
    let compositor = settings.session.compositor();
    let row = first_row(&settings);
    let not_found = band(&compositor.screenshot(), row);
    let folder = settings
        .session
        .directory()
        .join("data/meridian/applets/weather");
    std::fs::create_dir_all(&folder).expect("the applet's folder");
    std::fs::write(
        folder.join("applet.ini"),
        "[Applet]\nId=someone/weather\nName=Weather\nDescription=The weather\nExec=run\n",
    )
    .expect("the manifest");
    wait_until("the row naming the weather", || {
        band(&compositor.screenshot(), row) != not_found
    });
}

fn row_step(settings: &Settings) -> i32 {
    settings.view(&[], Role::Panel, "Workspaces").y - settings.view(&[], Role::Panel, "Search").y
}

fn handle(settings: &Settings, name: &str) -> (i32, i32) {
    let row = settings.view(&[], Role::Panel, name);
    (row.x + 21, row.y + row.height / 2)
}

fn above_tray(settings: &Settings) -> (i32, i32) {
    let tray = settings.view(&[], Role::Panel, "Tray");
    (tray.x + 21, tray.y - row_step(settings) + 8)
}

#[test]
fn the_rows_make_way_for_one_dragged() {
    let settings = settings();
    let compositor = settings.session.compositor();
    let search = first_row(&settings);
    let workspaces = band(
        &compositor.screenshot(),
        (search.0 + row_step(&settings), search.1),
    );
    compositor.hold_dragged(handle(&settings, "Search"), above_tray(&settings));
    wait_until("Workspaces where Search was", || {
        band(&compositor.screenshot(), search) == workspaces
    });
    compositor.release();
}

#[test]
fn one_let_go_of_nowhere_stays() {
    let settings = settings();
    let compositor = settings.session.compositor();
    let before = layout(&settings);
    let row = first_row(&settings);
    let search = band(&compositor.screenshot(), row);
    compositor.drag(handle(&settings, "Search"), (1250, 400));
    wait_until("Search back in its place", || {
        band(&compositor.screenshot(), row) == search
    });
    assert_eq!(layout(&settings), before);
}

#[test]
fn dragging_one_on_a_scrolled_page() {
    let settings = settings();
    let compositor = settings.session.compositor();
    let row = first_row(&settings);
    let search = band(&compositor.screenshot(), row);
    let width = compositor.window(settings.window).width;
    compositor.resize_window(settings.window, width, 1100);
    compositor.settle();
    compositor.move_pointer(600, 788);
    compositor.scroll(0.0, 3.0);
    wait_until("the page scrolled", || {
        band(&compositor.screenshot(), row) != search
    });
    compositor.settle();
    compositor.drag(handle(&settings, "Search"), above_tray(&settings));
    wait_until("Search to go before the tray", || {
        in_a_row(
            &layout(&settings),
            &[("center", "privacy"), ("end", "search"), ("end", "tray")],
        )
    });
}

#[test]
fn a_finger_on_a_row_scrolls_rather_than_drags() {
    let settings = settings();
    let compositor = settings.session.compositor();
    compositor.request(meridian_testing::Request::Fake(
        meridian_testing::Fake::Touchscreen(true),
    ));
    let width = compositor.window(settings.window).width;
    compositor.resize_window(settings.window, width, 1100);
    compositor.settle();
    let before = layout(&settings);
    let first = first_row(&settings);
    let search = band(&compositor.screenshot(), first);
    let (x, y) = handle(&settings, "Search");
    let row = (x + 200, y);
    compositor.touch_drag(&[(row, (row.0, row.1 - 300))], false);
    wait_until("the page scrolled", || {
        band(&compositor.screenshot(), first) != search
    });
    compositor.settle();
    assert_eq!(layout(&settings), before);
}

#[test]
fn dragging_one_to_another_lane() {
    let settings = settings();
    settings
        .session
        .compositor()
        .drag(handle(&settings, "Search"), above_tray(&settings));
    wait_until("Search to go before the tray", || {
        in_a_row(
            &layout(&settings),
            &[("center", "privacy"), ("end", "search"), ("end", "tray")],
        )
    });
}

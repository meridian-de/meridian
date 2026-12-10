use std::fs;

use serde::{Deserialize, Serialize};

use super::{Choices, Error, Group, Keys, Kind, Store};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
struct Dock {
    icon_size: u32,
    autohide: bool,
    pinned: Vec<String>,
    position: Position,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
enum Position {
    Bottom,
    Left,
}

impl Default for Dock {
    fn default() -> Self {
        Self {
            icon_size: 48,
            autohide: false,
            pinned: vec!["files".to_owned()],
            position: Position::Bottom,
        }
    }
}

impl Group for Dock {
    const NAME: &'static str = "dock";
}

/// A group whose keys are limited to some words and to a list's length.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
struct Shelf {
    #[key(one_of = Self::SIZES)]
    size: String,
    #[key(items = Self::MAX_BOOKS)]
    books: Vec<String>,
    lit: bool,
}

impl Shelf {
    const SIZES: [&'static str; 2] = ["small", "large"];
    const MAX_BOOKS: usize = 2;
}

impl Default for Shelf {
    fn default() -> Self {
        Self {
            size: "small".to_owned(),
            books: Vec::new(),
            lit: false,
        }
    }
}

impl Group for Shelf {
    const NAME: &'static str = "shelf";
}

fn store() -> (tempfile::TempDir, Store) {
    let root = tempfile::tempdir().expect("a temporary folder");
    let store = Store::at(root.path());
    (root, store)
}

fn write(path: &std::path::Path, text: &str) {
    fs::create_dir_all(path.parent().expect("a folder")).expect("the folder made");
    fs::write(path, text).expect("the file written");
}

fn written(watcher: &mut crate::Watcher) -> Vec<String> {
    let written = watcher.changed();
    assert!(!written.is_every(), "told every group");
    written.names().map(str::to_owned).collect()
}

#[test]
fn a_group_without_a_file_is_its_defaults() {
    let (_root, store) = store();
    let read = store.read::<Dock>();
    assert_eq!(read.value, Dock::default());
    assert_eq!(read.faults, []);
}

#[test]
fn only_what_differs_from_the_defaults_is_written() {
    let (_root, store) = store();
    store
        .update::<Dock>(|dock| dock.icon_size = 64)
        .expect("written");
    assert_eq!(
        fs::read_to_string(store.file("dock")).expect("the file"),
        "icon-size = 64\n"
    );
    store
        .update::<Dock>(|dock| dock.icon_size = 48)
        .expect("written");
    assert_eq!(
        fs::read_to_string(store.file("dock")).expect("the file"),
        ""
    );
}

#[test]
fn a_write_keeps_comments_order_and_keys_it_does_not_know() {
    let (_root, store) = store();
    write(
        &store.file("dock"),
        "# Big icons\nicon-size = 64\nfrom-a-later-version = true\n",
    );
    store
        .update::<Dock>(|dock| dock.position = Position::Left)
        .expect("written");
    assert_eq!(
        fs::read_to_string(store.file("dock")).expect("the file"),
        "# Big icons\nicon-size = 64\nfrom-a-later-version = true\nposition = \"left\"\n"
    );
}

#[test]
fn a_value_that_does_not_fit_leaves_only_its_key_on_the_default() {
    let (_root, store) = store();
    write(
        &store.file("dock"),
        "icon-size = 64\nautohide = \"sometimes\"\n",
    );
    let read = store.read::<Dock>();
    assert_eq!(read.value.icon_size, 64);
    assert!(!read.value.autohide);
    let [fault] = read.faults.as_slice() else {
        panic!("one fault, not {:?}", read.faults);
    };
    assert_eq!(fault.key.as_deref(), Some("autohide"));
    assert_eq!(fault.line, Some(2));
    assert_eq!(fault.path, store.file("dock"));
}

#[test]
fn a_table_told_from_elsewhere_reads_as_a_file_does() {
    let table = "icon-size = 64\nautohide = \"sometimes\"\n"
        .parse()
        .expect("a table");
    let read = super::read_table::<Dock>(table, "org.meridian.dock", super::Device::Desktop);
    assert_eq!(read.value.icon_size, 64);
    assert!(!read.value.autohide);
    assert_eq!(read.value.pinned, ["files"]);
    let [fault] = read.faults.as_slice() else {
        panic!("one fault, not {:?}", read.faults);
    };
    assert_eq!(fault.key.as_deref(), Some("autohide"));
    assert_eq!(fault.path, std::path::Path::new("org.meridian.dock"));
}

#[test]
fn a_file_that_does_not_parse_is_never_written_over() {
    let (root, store) = store();
    write(&store.file("dock"), "icon-size = 64\nautohide = \n");
    let read = store.read::<Dock>();
    assert_eq!(read.value, Dock::default());
    assert_eq!(read.faults[0].line, Some(2));
    assert_eq!(read.faults[0].key, None);

    store
        .update::<Dock>(|dock| dock.autohide = true)
        .expect("written");
    assert_eq!(
        fs::read_to_string(root.path().join("config/dock.toml.damaged")).expect("moved aside"),
        "icon-size = 64\nautohide = \n"
    );
    assert_eq!(
        fs::read_to_string(store.file("dock")).expect("the file"),
        "autohide = true\n"
    );
}

#[test]
fn the_version_before_a_write_can_be_restored() {
    let (_root, store) = store();
    store
        .update::<Dock>(|dock| dock.icon_size = 64)
        .expect("written");
    store
        .update::<Dock>(|dock| dock.icon_size = 32)
        .expect("written");
    store.restore("dock").expect("restored");
    assert_eq!(store.read::<Dock>().value.icon_size, 64);

    store.reset("dock").expect("reset");
    assert_eq!(store.read::<Dock>().value, Dock::default());
    store.restore("dock").expect("restored");
    assert_eq!(store.read::<Dock>().value.icon_size, 64);
}

#[test]
fn nothing_to_restore_says_so() {
    let (_root, store) = store();
    assert!(matches!(
        store.restore("dock"),
        Err(Error::NoEarlier { .. })
    ));
}

#[test]
fn the_administrators_defaults_and_locks_apply() {
    let (root, store) = store();
    write(&root.path().join("system/dock.toml"), "icon-size = 32\n");
    write(
        &root.path().join("system/locked/dock.toml"),
        "position = \"left\"\n",
    );
    write(&store.file("dock"), "position = \"bottom\"\n");
    let dock = store.read::<Dock>().value;
    assert_eq!(dock.icon_size, 32);
    assert_eq!(dock.position, Position::Left);

    store
        .update::<Dock>(|dock| dock.icon_size = 48)
        .expect("written");
    assert!(
        fs::read_to_string(store.file("dock"))
            .expect("the file")
            .contains("icon-size = 48"),
        "48 differs from the administrator's default"
    );
    assert!(store.is_locked::<Dock>(|dock| dock.position = Position::Bottom));
    assert!(matches!(
        store.update::<Dock>(|dock| dock.position = Position::Bottom),
        Err(Error::Locked { .. })
    ));
    assert!(!store.is_locked::<Dock>(|dock| dock.icon_size = 64));
    assert!(!store.is_locked::<Dock>(|dock| dock.position = Position::Left));
}

#[test]
fn a_group_tells_what_differs_from_its_defaults_on_the_device() {
    let (root, store) = store();
    let tablet = store.on(super::Device::Tablet);
    assert!(
        Kind::of::<Panel>().changed(&tablet).is_empty(),
        "a tablet's own default told as changed"
    );
    write(&root.path().join("system/dock.toml"), "icon-size = 32\n");
    tablet
        .update::<Dock>(|dock| dock.autohide = true)
        .expect("written");
    let changed = Kind::of::<Dock>().changed(&tablet);
    let keys: Vec<&String> = changed.keys().collect();
    assert_eq!(keys, ["autohide", "icon-size"]);
}

#[test]
fn a_list_is_written_as_toml_and_read_back() {
    let (_root, store) = store();
    store
        .update::<Dock>(|dock| dock.pinned = vec!["files".to_owned(), "terminal".to_owned()])
        .expect("written");
    assert_eq!(
        store.read::<Dock>().value.pinned,
        ["files".to_owned(), "terminal".to_owned()]
    );
}

#[test]
fn the_watcher_tells_the_groups_written() {
    let (_root, store) = store();
    let mut watcher = store.watch().expect("watching");
    assert_eq!(watcher.changed(), crate::Written::default());
    store
        .update::<Dock>(|dock| dock.autohide = true)
        .expect("written");
    assert_eq!(written(&mut watcher), ["dock"]);
    write(&store.file("panel"), "height = 40\n");
    assert_eq!(written(&mut watcher), ["panel"]);
    assert_eq!(watcher.changed(), crate::Written::default());
}

fn linked_dock(root: &std::path::Path, store: &Store, text: &str) -> std::path::PathBuf {
    let target = root.join("dotfiles/meridian-dock.toml");
    write(&target, text);
    fs::create_dir_all(root.join("config")).expect("the folder made");
    std::os::unix::fs::symlink("../dotfiles/meridian-dock.toml", store.file("dock"))
        .expect("linked");
    target
}

#[test]
fn a_linked_file_is_written_where_it_links_to() {
    let (root, store) = store();
    let target = linked_dock(root.path(), &store, "# mine\nautohide = true\n");
    store
        .update::<Dock>(|dock| dock.icon_size = 64)
        .expect("written");
    let link = fs::symlink_metadata(store.file("dock")).expect("the link");
    assert!(link.file_type().is_symlink(), "the link was replaced");
    assert_eq!(
        fs::read_to_string(&target).expect("the target"),
        "# mine\nautohide = true\nicon-size = 64\n"
    );
    store.reset("dock").expect("reset");
    assert!(
        fs::symlink_metadata(store.file("dock")).is_ok_and(|kept| kept.file_type().is_symlink())
    );
    assert_eq!(store.read::<Dock>().value, Dock::default());
    store.restore("dock").expect("restored");
    assert_eq!(store.read::<Dock>().value.icon_size, 64);
}

#[test]
fn a_link_made_by_another_user_is_not_written_through() {
    let (root, store) = store();
    let target = linked_dock(root.path(), &store, "autohide = true\n");
    let someone_else = rustix::process::geteuid().as_raw() + 1;
    assert!(matches!(
        crate::written_path_by(&store.file("dock"), someone_else),
        Err(Error::ForeignLink { .. })
    ));
    assert_eq!(
        crate::written_path_by(&store.file("dock"), rustix::process::geteuid().as_raw())
            .expect("followed"),
        root.path().join("config/../dotfiles/meridian-dock.toml")
    );
    assert_eq!(
        fs::read_to_string(&target).expect("the target"),
        "autohide = true\n"
    );
}

#[test]
fn a_linked_file_that_does_not_parse_is_moved_aside_beside_its_target() {
    let (root, store) = store();
    let target = linked_dock(root.path(), &store, "icon-size = \n");
    store
        .update::<Dock>(|dock| dock.autohide = true)
        .expect("written");
    assert!(
        root.path()
            .join("dotfiles/meridian-dock.toml.damaged")
            .exists()
    );
    assert_eq!(
        fs::read_to_string(&target).expect("the target"),
        "autohide = true\n"
    );
}

#[test]
fn the_watcher_tells_a_linked_file_written_where_it_links_to() {
    let (root, store) = store();
    let target = linked_dock(root.path(), &store, "autohide = true\n");
    let mut watcher = store.watch().expect("watching");
    write(&target, "autohide = false\n");
    assert_eq!(written(&mut watcher), ["dock"]);
    write(&root.path().join("dotfiles/other.toml"), "");
    assert_eq!(watcher.changed(), crate::Written::default());
    store
        .update::<Dock>(|dock| dock.icon_size = 32)
        .expect("written");
    assert_eq!(written(&mut watcher), ["dock"]);
}

#[test]
fn the_watcher_follows_a_link_made_after_it() {
    let (root, store) = store();
    let mut watcher = store.watch().expect("watching");
    let target = linked_dock(root.path(), &store, "autohide = true\n");
    assert_eq!(written(&mut watcher), ["dock"]);
    write(&target, "autohide = false\n");
    assert_eq!(written(&mut watcher), ["dock"]);
}

#[test]
fn the_watcher_tells_every_group_once_the_folder_is_taken_away() {
    let (root, store) = store();
    let mut watcher = store.watch().expect("watching");
    fs::rename(root.path().join("config"), root.path().join("moved")).expect("moved");
    let changed = watcher.changed();
    assert!(changed.is_every());
    assert!(changed.includes("dock"));
    write(&root.path().join("moved/dock.toml"), "autohide = true\n");
    assert!(
        watcher.changed().is_empty(),
        "the folder moved away is followed"
    );
    store
        .update::<Dock>(|dock| dock.autohide = true)
        .expect("written");
    assert_eq!(written(&mut watcher), ["dock"]);
}

#[test]
fn a_key_set_by_name_is_checked_against_its_group() {
    let (_root, store) = store();
    let dock = Kind::of::<Dock>();
    dock.set(&store, "icon-size", toml::Value::Integer(64))
        .expect("set");
    assert_eq!(store.read::<Dock>().value.icon_size, 64);
    assert!(matches!(
        dock.set(&store, "icon-size", toml::Value::String("big".to_owned())),
        Err(Error::Value { .. })
    ));
    assert!(matches!(
        dock.set(&store, "colour", toml::Value::Boolean(true)),
        Err(Error::UnknownKey { .. })
    ));
    dock.unset(&store, "icon-size").expect("unset");
    assert_eq!(store.read::<Dock>().value, Dock::default());
    assert!(matches!(
        dock.unset(&store, "colour"),
        Err(Error::UnknownKey { .. })
    ));
    let (table, faults) = dock.read(&store);
    assert_eq!(table.get("icon-size"), Some(&toml::Value::Integer(48)));
    assert_eq!(faults, []);
}

#[test]
fn a_value_past_its_key_s_limit_is_refused_and_read_as_the_default() {
    use crate::groups::Motion;
    let (_root, store) = store();
    let refused = store.update::<Motion>(|motion| motion.speed = 8.0);
    assert!(
        matches!(&refused, Err(Error::Value { key, message, .. })
            if key == "speed" && message.contains("from 0.25 to 4")),
        "{refused:?}"
    );
    write(&store.file("motion"), "speed = 8.0\nanimations = false\n");
    let read = store.read::<Motion>();
    assert!((read.value.speed - Motion::default().speed).abs() < f64::EPSILON);
    assert!(!read.value.animations, "a key within its limit is kept");
    assert_eq!(read.faults.len(), 1);
    assert_eq!(read.faults[0].key.as_deref(), Some("speed"));
    assert_eq!(read.faults[0].line, Some(1));
}

#[test]
fn words_or_a_list_past_their_key_s_limit_are_refused_and_read_as_the_default() {
    let (_root, store) = store();
    let refused = store.update::<Shelf>(|shelf| shelf.size = "huge".to_owned());
    assert!(
        matches!(&refused, Err(Error::Value { key, message, .. })
            if key == "size" && message.contains("one of small, large")),
        "{refused:?}"
    );
    let refused = store.update::<Shelf>(|shelf| {
        shelf.books = ["one", "two", "three"].map(str::to_owned).to_vec();
    });
    assert!(
        matches!(&refused, Err(Error::Value { key, message, .. })
            if key == "books" && message.contains("at most 2 long")),
        "{refused:?}"
    );
    write(
        &store.file("shelf"),
        "size = \"huge\"\nbooks = [\"one\", \"two\", \"three\"]\nlit = true\n",
    );
    let read = store.read::<Shelf>();
    assert_eq!(read.value.size, Shelf::default().size);
    assert_eq!(read.value.books, Shelf::default().books);
    assert!(read.value.lit, "a key within its limit is kept");
    let mut faulty: Vec<_> = read
        .faults
        .iter()
        .filter_map(|fault| fault.key.as_deref())
        .collect();
    faulty.sort_unstable();
    assert_eq!(faulty, ["books", "size"]);
}

#[test]
fn each_key_says_what_it_holds_and_allows() {
    use crate::{Keys, Limit, Shape, groups::Motion};
    let keys = Motion::keys();
    let speed = keys.iter().find(|key| key.name == "speed").expect("speed");
    assert_eq!(speed.shape, Shape::Number);
    assert_eq!(
        speed.limit,
        Limit::Range {
            least: 0.25,
            most: 4.0
        }
    );
    assert!(
        speed
            .description
            .starts_with("A multiple of the animations' usual speed")
    );
    let window = crate::groups::Windows::keys();
    assert!(window.iter().all(|key| !key.name.contains('_')));
}

#[test]
fn a_whole_number_set_by_name_is_taken_for_a_fraction() {
    let (_root, store) = store();
    let mouse = Kind::of::<crate::groups::Mouse>();
    mouse
        .set(&store, "speed", toml::Value::Integer(1))
        .expect("set");
    assert!((store.read::<crate::groups::Mouse>().value.speed - 1.0).abs() < f64::EPSILON);
    assert_eq!(
        fs::read_to_string(store.file("mouse")).expect("the file"),
        "speed = 1.0\n"
    );
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
struct Panel {
    height: u32,
}

impl Default for Panel {
    fn default() -> Self {
        Self { height: 32 }
    }
}

impl Group for Panel {
    const NAME: &'static str = "panel";

    fn default_on(device: super::Device) -> Self {
        match device {
            super::Device::Tablet => Self { height: 40 },
            _ => Self::default(),
        }
    }
}

#[test]
fn a_key_not_set_follows_the_devices_default() {
    let (_root, desktop) = store();
    let tablet = desktop.clone().on(super::Device::Tablet);
    assert_eq!(desktop.read::<Panel>().value.height, 32);
    assert_eq!(tablet.read::<Panel>().value.height, 40);
    tablet
        .update::<Panel>(|panel| panel.height = 32)
        .expect("written");
    assert_eq!(
        fs::read_to_string(tablet.file("panel")).expect("the file"),
        "height = 32\n",
        "32 differs from a tablet's default"
    );
    tablet
        .update::<Panel>(|panel| panel.height = 40)
        .expect("written");
    assert_eq!(
        fs::read_to_string(tablet.file("panel")).expect("the file"),
        ""
    );
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
struct Chosen {
    apps: Option<Vec<String>>,
}

impl Group for Chosen {
    const NAME: &'static str = "chosen";
}

#[test]
fn a_list_set_empty_stays_apart_from_one_never_set() {
    let (_root, store) = store();
    assert_eq!(store.get::<Chosen>().apps, None);
    store
        .update::<Chosen>(|chosen| chosen.apps = Some(Vec::new()))
        .unwrap();
    assert_eq!(store.get::<Chosen>().apps, Some(Vec::new()));
    store.update::<Chosen>(|chosen| chosen.apps = None).unwrap();
    assert_eq!(store.get::<Chosen>().apps, None);
    assert!(
        !fs::read_to_string(store.file("chosen"))
            .unwrap()
            .contains("apps")
    );
}

#[test]
fn display_layouts_are_written_and_read_back() {
    use crate::groups::{DisplayIdentity, Displays, KeptDisplay};
    let (_root, store) = store();
    let kept = |connector: &str, x: i32| KeptDisplay {
        identity: DisplayIdentity {
            connector: connector.to_owned(),
            make: "Meridian".to_owned(),
            model: "Wide 27".to_owned(),
            serial: String::new(),
        },
        enabled: true,
        width: 2560,
        height: 1440,
        refresh: 59951,
        x,
        y: 0,
        transform: 3,
        scale: 1.5,
        primary: x == 0,
        variable_refresh_rate: false,
        hdr: true,
    };
    let layouts = vec![
        vec![kept("DP-1", 0)],
        vec![kept("DP-1", 0), kept("DP-2", 2560)],
    ];
    let written = layouts.clone();
    store
        .update::<Displays>(|displays| displays.layouts = written)
        .unwrap();
    let read = store.read::<Displays>();
    assert_eq!(read.faults, []);
    assert_eq!(read.value.layouts, layouts);
}

#[test]
fn panel_layouts_and_applet_settings_are_written_and_read_back() {
    use crate::groups::{AppletValue, Panel};
    let (_root, store) = store();
    let layouts = std::collections::BTreeMap::from([
        (
            Panel::EVERY_DISPLAY.to_owned(),
            vec![("start".to_owned(), "clock".to_owned())],
        ),
        (
            "DP-1".to_owned(),
            vec![("end".to_owned(), "clock#2".to_owned())],
        ),
    ]);
    let settings = std::collections::BTreeMap::from([(
        "clock#2".to_owned(),
        std::collections::BTreeMap::from([
            ("seconds".to_owned(), AppletValue::Switch(true)),
            ("size".to_owned(), AppletValue::Number(12)),
            (
                "timezone".to_owned(),
                AppletValue::Text("Asia/Tokyo".to_owned()),
            ),
        ]),
    )]);
    let (kept_layouts, kept_settings) = (layouts.clone(), settings.clone());
    store
        .update::<Panel>(|panel| {
            panel.layouts = kept_layouts;
            panel.applet_settings = kept_settings;
        })
        .unwrap();
    let read = store.read::<Panel>();
    assert!(read.faults.is_empty(), "{:?}", read.faults);
    assert_eq!(
        (read.value.layouts, read.value.applet_settings),
        (layouts, settings)
    );
}

#[test]
fn a_window_rule_is_written_with_only_what_it_sets() {
    use crate::groups::{WindowRule, WindowRules};
    let (_root, store) = store();
    let rule = WindowRule {
        app_id: "org.example.Chat".to_owned(),
        workspace: Some(2),
        above: true,
        opacity: Some(0.8),
        titlebar: Some(false),
        ..WindowRule::default()
    };
    let kept = rule.clone();
    store
        .update::<WindowRules>(|rules| rules.rules = vec![kept])
        .expect("written");
    assert_eq!(
        fs::read_to_string(store.file("window-rules")).expect("the file"),
        "[[rules]]\napp-id = \"org.example.Chat\"\nworkspace = 2\nabove = true\n\
         opacity = 0.8\ntitlebar = false\n"
    );
    assert_eq!(store.read::<WindowRules>().value.rules, [rule]);
}

#[test]
fn a_list_of_tables_is_written_a_table_each_beside_other_keys() {
    use crate::groups::{ControlCenter, CustomTile};
    let (_root, store) = store();
    let tile = |id: &str| CustomTile {
        id: id.to_owned(),
        command: format!("run-{id}"),
        ..CustomTile::default()
    };
    store
        .update::<ControlCenter>(|center| center.visible_rows = 3)
        .expect("written");
    store
        .update::<ControlCenter>(|center| center.custom_tiles = vec![tile("a"), tile("b")])
        .expect("written");
    store
        .update::<ControlCenter>(|center| center.tint_tiles = !center.tint_tiles)
        .expect("written");
    let text = fs::read_to_string(store.file("control-center")).expect("the file");
    assert_eq!(text.matches("[[custom-tiles]]\n").count(), 2, "{text}");
    let read = store.read::<ControlCenter>();
    assert!(read.faults.is_empty(), "{:?}", read.faults);
    assert_eq!(read.value.visible_rows, 3);
    assert_eq!(read.value.tint_tiles, !ControlCenter::default().tint_tiles);
    assert_eq!(read.value.custom_tiles, [tile("a"), tile("b")]);
    store
        .update::<ControlCenter>(|center| center.custom_tiles = vec![tile("c")])
        .expect("written");
    let text = fs::read_to_string(store.file("control-center")).expect("the file");
    assert_eq!(text.matches("[[custom-tiles]]\n").count(), 1, "{text}");
    assert_eq!(
        store.read::<ControlCenter>().value.custom_tiles,
        [tile("c")]
    );
}

/// The lock is held per open file, so stores of their own on two threads
/// keep out of each other's way as two processes' do.
#[test]
fn two_writers_at_once_keep_each_other_s_changes() {
    const WRITES: u32 = 60;
    let (root, _store) = store();
    let start = Dock::default();
    let writers = [
        |dock: &mut Dock| dock.icon_size += 1,
        |dock: &mut Dock| dock.pinned.push("app".to_owned()),
    ]
    .map(|count| {
        let store = Store::at(root.path());
        std::thread::spawn(move || {
            for _ in 0..WRITES {
                store.update::<Dock>(count).expect("written");
            }
        })
    });
    for writer in writers {
        writer.join().expect("the writer ran");
    }
    let read = Store::at(root.path()).read::<Dock>();
    assert!(read.faults.is_empty(), "{:?}", read.faults);
    assert_eq!(
        (read.value.icon_size, read.value.pinned.len()),
        (
            start.icon_size + WRITES,
            start.pinned.len() + WRITES as usize
        )
    );
}

#[test]
fn every_group_s_defaults_are_within_their_limits() {
    for kind in super::GROUPS {
        for device in super::Device::ALL {
            let past = (kind.past_limits)(device);
            assert!(
                past.is_empty(),
                "{} on a {}: {past:?}",
                kind.name,
                device.name()
            );
        }
    }
}

#[test]
fn every_group_s_defaults_read_back_as_written() {
    for kind in super::GROUPS {
        for device in super::Device::ALL {
            if let Err(error) = (kind.written_back)(device) {
                panic!("{} on a {}: {error}", kind.name, device.name());
            }
        }
    }
}

#[test]
fn every_key_the_documentation_names_is_known() {
    let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    if !docs.is_dir() {
        assert!(
            !std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml"))
                .is_file(),
            "missing workspace docs directory at {}",
            docs.display()
        );
        return;
    }
    let mut pages: Vec<_> = fs::read_dir(&docs)
        .expect("the documentation")
        .map(|entry| entry.expect("a page").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "md"))
        .collect();
    pages.sort();
    let mut wrong = Vec::new();
    let mut examples = 0;
    for page in pages {
        let text = fs::read_to_string(&page).expect("the page");
        let name = page
            .file_name()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        for (line, block) in examples_in(&text) {
            let Some(group) = block.lines().next().and_then(file_named) else {
                wrong.push(format!(
                    "{name}:{line}: a TOML example names no settings file"
                ));
                continue;
            };
            examples += 1;
            let Some(kind) = super::group(group) else {
                wrong.push(format!("{name}:{line}: no group {group}"));
                continue;
            };
            match block.parse::<toml::Table>() {
                Ok(table) => wrong.extend(
                    (kind.unknown)(&table)
                        .into_iter()
                        .map(|key| format!("{name}:{line}: {group} does not take {key}")),
                ),
                Err(error) => wrong.push(format!("{name}:{line}: {error}")),
            }
        }
        for (line, group, key) in commands_in(&text) {
            let Some(kind) = super::group(group) else {
                wrong.push(format!("{name}:{line}: no group {group}"));
                continue;
            };
            let known = super::Device::ALL.into_iter().any(|device| {
                let (_root, store) = store();
                kind.read(&store.on(device)).0.contains_key(key)
            });
            if !known {
                wrong.push(format!("{name}:{line}: {group} has no key {key}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(examples > 0, "no example of a settings file found");
}

fn file_named(comment: &str) -> Option<&str> {
    let path = comment.trim().strip_prefix('#')?.trim();
    let file = [
        "~/.config/meridian/",
        "/etc/meridian/locked/",
        "/etc/meridian/",
    ]
    .into_iter()
    .find_map(|folder| path.strip_prefix(folder))?;
    file.strip_suffix(".toml")
}

fn examples_in(text: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut examples = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        if line.trim_start().starts_with("```") {
            let toml = line.trim_start().trim_start_matches('`').trim() == "toml";
            let end = (at + 1..lines.len())
                .find(|&end| lines[end].trim_start().starts_with("```"))
                .unwrap_or(lines.len());
            if toml {
                examples.push((at + 2, lines[at + 1..end].join("\n")));
            }
            at = end + 1;
        } else if let Some(first) = line.strip_prefix("    ")
            && file_named(first).is_some()
        {
            let end = (at..lines.len())
                .find(|&end| !lines[end].is_empty() && !lines[end].starts_with("    "))
                .unwrap_or(lines.len());
            let block: Vec<&str> = lines[at..end]
                .iter()
                .map(|line| line.strip_prefix("    ").unwrap_or(line))
                .collect();
            examples.push((at + 1, block.join("\n")));
            at = end;
        } else {
            at += 1;
        }
    }
    examples
}

fn commands_in(text: &str) -> Vec<(usize, &str, &str)> {
    text.lines()
        .enumerate()
        .flat_map(|(at, line)| {
            line.match_indices("meridian settings ")
                .filter_map(move |(start, command)| {
                    let mut words = line[start + command.len()..]
                        .split(|c: char| c.is_whitespace() || c == '`')
                        .filter(|word| !word.is_empty());
                    let verb = words.next()?;
                    if !["get", "set", "reset"].contains(&verb) {
                        return None;
                    }
                    let group = words.next()?;
                    let key = words.next()?;
                    Some((at + 1, group, key))
                })
        })
        .collect()
}

#[test]
fn state_is_kept_apart_from_settings_without_an_administrator() {
    use crate::groups::Toggles;
    let (root, store) = store();
    write(
        &root.path().join("system/locked/toggles.toml"),
        "rotation-locked = true\n",
    );
    write(
        &root.path().join("system/toggles.toml"),
        "airplane-mode = true\n",
    );
    assert_eq!(store.read::<Toggles>().value, Toggles::default());
    assert!(!store.is_locked::<Toggles>(|toggles| toggles.rotation_locked = true));
    store
        .update::<Toggles>(|toggles| toggles.rotation_locked = true)
        .expect("written");
    store
        .update::<Toggles>(|toggles| toggles.airplane_mode = true)
        .expect("written");
    assert_eq!(
        fs::read_to_string(root.path().join("state-groups/toggles.toml")).expect("the state"),
        "rotation-locked = true\nairplane-mode = true\n"
    );
    assert!(!store.file("toggles").exists(), "state among the settings");
    assert!(
        !root.path().join("state/toggles.toml").exists(),
        "an earlier version of state kept"
    );
    assert!(store.read::<Toggles>().value.rotation_locked);
    assert!(
        super::group(Toggles::NAME).is_none(),
        "state listed as settings"
    );
}

#[test]
fn the_watcher_tells_state_written() {
    use crate::groups::Toggles;
    let (_root, store) = store();
    let mut watcher = store.watch().expect("watched");
    store
        .update::<Toggles>(|toggles| toggles.rotation_locked = true)
        .expect("written");
    assert_eq!(written(&mut watcher), [Toggles::NAME]);
}

#[test]
fn a_handheld_locks_later() {
    use crate::groups::{Power, Privacy};
    let folder = tempfile::tempdir().unwrap();
    let store = Store::at(folder.path());
    let on = |device| store.clone().on(device);
    assert_eq!(
        on(super::Device::Tablet).get::<Power>().blank_screen_delay,
        300
    );
    assert_eq!(on(super::Device::Tablet).get::<Privacy>().lock_delay, 5);
    assert_eq!(on(super::Device::Laptop).get::<Privacy>().lock_delay, 0);
}

#[test]
fn an_app_keeps_its_settings_in_its_own_folders_with_no_administrator_s() {
    let root = tempfile::tempdir().expect("a folder");
    let (config, state) = (root.path().join("config"), root.path().join("state"));
    let store = Store::app_in(&config, &state, "com.example.App");
    write(
        &root.path().join("etc/meridian/dock.toml"),
        "icon-size = 32\n",
    );
    store
        .update::<Dock>(|dock| dock.autohide = true)
        .expect("written");
    assert_eq!(
        fs::read_to_string(config.join("com.example.App/dock.toml")).expect("the file"),
        "autohide = true\n"
    );
    store
        .update::<Dock>(|dock| dock.icon_size = 64)
        .expect("written");
    assert!(
        state.join("com.example.App/settings/dock.toml").is_file(),
        "the version before kept"
    );
    assert_eq!(store.get::<Dock>().icon_size, 64);
}

#[test]
fn a_writer_makes_its_writes_in_the_order_asked_and_tells_each() {
    let (_root, store) = store();
    let (told, heard) = std::sync::mpsc::channel();
    let writer = super::Writer::start().expect("the writer started");
    for size in [32, 40, 56] {
        let told = told.clone();
        writer.update(
            store.clone(),
            move |dock: &mut Dock| dock.icon_size = size,
            move |written| {
                let _ = told.send(written.map(|dock| dock.icon_size).ok());
            },
        );
    }
    drop(writer);
    assert_eq!(
        heard.try_iter().collect::<Vec<_>>(),
        [Some(32), Some(40), Some(56)]
    );
    assert_eq!(store.get::<Dock>().icon_size, 56);
}

#[test]
fn kind_unset_succeeds_for_unset_optional_key_and_rejects_unknown_key() {
    let (_root, store) = store();
    let chosen = Kind::of::<Chosen>();
    assert_eq!(store.get::<Chosen>().apps, None);
    chosen
        .unset(&store, "apps")
        .expect("unset optional key at None default");
    assert_eq!(store.get::<Chosen>().apps, None);
    assert!(matches!(
        chosen.unset(&store, "no-such-key"),
        Err(Error::UnknownKey { ref key, .. }) if key == "no-such-key"
    ));
}

#[test]
fn kind_set_preserves_concurrent_updates_to_other_keys() {
    let (_root, store) = store();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let store_a = store.clone();
    let holder = std::thread::spawn(move || {
        store_a
            .update::<Dock>(|dock| {
                locked_tx.send(()).expect("signal locked");
                release_rx.recv().expect("wait release");
                dock.icon_size = 64;
            })
            .expect("first update");
    });
    locked_rx.recv().expect("holder acquired lock");

    let store_b = store.clone();
    let setter = std::thread::spawn(move || {
        Kind::of::<Dock>()
            .set(&store_b, "autohide", toml::Value::Boolean(true))
            .expect("kind set");
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    release_tx.send(()).expect("release holder");
    holder.join().expect("holder joined");
    setter.join().expect("setter joined");

    let dock = store.get::<Dock>();
    assert_eq!(dock.icon_size, 64);
    assert!(dock.autohide);
}

#[test]
fn rejected_update_leaves_syntax_broken_file_untouched() {
    let (_root, store) = store();
    let file = store.file("shelf");
    let broken = "size = [\n";
    let mut damaged = file.as_os_str().to_owned();
    damaged.push(".damaged");
    let damaged = std::path::PathBuf::from(damaged);

    write(&file, broken);
    let refused = store.update::<Shelf>(|shelf| shelf.size = "huge".to_owned());
    assert!(matches!(refused, Err(Error::Value { .. })));
    assert_eq!(fs::read_to_string(&file).expect("still present"), broken);
    assert!(!damaged.exists());

    let locked = store.locked_file("shelf").expect("locked path");
    write(&locked, "size = \"small\"\n");
    let refused = store.update::<Shelf>(|shelf| shelf.size = "large".to_owned());
    assert!(matches!(refused, Err(Error::Locked { .. })));
    assert_eq!(fs::read_to_string(&file).expect("still present"), broken);
    assert!(!damaged.exists());
}

#[test]
fn symlink_loop_and_overlong_chain_are_refused() {
    use std::os::unix::fs::symlink;
    let (_root, store) = store();
    let dock = store.file("dock");
    let config_dir = dock.parent().expect("config folder");
    fs::create_dir_all(config_dir).expect("create config folder");
    let other = config_dir.join("other.toml");
    symlink(&other, &dock).expect("link dock -> other");
    symlink(&dock, &other).expect("link other -> dock");

    let loop_write = store.update::<Dock>(|dock| dock.icon_size = 64);
    assert!(
        matches!(loop_write, Err(Error::Io { .. })),
        "expected Io error on symlink loop, got {loop_write:?}"
    );
    let loop_reset = store.reset("dock");
    assert!(
        matches!(loop_reset, Err(Error::Io { .. })),
        "expected Io error on reset symlink loop, got {loop_reset:?}"
    );

    let shelf = store.file("shelf");
    let mut prev = shelf.clone();
    for hop in 1..=super::MAX_LINKS {
        let next = config_dir.join(format!("hop-{hop}.toml"));
        symlink(&next, &prev).expect("create chain hop");
        prev = next;
    }
    let final_target = config_dir.join("target.toml");
    symlink(&final_target, &prev).expect("create 41st hop");
    fs::write(&final_target, "").expect("create target");

    let chain_path = super::written_path_by(&shelf, rustix::process::geteuid().as_raw());
    assert!(
        matches!(chain_path, Err(Error::Io { .. })),
        "expected Io error past MAX_LINKS, got {chain_path:?}"
    );
}

#[test]
fn the_watcher_tells_a_same_directory_symlink_when_its_target_changes() {
    use std::os::unix::fs::symlink;
    let (_root, store) = store();
    let dock = store.file("dock");
    let config_dir = dock.parent().expect("config folder");
    let target = config_dir.join("shared-dock.toml");
    write(&target, "autohide = true\n");
    symlink(&target, &dock).expect("same-dir symlink");

    let shelf = store.file("shelf");
    let non_toml_target = config_dir.join("shared-shelf.conf");
    write(&non_toml_target, "lit = false\n");
    symlink(&non_toml_target, &shelf).expect("same-dir non-toml symlink");

    let mut watcher = store.watch().expect("watching");

    write(&target, "autohide = false\n");
    let changed = watcher.changed();
    assert!(changed.includes("dock"), "expected dock in {changed:?}");

    write(&non_toml_target, "lit = true\n");
    let changed = watcher.changed();
    assert!(changed.includes("shelf"), "expected shelf in {changed:?}");

    fs::remove_file(&dock).expect("remove symlink");
    let _ = watcher.changed();
    write(&config_dir.join("panel.toml"), "height = 40\n");
    let changed = watcher.changed();
    assert!(changed.includes("panel"), "expected panel in {changed:?}");
}

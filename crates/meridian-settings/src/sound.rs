//! Sound: the outputs and inputs, the default ones' profiles, volumes and
//! levels, the output's balance and a test of its speakers; the apps
//! playing and recording, each at its own volume and sent where it is, all
//! from meridian-daemon; whether alerts and apps' bells are heard, the theme
//! alerts come from and how loud they are; and how far the volume keys turn
//! the volume.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

use adw::prelude::*;
use meridian_i18n::gettext;

use crate::{
    rows::{bind_choices, builder, follow, installed_settings, object},
    themes::{self, Theme},
};

const DAEMON: &str = "org.meridian.Daemon";
const AUDIO_PATH: &str = "/org/meridian/Audio";
const AUDIO: &str = "org.meridian.Audio";
const LOUDER: f64 = 1.5;
/// A volume the user moved is not moved back by what the daemon said
/// before for this long.
const HELD: Duration = Duration::from_millis(500);
/// How long after the alert volume or the theme last changed an alert is
/// played to hear them by: once the change is stored, for the daemon to
/// play it as changed.
const PREVIEW_AFTER: Duration = Duration::from_millis(300);
const PREVIEW_SOUND: &str = "message-new-instant";

type Playing = (u32, String, String, String, f64, bool, String);
/// How much of the level shown before is kept each time it is told, so
/// that a meter falls back smoothly.
const LEVEL_KEPT: f64 = 0.8;

struct Kind {
    there: &'static str,
    list: &'static str,
    default: &'static str,
    volume: &'static str,
    muted: &'static str,
    profiles: &'static str,
    profile: &'static str,
    streams: &'static str,
    set_default: &'static str,
    set_volume: &'static str,
    set_muted: &'static str,
    set_profile: &'static str,
}

const OUTPUT: Kind = Kind {
    there: "Available",
    list: "Outputs",
    default: "DefaultOutput",
    volume: "Volume",
    muted: "Muted",
    profiles: "OutputProfiles",
    profile: "OutputProfile",
    streams: "Streams",
    set_default: "SetDefaultOutput",
    set_volume: "SetVolume",
    set_muted: "SetMuted",
    set_profile: "SetOutputProfile",
};

const INPUT: Kind = Kind {
    there: "HasInput",
    list: "Inputs",
    default: "DefaultInput",
    volume: "InputVolume",
    muted: "InputMuted",
    profiles: "InputProfiles",
    profile: "InputProfile",
    streams: "RecordingStreams",
    set_default: "SetDefaultInput",
    set_volume: "SetInputVolume",
    set_muted: "SetInputMuted",
    set_profile: "SetInputProfile",
};

const SPEAKERS: [(&str, i32, i32); 9] = [
    ("FL", 0, 0),
    ("FC", 1, 0),
    ("FR", 2, 0),
    ("SL", 0, 1),
    ("LFE", 1, 1),
    ("SR", 2, 1),
    ("RL", 0, 2),
    ("RC", 1, 2),
    ("RR", 2, 2),
];

fn speaker_name(speaker: &str) -> String {
    match speaker {
        "FL" => gettext("Front Left"),
        "FC" => gettext("Front Centre"),
        "FR" => gettext("Front Right"),
        "SL" => gettext("Side Left"),
        "LFE" => gettext("Subwoofer"),
        "SR" => gettext("Side Right"),
        "RL" => gettext("Rear Left"),
        "RC" => gettext("Rear Centre"),
        _ => gettext("Rear Right"),
    }
}

struct Endpoint {
    kind: &'static Kind,
    group: adw::PreferencesGroup,
    device: adw::ComboRow,
    profile: adw::ComboRow,
    volume: gtk::Scale,
    level: gtk::LevelBar,
    mute: gtk::ToggleButton,
    devices: RefCell<Vec<(String, String)>>,
    profiles: RefCell<Vec<i32>>,
    moved: Cell<Option<Instant>>,
    apps: Apps,
}

struct Apps {
    group: adw::PreferencesGroup,
    list: gtk::ListBox,
    rows: RefCell<Vec<App>>,
}

struct App {
    id: u32,
    volume: gtk::Scale,
    mute: gtk::ToggleButton,
    target: gio::SimpleAction,
    devices: gio::Menu,
    moved: Rc<Cell<Option<Instant>>>,
}

struct Sound {
    page: gtk::Widget,
    proxy: RefCell<Option<gio::DBusProxy>>,
    output: Endpoint,
    input: Endpoint,
    balance_row: adw::ActionRow,
    balance: gtk::Scale,
    balance_moved: Cell<Option<Instant>>,
    test_row: adw::ActionRow,
    channels: RefCell<Vec<String>>,
    top: Cell<f64>,
    showing: Cell<bool>,
    preview: RefCell<Option<glib::SourceId>>,
}

pub fn page() -> gtk::Widget {
    let builder = builder("sound");
    let endpoint = |kind, prefix: &str, apps: &str| Endpoint {
        kind,
        group: object(&builder, &format!("{prefix}_group")),
        device: object(&builder, &format!("{prefix}_device")),
        profile: object(&builder, &format!("{prefix}_profile")),
        volume: object(&builder, &format!("{prefix}_volume")),
        level: level(&builder, &format!("{prefix}_level")),
        mute: object(&builder, &format!("{prefix}_mute")),
        devices: RefCell::default(),
        profiles: RefCell::default(),
        moved: Cell::new(None),
        apps: Apps {
            group: object(&builder, &format!("{apps}_group")),
            list: object(&builder, apps),
            rows: RefCell::default(),
        },
    };
    let balance: gtk::Scale = object(&builder, "balance");
    balance.add_mark(0.0, gtk::PositionType::Bottom, None);
    let sound = Rc::new(Sound {
        page: object(&builder, "page"),
        proxy: RefCell::default(),
        output: endpoint(&OUTPUT, "output", "apps"),
        input: endpoint(&INPUT, "input", "recording_apps"),
        balance_row: object(&builder, "balance_row"),
        balance,
        balance_moved: Cell::new(None),
        test_row: object(&builder, "test_row"),
        channels: RefCell::default(),
        top: Cell::new(1.0),
        showing: Cell::new(false),
        preview: RefCell::default(),
    });
    for endpoint in [&sound.output, &sound.input] {
        sound.connect(endpoint);
    }
    sound.connect_balance();
    let weak = Rc::downgrade(&sound);
    object::<gtk::Button>(&builder, "test").connect_clicked(move |_| {
        if let Some(sound) = weak.upgrade() {
            sound.test_speakers();
        }
    });
    sound.watch_levels_while_seen();
    let louder: adw::SwitchRow = object(&builder, "louder");
    if let Some(settings) = installed_settings("org.meridian.sound") {
        settings
            .bind(
                "volume-step",
                &object::<adw::SpinRow>(&builder, "volume_step"),
                "value",
            )
            .build();
        settings.bind("louder", &louder, "active").build();
        let weak = Rc::downgrade(&sound);
        louder.connect_active_notify(move |louder| {
            if let Some(sound) = weak.upgrade() {
                sound.set_top(louder.is_active());
            }
        });
        sound.set_top(louder.is_active());
    } else {
        object::<gtk::Widget>(&builder, "keys_group").set_visible(false);
        louder.set_visible(false);
    }
    sound.bind_alerts(&builder);
    sound.connect_daemon();
    let page = sound.page.clone();
    // The page's state lives as long as the page, which is as long as
    // Settings runs.
    page.connect_destroy(move |_| {
        let _ = &sound;
    });
    page
}

impl Sound {
    fn bind_alerts(self: &Rc<Self>, builder: &gtk::Builder) {
        let rows = [
            ("org.gnome.desktop.sound", "event-sounds", "event_sounds"),
            ("org.gnome.desktop.wm.preferences", "audible-bell", "bell"),
        ];
        let mut any = false;
        for (schema, key, id) in rows {
            let row: adw::SwitchRow = object(builder, id);
            match installed_settings(schema) {
                Some(settings) => {
                    settings.bind(key, &row, "active").build();
                    any = true;
                }
                None => row.set_visible(false),
            }
        }
        object::<gtk::Widget>(builder, "alerts_group").set_visible(any);
        let theme: adw::ComboRow = object(builder, "sound_theme");
        let volume_row: adw::ActionRow = object(builder, "alert_volume_row");
        match installed_settings("org.gnome.desktop.sound") {
            Some(settings) => {
                let found = themes::sound_themes(&themes::folders("sounds"));
                let labels = theme
                    .model()
                    .and_downcast::<gtk::StringList>()
                    .expect("a combo row of strings");
                for Theme { name, .. } in &found {
                    labels.append(name);
                }
                let values = found.iter().map(|Theme { id, .. }| id.to_variant());
                bind_choices(&theme, &settings, "theme-name", values.collect(), None);
                for row in [theme.upcast_ref::<gtk::Widget>(), volume_row.upcast_ref()] {
                    settings
                        .bind("event-sounds", row, "sensitive")
                        .get_only()
                        .build();
                }
                let weak = Rc::downgrade(self);
                settings.connect_changed(Some("theme-name"), move |_, _| {
                    if let Some(sound) = weak.upgrade() {
                        sound.preview();
                    }
                });
            }
            None => theme.set_visible(false),
        }
        match installed_settings("org.meridian.sound") {
            Some(settings) => {
                let volume: gtk::Scale = object(builder, "alert_volume");
                settings
                    .bind("alert-volume", &volume.adjustment(), "value")
                    .build();
                // Moved by the user, not by the setting shown.
                let weak = Rc::downgrade(self);
                volume.connect_change_value(move |_, _, _| {
                    if let Some(sound) = weak.upgrade() {
                        sound.preview();
                    }
                    glib::Propagation::Proceed
                });
            }
            None => volume_row.set_visible(false),
        }
    }

    fn preview(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let waiting = glib::timeout_add_local_once(PREVIEW_AFTER, move || {
            if let Some(sound) = weak.upgrade() {
                sound.preview.replace(None);
                sound.call("Play", (PREVIEW_SOUND,).to_variant());
            }
        });
        if let Some(earlier) = self.preview.replace(Some(waiting)) {
            earlier.remove();
        }
    }

    fn connect(self: &Rc<Self>, endpoint: &Endpoint) {
        let kind = endpoint.kind;
        let weak = Rc::downgrade(self);
        endpoint.device.connect_selected_notify(move |row| {
            let Some(sound) = weak.upgrade() else {
                return;
            };
            if sound.showing.get() {
                return;
            }
            let endpoint = sound.endpoint(kind);
            let name = usize::try_from(row.selected()).ok().and_then(|index| {
                let devices = endpoint.devices.borrow();
                devices.get(index).map(|(name, _)| name.clone())
            });
            if let Some(name) = name {
                sound.call(kind.set_default, (name,).to_variant());
            }
        });
        let weak = Rc::downgrade(self);
        endpoint.profile.connect_selected_notify(move |row| {
            let Some(sound) = weak.upgrade() else {
                return;
            };
            if sound.showing.get() {
                return;
            }
            let index = usize::try_from(row.selected())
                .ok()
                .and_then(|index| sound.endpoint(kind).profiles.borrow().get(index).copied());
            if let Some(index) = index {
                sound.call(kind.set_profile, (index,).to_variant());
            }
        });
        let weak = Rc::downgrade(self);
        endpoint.volume.connect_value_changed(move |scale| {
            if let Some(sound) = weak.upgrade()
                && !sound.showing.get()
            {
                sound.endpoint(kind).moved.set(Some(Instant::now()));
                sound.call(kind.set_volume, (scale.value(),).to_variant());
            }
        });
        let weak = Rc::downgrade(self);
        endpoint.mute.connect_toggled(move |mute| {
            if let Some(sound) = weak.upgrade()
                && !sound.showing.get()
            {
                sound.call(kind.set_muted, (mute.is_active(),).to_variant());
            }
        });
    }

    fn connect_daemon(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(proxy) = gio::DBusProxy::for_bus_future(
                gio::BusType::Session,
                gio::DBusProxyFlags::NONE,
                None,
                DAEMON,
                AUDIO_PATH,
                AUDIO,
            )
            .await
            else {
                return;
            };
            let Some(sound) = weak.upgrade() else {
                return;
            };
            sound.proxy.replace(Some(proxy.clone()));
            let weak = Rc::downgrade(&sound);
            proxy.connect_local("g-signal", false, move |values| {
                if let Some(sound) = weak.upgrade()
                    && values[2].get::<String>().as_deref() == Ok("Levels")
                    && let Ok(levels) = values[3].get::<glib::Variant>()
                    && let Some((output, input)) = levels.get::<(f64, f64)>()
                {
                    show_level(&sound.output, output);
                    show_level(&sound.input, input);
                }
                None
            });
            // A daemon started again has forgotten who watched.
            let weak = Rc::downgrade(&sound);
            proxy.connect_notify_local(Some("g-name-owner"), move |proxy, _| {
                if let Some(sound) = weak.upgrade()
                    && proxy.name_owner().is_some()
                    && sound.page.is_mapped()
                {
                    sound.call("WatchLevels", ().to_variant());
                }
            });
            if sound.page.is_mapped() {
                sound.call("WatchLevels", ().to_variant());
            }
            let weak = Rc::downgrade(&sound);
            follow(&proxy, move |proxy| {
                if let Some(sound) = weak.upgrade() {
                    sound.show(proxy);
                }
            });
        });
    }

    fn watch_levels_while_seen(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.page.connect_map(move |_| {
            if let Some(sound) = weak.upgrade() {
                sound.call("WatchLevels", ().to_variant());
            }
        });
        let weak = Rc::downgrade(self);
        self.page.connect_unmap(move |_| {
            if let Some(sound) = weak.upgrade() {
                sound.call("UnwatchLevels", ().to_variant());
                for endpoint in [&sound.output, &sound.input] {
                    endpoint.level.set_value(0.0);
                }
            }
        });
    }

    fn connect_balance(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.balance.connect_value_changed(move |scale| {
            if let Some(sound) = weak.upgrade()
                && !sound.showing.get()
            {
                sound.balance_moved.set(Some(Instant::now()));
                sound.call("SetBalance", (scale.value(),).to_variant());
            }
        });
    }

    fn test_speakers(self: &Rc<Self>) {
        let grid = gtk::Grid::builder()
            .row_spacing(12)
            .column_spacing(12)
            .column_homogeneous(true)
            .row_homogeneous(true)
            .margin_top(12)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .build();
        let channels = self.channels.borrow();
        for &(speaker, column, row) in &SPEAKERS {
            if !channels.iter().any(|channel| channel == speaker) {
                continue;
            }
            let button = gtk::Button::builder()
                .label(speaker_name(speaker))
                .css_classes(["pill"])
                .build();
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(sound) = weak.upgrade() {
                    sound.call("TestChannel", (speaker,).to_variant());
                }
            });
            grid.attach(&button, column, row, 1, 1);
        }
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&grid));
        adw::Dialog::builder()
            .title(gettext("Test Speakers"))
            .child(&view)
            .build()
            .present(Some(&self.page));
    }

    fn endpoint(&self, kind: &Kind) -> &Endpoint {
        if std::ptr::eq(kind, &OUTPUT) {
            &self.output
        } else {
            &self.input
        }
    }

    fn set_top(&self, louder: bool) {
        let top = if louder { LOUDER } else { 1.0 };
        self.top.set(top);
        self.showing.set(true);
        self.output.volume.adjustment().set_upper(top);
        for endpoint in [&self.output, &self.input] {
            for app in endpoint.apps.rows.borrow().iter() {
                app.volume.adjustment().set_upper(top);
            }
        }
        self.showing.set(false);
    }

    fn show(self: &Rc<Self>, proxy: &gio::DBusProxy) {
        let there = proxy.name_owner().is_some();
        self.showing.set(true);
        for endpoint in [&self.output, &self.input] {
            show_endpoint(endpoint, proxy, there);
        }
        let channels: Vec<String> = cached(proxy, "Channels").unwrap_or_default();
        let sided = |sides: [&str; 3]| channels.iter().any(|channel| sides.contains(&&**channel));
        self.balance_row
            .set_visible(sided(["FL", "SL", "RL"]) && sided(["FR", "SR", "RR"]));
        if !held(&self.balance_moved) {
            self.balance
                .set_value(cached(proxy, "Balance").unwrap_or(0.0));
        }
        self.test_row.set_visible(
            channels
                .iter()
                .any(|channel| SPEAKERS.iter().any(|(speaker, ..)| speaker == channel)),
        );
        self.channels.replace(channels);
        self.showing.set(false);
        for endpoint in [&self.output, &self.input] {
            let playing: Vec<Playing> = cached(proxy, endpoint.kind.streams).unwrap_or_default();
            self.show_apps(endpoint, if there { &playing } else { &[] });
        }
    }

    fn show_apps(self: &Rc<Self>, endpoint: &Endpoint, playing: &[Playing]) {
        let apps = &endpoint.apps;
        let same = {
            let rows = apps.rows.borrow();
            rows.len() == playing.len()
                && rows
                    .iter()
                    .zip(playing)
                    .all(|(app, (id, ..))| app.id == *id)
        };
        if !same {
            apps.list.remove_all();
            let rows = playing
                .iter()
                .map(|(id, name, icon, ..)| self.app_row(endpoint, *id, name, icon))
                .collect();
            apps.rows.replace(rows);
        }
        self.showing.set(true);
        for (app, (_, _, _, _, volume, muted, target)) in apps.rows.borrow().iter().zip(playing) {
            if !held(&app.moved) {
                app.volume.set_value(*volume);
            }
            app.mute.set_active(*muted);
            fill_devices(&app.devices, &endpoint.devices.borrow());
            app.target.set_state(&target.to_variant());
        }
        self.showing.set(false);
        apps.group.set_visible(!playing.is_empty());
    }

    fn app_row(self: &Rc<Self>, endpoint: &Endpoint, id: u32, name: &str, icon: &str) -> App {
        let volume = gtk::Scale::builder()
            .adjustment(&gtk::Adjustment::new(
                0.0,
                0.0,
                if std::ptr::eq(endpoint.kind, &OUTPUT) {
                    self.top.get()
                } else {
                    1.0
                },
                0.05,
                0.1,
                0.0,
            ))
            .draw_value(false)
            .width_request(240)
            .valign(gtk::Align::Center)
            .build();
        let mute = gtk::ToggleButton::builder()
            .icon_name(endpoint.mute.icon_name().unwrap_or_default())
            .tooltip_text(gettext("Mute"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let target = gio::SimpleAction::new_stateful(
            "target",
            Some(glib::VariantTy::STRING),
            &"".to_variant(),
        );
        let weak = Rc::downgrade(self);
        target.connect_activate(move |action, chosen| {
            let Some(chosen) = chosen.and_then(glib::Variant::str) else {
                return;
            };
            action.set_state(&chosen.to_variant());
            if let Some(sound) = weak.upgrade() {
                sound.call("SetStreamTarget", (id, chosen).to_variant());
            }
        });
        let actions = gio::SimpleActionGroup::new();
        actions.add_action(&target);
        let devices = gio::Menu::new();
        let device = gtk::MenuButton::builder()
            .icon_name(if std::ptr::eq(endpoint.kind, &OUTPUT) {
                "audio-speakers-symbolic"
            } else {
                "audio-input-microphone-symbolic"
            })
            .tooltip_text(if std::ptr::eq(endpoint.kind, &OUTPUT) {
                gettext("Output")
            } else {
                gettext("Input")
            })
            .menu_model(&devices)
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        device.insert_action_group("app-sound", Some(&actions));
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(name))
            .build();
        let image = gtk::Image::builder().pixel_size(24).build();
        if icon.is_empty() {
            image.set_icon_name(Some("audio-x-generic-symbolic"));
        } else {
            image.set_icon_name(Some(icon));
        }
        row.add_prefix(&image);
        row.add_suffix(&volume);
        row.add_suffix(&mute);
        row.add_suffix(&device);
        endpoint.apps.list.append(&row);
        let moved = Rc::new(Cell::new(None));
        let (weak, held) = (Rc::downgrade(self), Rc::clone(&moved));
        volume.connect_value_changed(move |scale| {
            if let Some(sound) = weak.upgrade()
                && !sound.showing.get()
            {
                held.set(Some(Instant::now()));
                sound.call("SetStreamVolume", (id, scale.value()).to_variant());
            }
        });
        let weak = Rc::downgrade(self);
        mute.connect_toggled(move |mute| {
            if let Some(sound) = weak.upgrade()
                && !sound.showing.get()
            {
                sound.call("SetStreamMuted", (id, mute.is_active()).to_variant());
            }
        });
        App {
            id,
            volume,
            mute,
            target,
            devices,
            moved,
        }
    }

    fn call(&self, method: &'static str, parameters: glib::Variant) {
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        glib::spawn_future_local(async move {
            if let Err(error) = proxy
                .call_future(method, Some(&parameters), gio::DBusCallFlags::NONE, -1)
                .await
            {
                tracing::warn!("{method} failed: {error}");
            }
        });
    }
}

fn show_endpoint(endpoint: &Endpoint, proxy: &gio::DBusProxy, there: bool) {
    let kind = endpoint.kind;
    endpoint
        .group
        .set_visible(there && cached::<bool>(proxy, kind.there).unwrap_or(false));
    let devices: Vec<(String, String)> = cached(proxy, kind.list).unwrap_or_default();
    if *endpoint.devices.borrow() != devices {
        let descriptions: Vec<&str> = devices
            .iter()
            .map(|(_, description)| description.as_str())
            .collect();
        endpoint
            .device
            .set_model(Some(&gtk::StringList::new(&descriptions)));
        endpoint.devices.replace(devices);
    }
    let default: String = cached(proxy, kind.default).unwrap_or_default();
    let index = endpoint
        .devices
        .borrow()
        .iter()
        .position(|(name, _)| *name == default);
    endpoint.device.set_selected(position(index));
    let profiles: Vec<(i32, String)> = cached(proxy, kind.profiles).unwrap_or_default();
    let indices: Vec<i32> = profiles.iter().map(|(index, _)| *index).collect();
    if *endpoint.profiles.borrow() != indices {
        let descriptions: Vec<&str> = profiles
            .iter()
            .map(|(_, description)| description.as_str())
            .collect();
        endpoint
            .profile
            .set_model(Some(&gtk::StringList::new(&descriptions)));
        endpoint.profiles.replace(indices);
    }
    let current: i32 = cached(proxy, kind.profile).unwrap_or(-1);
    let index = endpoint
        .profiles
        .borrow()
        .iter()
        .position(|index| *index == current);
    endpoint.profile.set_selected(position(index));
    endpoint.profile.set_visible(profiles.len() > 1);
    if !held(&endpoint.moved) {
        endpoint
            .volume
            .set_value(cached(proxy, kind.volume).unwrap_or(0.0));
    }
    endpoint
        .mute
        .set_active(cached(proxy, kind.muted).unwrap_or(false));
}

fn show_level(endpoint: &Endpoint, level: f64) {
    let shown = endpoint.level.value() * LEVEL_KEPT;
    endpoint.level.set_value(level.clamp(0.0, 1.0).max(shown));
}

fn position(index: Option<usize>) -> u32 {
    index
        .and_then(|index| u32::try_from(index).ok())
        .unwrap_or(gtk::INVALID_LIST_POSITION)
}

fn fill_devices(menu: &gio::Menu, devices: &[(String, String)]) {
    let wanted: Vec<(String, &str)> = std::iter::once((gettext("Default"), ""))
        .chain(
            devices
                .iter()
                .map(|(name, description)| (description.clone(), name.as_str())),
        )
        .collect();
    let listed: Vec<String> = (0..menu.n_items())
        .filter_map(|index| {
            menu.item_attribute_value(index, "label", None)?
                .get::<String>()
        })
        .collect();
    if wanted.iter().map(|(label, _)| label).eq(&listed) {
        return;
    }
    menu.remove_all();
    for (label, name) in wanted {
        let item = gio::MenuItem::new(Some(&label), None);
        item.set_action_and_target_value(Some("app-sound.target"), Some(&name.to_variant()));
        menu.append_item(&item);
    }
}

fn level(builder: &gtk::Builder, id: &str) -> gtk::LevelBar {
    let level: gtk::LevelBar = object(builder, id);
    // One color all along, as the slider over it has.
    for offset in [
        gtk::LEVEL_BAR_OFFSET_LOW,
        gtk::LEVEL_BAR_OFFSET_HIGH,
        gtk::LEVEL_BAR_OFFSET_FULL,
    ] {
        level.remove_offset_value(Some(offset));
    }
    level
}

fn held(moved: &Cell<Option<Instant>>) -> bool {
    moved.get().is_some_and(|moved| moved.elapsed() < HELD)
}

fn cached<T: glib::variant::FromVariant>(proxy: &gio::DBusProxy, name: &str) -> Option<T> {
    proxy.cached_property(name)?.get()
}

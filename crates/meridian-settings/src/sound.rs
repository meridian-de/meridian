//! Sound: the outputs and inputs, the default ones' volumes and the apps
//! playing, each at its own volume, from meridian-daemon; whether alerts and
//! apps' bells are heard, the theme alerts come from and how loud they are;
//! and how far the volume keys turn the volume.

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

type Playing = (u32, String, String, f64, bool, String);

struct Kind {
    there: &'static str,
    list: &'static str,
    default: &'static str,
    volume: &'static str,
    muted: &'static str,
    set_default: &'static str,
    set_volume: &'static str,
    set_muted: &'static str,
}

const OUTPUT: Kind = Kind {
    there: "Available",
    list: "Outputs",
    default: "DefaultOutput",
    volume: "Volume",
    muted: "Muted",
    set_default: "SetDefaultOutput",
    set_volume: "SetVolume",
    set_muted: "SetMuted",
};

const INPUT: Kind = Kind {
    there: "HasInput",
    list: "Inputs",
    default: "DefaultInput",
    volume: "InputVolume",
    muted: "InputMuted",
    set_default: "SetDefaultInput",
    set_volume: "SetInputVolume",
    set_muted: "SetInputMuted",
};

struct Endpoint {
    kind: &'static Kind,
    group: adw::PreferencesGroup,
    device: adw::ComboRow,
    volume: gtk::Scale,
    mute: gtk::ToggleButton,
    names: RefCell<Vec<String>>,
    moved: Cell<Option<Instant>>,
}

struct App {
    id: u32,
    volume: gtk::Scale,
    mute: gtk::ToggleButton,
    moved: Rc<Cell<Option<Instant>>>,
}

struct Sound {
    proxy: RefCell<Option<gio::DBusProxy>>,
    output: Endpoint,
    input: Endpoint,
    apps_group: adw::PreferencesGroup,
    apps: gtk::ListBox,
    app_rows: RefCell<Vec<App>>,
    top: Cell<f64>,
    showing: Cell<bool>,
    preview: RefCell<Option<glib::SourceId>>,
}

pub fn page() -> gtk::Widget {
    let builder = builder("sound");
    let endpoint = |kind, prefix: &str| Endpoint {
        kind,
        group: object(&builder, &format!("{prefix}_group")),
        device: object(&builder, &format!("{prefix}_device")),
        volume: object(&builder, &format!("{prefix}_volume")),
        mute: object(&builder, &format!("{prefix}_mute")),
        names: RefCell::default(),
        moved: Cell::new(None),
    };
    let sound = Rc::new(Sound {
        proxy: RefCell::default(),
        output: endpoint(&OUTPUT, "output"),
        input: endpoint(&INPUT, "input"),
        apps_group: object(&builder, "apps_group"),
        apps: object(&builder, "apps"),
        app_rows: RefCell::default(),
        top: Cell::new(1.0),
        showing: Cell::new(false),
        preview: RefCell::default(),
    });
    for endpoint in [&sound.output, &sound.input] {
        sound.connect(endpoint);
    }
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
    let weak = Rc::downgrade(&sound);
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
        follow(&proxy, move |proxy| {
            if let Some(sound) = weak.upgrade() {
                sound.show(proxy);
            }
        });
    });
    let page: gtk::Widget = object(&builder, "page");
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
            let name = usize::try_from(row.selected())
                .ok()
                .and_then(|index| endpoint.names.borrow().get(index).cloned());
            if let Some(name) = name {
                sound.call(kind.set_default, (name,).to_variant());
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
        for app in self.app_rows.borrow().iter() {
            app.volume.adjustment().set_upper(top);
        }
        self.showing.set(false);
    }

    fn show(self: &Rc<Self>, proxy: &gio::DBusProxy) {
        let there = proxy.name_owner().is_some();
        self.showing.set(true);
        for endpoint in [&self.output, &self.input] {
            show_endpoint(endpoint, proxy, there);
        }
        self.showing.set(false);
        let playing: Vec<Playing> = cached(proxy, "Streams").unwrap_or_default();
        self.show_apps(if there { &playing } else { &[] });
    }

    fn show_apps(self: &Rc<Self>, playing: &[Playing]) {
        let same = {
            let rows = self.app_rows.borrow();
            rows.len() == playing.len()
                && rows
                    .iter()
                    .zip(playing)
                    .all(|(app, (id, ..))| app.id == *id)
        };
        if !same {
            self.apps.remove_all();
            let rows = playing
                .iter()
                .map(|(id, name, icon, ..)| self.app_row(*id, name, icon))
                .collect();
            self.app_rows.replace(rows);
        }
        self.showing.set(true);
        for (app, (_, _, _, volume, muted, _)) in self.app_rows.borrow().iter().zip(playing) {
            if !held(&app.moved) {
                app.volume.set_value(*volume);
            }
            app.mute.set_active(*muted);
        }
        self.showing.set(false);
        self.apps_group.set_visible(!playing.is_empty());
    }

    fn app_row(self: &Rc<Self>, id: u32, name: &str, icon: &str) -> App {
        let volume = gtk::Scale::builder()
            .adjustment(&gtk::Adjustment::new(
                0.0,
                0.0,
                self.top.get(),
                0.05,
                0.1,
                0.0,
            ))
            .draw_value(false)
            .width_request(280)
            .valign(gtk::Align::Center)
            .build();
        let mute = gtk::ToggleButton::builder()
            .icon_name("audio-volume-muted-symbolic")
            .tooltip_text(gettext("Mute"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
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
        self.apps.append(&row);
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
    let names: Vec<String> = devices.iter().map(|(name, _)| name.clone()).collect();
    if *endpoint.names.borrow() != names {
        let descriptions: Vec<&str> = devices
            .iter()
            .map(|(_, description)| description.as_str())
            .collect();
        endpoint
            .device
            .set_model(Some(&gtk::StringList::new(&descriptions)));
        endpoint.names.replace(names);
    }
    let default: String = cached(proxy, kind.default).unwrap_or_default();
    let index = endpoint
        .names
        .borrow()
        .iter()
        .position(|name| *name == default);
    endpoint.device.set_selected(
        index
            .and_then(|index| u32::try_from(index).ok())
            .unwrap_or(gtk::INVALID_LIST_POSITION),
    );
    if !held(&endpoint.moved) {
        endpoint
            .volume
            .set_value(cached(proxy, kind.volume).unwrap_or(0.0));
    }
    endpoint
        .mute
        .set_active(cached(proxy, kind.muted).unwrap_or(false));
}

fn held(moved: &Cell<Option<Instant>>) -> bool {
    moved.get().is_some_and(|moved| moved.elapsed() < HELD)
}

fn cached<T: glib::variant::FromVariant>(proxy: &gio::DBusProxy, name: &str) -> Option<T> {
    proxy.cached_property(name)?.get()
}

//! The applets on the panel and in the dock: the panel's layout of every
//! display, or of one with a layout of its own, in its three lanes, and the
//! dock's in one; applets added, taken off and dragged from place to place.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

use adw::prelude::*;
use gtk::gdk;
use meridian_applets::{
    EVERY_DISPLAY, Lane, Place, Placement,
    program::{self, Found},
    settings::{self as applet_settings, Kind as SettingKind, Setting},
    sources,
};
use meridian_i18n::{gettext, gettext_f};
use meridian_motion::{Spring, Sprung, travelling};

use crate::{
    applet_sources::show_error,
    date_time,
    rows::{bind_choices, installed_settings, object, row_button},
};

pub struct Lanes {
    panel: gio::Settings,
    groups: [adw::PreferencesGroup; 3],
    display: adw::ComboRow,
    display_group: adw::PreferencesGroup,
    own_layout: adw::SwitchRow,
    connectors: RefCell<Vec<String>>,
    shuffle: Rc<Shuffle>,
}

impl Lanes {
    pub fn new(builder: &gtk::Builder, panel: &gio::Settings) -> Rc<Self> {
        let lanes = Rc::new(Self {
            panel: panel.clone(),
            groups: ["lane_start", "lane_center", "lane_end"].map(|id| object(builder, id)),
            display: object(builder, "applets_display"),
            display_group: object(builder, "applets_display_group"),
            own_layout: object(builder, "own_layout"),
            connectors: RefCell::default(),
            shuffle: Rc::default(),
        });
        for (lane, id) in Lane::ALL
            .into_iter()
            .zip(["add_start", "add_center", "add_end"])
        {
            let weak = Rc::downgrade(&lanes);
            object::<gtk::Button>(builder, id).connect_clicked(move |button| {
                if let Some(lanes) = weak.upgrade() {
                    lanes.pick(lane, button.upcast_ref());
                }
            });
        }
        let weak = Rc::downgrade(&lanes);
        object::<gtk::Button>(builder, "reset_applets").connect_clicked(move |button| {
            let (weak, button) = (weak.clone(), button.clone());
            glib::spawn_future_local(async move {
                if ask_to_reset(button.upcast_ref()).await
                    && let Some(lanes) = weak.upgrade()
                {
                    lanes.change(|placements| *placements = meridian_applets::default_layout());
                }
            });
        });
        lanes.accept_drops();
        let weak = Rc::downgrade(&lanes);
        show_found(move || {
            if let Some(lanes) = weak.upgrade() {
                lanes.show();
            }
        });
        glib::spawn_future_local(look_for_programs());
        Watch::while_shown(lanes.groups[0].upcast_ref());
        lanes.list_displays();
        if let Some(display) = gdk::Display::default() {
            let weak = Rc::downgrade(&lanes);
            display.monitors().connect_items_changed(move |_, _, _, _| {
                if let Some(lanes) = weak.upgrade() {
                    lanes.list_displays();
                }
            });
        }
        let weak = Rc::downgrade(&lanes);
        lanes.display.connect_selected_notify(move |_| {
            if let Some(lanes) = weak.upgrade() {
                lanes.show();
            }
        });
        let weak = Rc::downgrade(&lanes);
        lanes.own_layout.connect_active_notify(move |switch| {
            if let Some(lanes) = weak.upgrade() {
                lanes.keep_own_layout(switch.is_active());
            }
        });
        let weak = Rc::downgrade(&lanes);
        panel.connect_changed(Some(meridian_applets::LAYOUTS), move |_, _| {
            if let Some(lanes) = weak.upgrade() {
                lanes.show();
            }
        });
        lanes.show();
        lanes
    }

    fn list_displays(&self) {
        let monitors: Vec<gdk::Monitor> = gdk::Display::default()
            .map(|display| display.monitors())
            .into_iter()
            .flat_map(|monitors| {
                monitors
                    .iter::<gdk::Monitor>()
                    .flatten()
                    .collect::<Vec<_>>()
            })
            .collect();
        let shown = self.connector();
        let names = gtk::StringList::new(&[&gettext("All Displays")]);
        let mut connectors = Vec::new();
        for monitor in &monitors {
            let Some(connector) = monitor.connector() else {
                continue;
            };
            let description = monitor.description().unwrap_or_else(|| connector.clone());
            names.append(&format!("{description} ({connector})"));
            connectors.push(connector.to_string());
        }
        let selected = connectors
            .iter()
            .position(|connector| *connector == shown)
            .map_or(0, |index| index + 1);
        self.connectors.replace(connectors);
        self.display.set_model(Some(&names));
        self.display
            .set_selected(u32::try_from(selected).unwrap_or(0));
        self.display_group.set_visible(monitors.len() > 1);
    }

    fn connector(&self) -> String {
        let selected = self.display.selected() as usize;
        selected
            .checked_sub(1)
            .and_then(|index| self.connectors.borrow().get(index).cloned())
            .unwrap_or_default()
    }

    fn has_own_layout(&self, connector: &str) -> bool {
        meridian_applets::layouts_from(&self.panel.value(meridian_applets::LAYOUTS))
            .contains_key(connector)
    }

    fn layout(&self) -> (String, Vec<Placement>) {
        let connector = self.connector();
        let kept = if self.has_own_layout(&connector) {
            connector
        } else {
            EVERY_DISPLAY.to_owned()
        };
        let placements = meridian_applets::layout(&self.panel, &kept);
        (kept, placements)
    }

    fn keep_own_layout(&self, own: bool) {
        let connector = self.connector();
        if connector.is_empty() || own == self.has_own_layout(&connector) {
            return;
        }
        let mut layouts =
            meridian_applets::layouts_from(&self.panel.value(meridian_applets::LAYOUTS));
        if own {
            let every = layouts.get(EVERY_DISPLAY).cloned().unwrap_or_default();
            layouts.insert(connector, every);
        } else {
            layouts.remove(&connector);
        }
        if let Err(error) = self.panel.set_value(
            meridian_applets::LAYOUTS,
            &meridian_applets::layouts_to(&layouts),
        ) {
            tracing::warn!("keeping the panel layouts: {error}");
        }
    }

    fn show(self: &Rc<Self>) {
        let connector = self.connector();
        let own = self.has_own_layout(&connector);
        self.own_layout.set_visible(!connector.is_empty());
        self.own_layout.set_active(own);
        let editable = connector.is_empty() || own;
        for row in self.shuffle.rows.take() {
            if let Some(group) = self.group_of(&row) {
                group.remove(&row);
            }
        }
        let (_, placements) = self.layout();
        let mut rows = Vec::new();
        for placement in placements {
            let row = self.row(&placement, editable);
            self.groups[placement.lane.index()].add(&row);
            rows.push(row);
        }
        for group in &self.groups {
            group.set_sensitive(editable);
        }
        self.shuffle.take_rows(rows);
    }

    fn group_of(&self, row: &adw::ActionRow) -> Option<&adw::PreferencesGroup> {
        self.groups.iter().find(|group| row.is_ancestor(*group))
    }

    fn row(self: &Rc<Self>, placement: &Placement, editable: bool) -> adw::ActionRow {
        let (weak, instance) = (Rc::downgrade(self), placement.instance.clone());
        applet_row(
            &placement.instance,
            editable.then_some(&self.shuffle),
            move || {
                if let Some(lanes) = weak.upgrade() {
                    lanes.change(|placements| placements.retain(|kept| kept.instance != instance));
                }
            },
        )
    }

    fn change(&self, change: impl FnOnce(&mut Vec<Placement>)) {
        let (kept, mut placements) = self.layout();
        change(&mut placements);
        meridian_applets::set_layout(&self.panel, &kept, placements);
    }

    fn accept_drops(self: &Rc<Self>) {
        let Some(area) = self.groups[0].parent() else {
            return;
        };
        let weak = Rc::downgrade(self);
        accept_drops(
            &area,
            &self.groups,
            &self.shuffle,
            move |lane, instance, before| {
                let (Some(lanes), Some(&lane)) = (weak.upgrade(), Lane::ALL.get(lane)) else {
                    return;
                };
                lanes.change(|placements| {
                    let Some(at) = placements.iter().position(|kept| kept.instance == instance)
                    else {
                        return;
                    };
                    let mut moved = placements.remove(at);
                    moved.lane = lane;
                    let to = before
                        .and_then(|before| {
                            placements.iter().position(|kept| kept.instance == before)
                        })
                        .or_else(|| {
                            placements
                                .iter()
                                .rposition(|kept| kept.lane == lane)
                                .map(|last| last + 1)
                        })
                        .unwrap_or(placements.len());
                    placements.insert(to, moved);
                });
                // Dropped where it was, the layout does not change.
                lanes.show();
            },
        );
    }

    fn pick(self: &Rc<Self>, lane: Lane, parent: &gtk::Widget) {
        let (_, placements) = self.layout();
        let placed: Vec<String> = placements
            .iter()
            .map(|kept| kept.kind().to_owned())
            .collect();
        let weak = Rc::downgrade(self);
        pick(parent, Place::Panel, &placed, move |kind| {
            if let Some(lanes) = weak.upgrade() {
                lanes.change(|placements| {
                    let instance = meridian_applets::new_instance(
                        kind,
                        placements.iter().map(|kept| kept.instance.as_str()),
                    );
                    let at = placements
                        .iter()
                        .rposition(|kept| kept.lane == lane)
                        .map_or(placements.len(), |last| last + 1);
                    placements.insert(at, Placement::new(lane, &instance));
                });
            }
        });
    }
}

/// Everything on the dock, in one group.
pub struct DockApplets {
    dock: gio::Settings,
    group: adw::PreferencesGroup,
    shuffle: Rc<Shuffle>,
}

impl DockApplets {
    pub fn new(builder: &gtk::Builder, dock: &gio::Settings) -> Rc<Self> {
        let applets = Rc::new(Self {
            dock: dock.clone(),
            group: object(builder, "applets_group"),
            shuffle: Rc::default(),
        });
        let weak = Rc::downgrade(&applets);
        object::<gtk::Button>(builder, "add_dock_applet").connect_clicked(move |button| {
            if let Some(applets) = weak.upgrade() {
                let weak = Rc::downgrade(&applets);
                let kinds: Vec<String> = applets
                    .placed()
                    .iter()
                    .map(|instance| meridian_applets::kind(instance).to_owned())
                    .collect();
                pick(button.upcast_ref(), Place::Dock, &kinds, move |kind| {
                    if let Some(applets) = weak.upgrade() {
                        applets.change(|placed| {
                            let instance = meridian_applets::new_instance(
                                kind,
                                placed.iter().map(String::as_str),
                            );
                            placed.push(instance);
                        });
                    }
                });
            }
        });
        let weak = Rc::downgrade(&applets);
        object::<gtk::Button>(builder, "reset_applets").connect_clicked(move |button| {
            let (weak, button) = (weak.clone(), button.clone());
            glib::spawn_future_local(async move {
                if ask_to_reset(button.upcast_ref()).await
                    && let Some(applets) = weak.upgrade()
                {
                    applets.dock.reset(meridian_applets::DOCK_APPLETS);
                }
            });
        });
        let weak = Rc::downgrade(&applets);
        let groups = [applets.group.clone()];
        accept_drops(
            applets.group.upcast_ref(),
            &groups,
            &applets.shuffle,
            move |_, instance, before| {
                let Some(applets) = weak.upgrade() else {
                    return;
                };
                applets.change(|placed| {
                    placed.retain(|kept| *kept != instance);
                    let to = before
                        .and_then(|before| placed.iter().position(|kept| *kept == before))
                        .unwrap_or(placed.len());
                    placed.insert(to, instance);
                });
                // Dropped where it was, the applets do not change.
                applets.show();
            },
        );
        let weak = Rc::downgrade(&applets);
        show_found(move || {
            if let Some(applets) = weak.upgrade() {
                applets.show();
            }
        });
        glib::spawn_future_local(look_for_programs());
        Watch::while_shown(applets.group.upcast_ref());
        let weak = Rc::downgrade(&applets);
        dock.connect_changed(Some(meridian_applets::DOCK_APPLETS), move |_, _| {
            if let Some(applets) = weak.upgrade() {
                applets.show();
            }
        });
        applets.show();
        applets
    }

    fn placed(&self) -> Vec<String> {
        self.dock
            .strv(meridian_applets::DOCK_APPLETS)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    fn change(&self, change: impl FnOnce(&mut Vec<String>)) {
        let mut placed = self.placed();
        change(&mut placed);
        crate::rows::write(
            &self.dock,
            meridian_applets::DOCK_APPLETS,
            &placed.to_variant(),
        );
    }

    fn show(self: &Rc<Self>) {
        for row in self.shuffle.rows.take() {
            self.group.remove(&row);
        }
        let rows = self
            .placed()
            .into_iter()
            .map(|instance| {
                let (weak, gone) = (Rc::downgrade(self), instance.clone());
                let row = applet_row(&instance, Some(&self.shuffle), move || {
                    if let Some(applets) = weak.upgrade() {
                        applets.change(|placed| placed.retain(|kept| *kept != gone));
                    }
                });
                self.group.add(&row);
                row
            })
            .collect();
        self.shuffle.take_rows(rows);
    }
}

struct Offered {
    id: String,
    name: String,
    description: String,
    icon: String,
    once: bool,
    program: Option<Found>,
    settings: Vec<Setting>,
}

thread_local! {
    static FOUND: RefCell<Vec<Found>> = RefCell::default();
    static SHOW_FOUND: RefCell<Vec<Box<dyn Fn()>>> = RefCell::default();
    static LOOKS: Cell<u64> = const { Cell::new(0) };
}

/// Looks for the programs again, off the main loop, and shows them.
pub async fn look_for_programs() {
    let Some(panel) = installed_settings(meridian_applets::PANEL_SCHEMA) else {
        return;
    };
    let look = LOOKS.get() + 1;
    LOOKS.set(look);
    let found = program::found(&panel).await;
    if LOOKS.get() != look {
        return;
    }
    FOUND.replace(found);
    SHOW_FOUND.with_borrow(|shows| {
        for show in shows {
            show();
        }
    });
}

/// How long the folders programs are put in stay unchanged before they
/// are looked in again: copying an applet in changes them many times.
const SETTLED: std::time::Duration = std::time::Duration::from_millis(300);

#[derive(Default)]
struct Watch {
    monitors: RefCell<Vec<gio::FileMonitor>>,
    settling: RefCell<Option<glib::SourceId>>,
    shown: Cell<bool>,
}

impl Watch {
    fn while_shown(shown: &gtk::Widget) {
        let watch = Rc::new(Self::default());
        {
            let watch = Rc::clone(&watch);
            shown.connect_map(move |_| {
                watch.shown.set(true);
                watch.start();
            });
        }
        shown.connect_unmap(move |_| watch.stop());
    }

    fn start(self: &Rc<Self>) {
        let Some(panel) = installed_settings(meridian_applets::PANEL_SCHEMA) else {
            return;
        };
        let roots: Vec<PathBuf> = std::iter::once(program::local_folder())
            .chain(
                sources::sources(&panel)
                    .into_iter()
                    .filter(|source| source.kind == sources::Kind::Folder)
                    .map(|source| source.folder()),
            )
            .collect();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(folders) = gio::spawn_blocking(move || with_subfolders(roots)).await else {
                return;
            };
            let Some(watch) = weak.upgrade().filter(|watch| watch.shown.get()) else {
                return;
            };
            let monitors = folders
                .iter()
                .filter_map(|folder| {
                    let monitor = gio::File::for_path(folder)
                        .monitor_directory(
                            gio::FileMonitorFlags::WATCH_MOVES,
                            gio::Cancellable::NONE,
                        )
                        .ok()?;
                    let weak = Rc::downgrade(&watch);
                    monitor.connect_changed(move |_, _, _, _| {
                        if let Some(watch) = weak.upgrade() {
                            watch.changed();
                        }
                    });
                    Some(monitor)
                })
                .collect();
            watch.monitors.replace(monitors);
        });
    }

    fn changed(self: &Rc<Self>) {
        if let Some(waiting) = self.settling.take() {
            waiting.remove();
        }
        let weak = Rc::downgrade(self);
        self.settling
            .replace(Some(glib::timeout_add_local_once(SETTLED, move || {
                if let Some(watch) = weak.upgrade() {
                    watch.settling.take();
                    glib::spawn_future_local(look_for_programs());
                    watch.start();
                }
            })));
    }

    fn stop(&self) {
        self.shown.set(false);
        self.monitors.take();
        if let Some(waiting) = self.settling.take() {
            waiting.remove();
        }
    }
}

fn with_subfolders(folders: Vec<PathBuf>) -> Vec<PathBuf> {
    folders
        .into_iter()
        .flat_map(|folder| {
            let inside: Vec<PathBuf> = std::fs::read_dir(&folder)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect();
            std::iter::once(folder).chain(inside)
        })
        .collect()
}

fn show_found(show: impl Fn() + 'static) {
    SHOW_FOUND.with_borrow_mut(|shows| shows.push(Box::new(show)));
}

fn offered(place: Place) -> Vec<Offered> {
    let built_ins = meridian_applets::BUILT_INS
        .iter()
        .filter(|built_in| built_in.places.contains(&place))
        .map(|built_in| Offered {
            id: built_in.id.to_owned(),
            name: built_in.name(),
            description: built_in.description(),
            icon: built_in.icon.to_owned(),
            once: built_in.once,
            program: None,
            settings: applet_settings::built_in(built_in.id),
        });
    let programs = FOUND
        .with_borrow(Clone::clone)
        .into_iter()
        .filter(|found| found.manifest.places.contains(&place))
        .map(|found| Offered {
            id: found.manifest.id.clone(),
            name: found.manifest.name.clone(),
            description: found.manifest.description.clone(),
            icon: found.manifest.icon.clone(),
            once: false,
            settings: found.manifest.settings.clone(),
            program: Some(found),
        });
    built_ins.chain(programs).collect()
}

fn applet_row(
    instance: &str,
    shuffle: Option<&Rc<Shuffle>>,
    remove: impl Fn() + 'static,
) -> adw::ActionRow {
    let kind = meridian_applets::kind(instance);
    let offered = [Place::Panel, Place::Dock]
        .into_iter()
        .flat_map(offered)
        .find(|offered| offered.id == kind);
    let row = adw::ActionRow::builder()
        .use_markup(false)
        .title(offered.as_ref().map_or(kind, |offered| &offered.name))
        .subtitle(offered.as_ref().map_or_else(
            || gettext("Not found"),
            |offered| offered.description.clone(),
        ))
        .build();
    row.set_widget_name(instance);
    if let Some(offered) = &offered {
        row.add_prefix(&gtk::Image::from_icon_name(&offered.icon));
    }
    row.add_prefix(
        &gtk::Image::builder()
            .icon_name("list-drag-handle-symbolic")
            .css_classes(["dim-label"])
            .build(),
    );
    if let Some(offered) = offered.filter(|offered| {
        !offered.settings.is_empty()
            || ["window", "show-apps", "minimized"].contains(&offered.id.as_str())
    }) {
        let button = row_button("emblem-system-symbolic", &gettext("Applet Settings"));
        let instance = instance.to_owned();
        button.connect_clicked(move |button| {
            settings_dialog(button.upcast_ref(), &instance, &offered);
        });
        row.add_suffix(&button);
    }
    let button = row_button("list-remove-symbolic", &gettext("Remove"));
    let gone = instance.to_owned();
    button.connect_clicked(move |_| {
        remove();
        if let Some(panel) = installed_settings(meridian_applets::PANEL_SCHEMA) {
            applet_settings::forget(&panel, &gone);
        }
    });
    row.add_suffix(&button);
    if let Some(shuffle) = shuffle {
        drag_from(&row, instance, shuffle);
    }
    row
}

fn settings_dialog(parent: &gtk::Widget, instance: &str, offered: &Offered) {
    let Some(panel) = installed_settings(meridian_applets::PANEL_SCHEMA) else {
        return;
    };
    let group = adw::PreferencesGroup::new();
    match offered.id.as_str() {
        "window" => window_rows(&group, &panel),
        "show-apps" | "minimized" => {
            let Some(dock) = installed_settings(meridian_applets::DOCK_SCHEMA) else {
                return;
            };
            if offered.id == "show-apps" {
                group.add(&crate::dock::launcher_icon_row(&dock));
            } else {
                let hide = adw::SwitchRow::builder()
                    .title(gettext("Hide Their Apps"))
                    .subtitle(gettext(
                        "Apps that cannot open another window go while all their windows are \
                         minimized",
                    ))
                    .build();
                dock.bind("hide-minimized-apps", &hide, "active").build();
                group.add(&hide);
            }
        }
        _ => {}
    }
    let values = applet_settings::values(&panel, instance, &offered.settings);
    for (setting, (_, value)) in offered.settings.iter().zip(values) {
        group.add(&setting_row(&panel, instance, setting, &value));
    }
    let page = adw::PreferencesPage::new();
    page.add(&group);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&page));
    adw::Dialog::builder()
        .title(&offered.name)
        .content_width(420)
        .child(&toolbar)
        .build()
        .present(Some(parent));
}

fn window_rows(group: &adw::PreferencesGroup, panel: &gio::Settings) {
    let icon = adw::SwitchRow::builder()
        .title(gettext("Show the Icon"))
        .build();
    panel.bind("window-icon", &icon, "active").build();
    group.add(&icon);
    let label = adw::ComboRow::builder()
        .title(gettext("Name It By"))
        .model(&gtk::StringList::new(&[
            &gettext("Its Title"),
            &gettext("Its App"),
            &gettext("Nothing"),
        ]))
        .build();
    bind_choices(
        &label,
        panel,
        "window-label",
        ["title", "app-name", "none"]
            .map(ToVariant::to_variant)
            .into(),
        None,
    );
    group.add(&label);
}

fn setting_row(
    panel: &gio::Settings,
    instance: &str,
    setting: &Setting,
    value: &glib::Variant,
) -> gtk::Widget {
    let keep = {
        let (panel, instance, key) = (panel.clone(), instance.to_owned(), setting.key.clone());
        move |value: glib::Variant| applet_settings::set(&panel, &instance, &key, &value)
    };
    let text = value.str().unwrap_or_default().to_owned();
    match &setting.kind {
        SettingKind::Text => {
            let row = adw::EntryRow::builder()
                .title(&setting.name)
                .text(&text)
                .show_apply_button(true)
                .build();
            row.connect_apply(move |row| keep(row.text().to_variant()));
            row.upcast()
        }
        SettingKind::Switch => {
            let row = adw::SwitchRow::builder()
                .title(&setting.name)
                .active(value.get::<bool>().unwrap_or(false))
                .build();
            row.connect_active_notify(move |row| keep(row.is_active().to_variant()));
            row.upcast()
        }
        SettingKind::Number(min, max) => {
            let row = adw::SpinRow::with_range(f64::from(*min), f64::from(*max), 1.0);
            row.set_title(&setting.name);
            row.set_value(f64::from(value.get::<i32>().unwrap_or(*min)));
            row.connect_value_notify(move |row| {
                keep((row.value().round() as i32).to_variant());
            });
            row.upcast()
        }
        SettingKind::Choice(choices) => {
            let names: Vec<&str> = choices.iter().map(|(_, name)| name.as_str()).collect();
            let row = adw::ComboRow::builder()
                .title(&setting.name)
                .model(&gtk::StringList::new(&names))
                .build();
            let selected = choices
                .iter()
                .position(|(choice, _)| *choice == text)
                .unwrap_or(0);
            row.set_selected(u32::try_from(selected).unwrap_or(0));
            let values: Vec<String> = choices.iter().map(|(choice, _)| choice.clone()).collect();
            row.connect_selected_notify(move |row| {
                if let Some(choice) = values.get(row.selected() as usize) {
                    keep(choice.to_variant());
                }
            });
            row.upcast()
        }
        SettingKind::Color => color_row(&setting.name, &text, keep),
        SettingKind::File => file_row(&setting.name, &text, keep),
        SettingKind::TimeZone => zone_row(&setting.name, &text, keep),
    }
}

fn color_row(name: &str, text: &str, keep: impl Fn(glib::Variant) + 'static) -> gtk::Widget {
    let button = gtk::ColorDialogButton::builder()
        .dialog(&gtk::ColorDialog::builder().with_alpha(false).build())
        .valign(gtk::Align::Center)
        .build();
    if let Ok(color) = gdk::RGBA::parse(text) {
        button.set_rgba(&color);
    }
    button.connect_rgba_notify(move |button| {
        let rgba = button.rgba();
        let channel = |value: f32| (value * 255.0).round() as u8;
        keep(
            format!(
                "#{:02x}{:02x}{:02x}",
                channel(rgba.red()),
                channel(rgba.green()),
                channel(rgba.blue())
            )
            .to_variant(),
        );
    });
    let row = adw::ActionRow::builder()
        .title(name)
        .activatable_widget(&button)
        .build();
    row.add_suffix(&button);
    row.upcast()
}

fn file_row(name: &str, text: &str, keep: impl Fn(glib::Variant) + Clone + 'static) -> gtk::Widget {
    let row = adw::ActionRow::builder()
        .use_markup(false)
        .title(name)
        .subtitle(text)
        .activatable(true)
        .build();
    row.connect_activated(move |row| {
        let (keep, row) = (keep.clone(), row.clone());
        gtk::FileDialog::new().open(
            row.root().and_downcast_ref::<gtk::Window>(),
            gio::Cancellable::NONE,
            move |chosen| {
                if let Some(path) = chosen.ok().and_then(|file| file.path()) {
                    let path = path.display().to_string();
                    row.set_subtitle(&path);
                    keep(path.to_variant());
                }
            },
        );
    });
    row.upcast()
}

fn zone_row(name: &str, text: &str, keep: impl Fn(glib::Variant) + Clone + 'static) -> gtk::Widget {
    let describe = |zone: &str| {
        if zone.is_empty() {
            gettext("The Local Time")
        } else {
            date_time::describe_zone(zone)
        }
    };
    let row = adw::ActionRow::builder()
        .use_markup(false)
        .title(name)
        .subtitle(describe(text))
        .activatable(true)
        .build();
    let local = row_button("edit-undo-symbolic", &gettext("The Local Time"));
    local.set_visible(!text.is_empty());
    row.add_suffix(&local);
    {
        let (keep, row, local) = (keep.clone(), row.clone(), local.clone());
        local.clone().connect_clicked(move |_| {
            keep("".to_variant());
            row.set_subtitle(&describe(""));
            local.set_visible(false);
        });
    }
    let title = name.to_owned();
    row.connect_activated(move |row| {
        let (keep, shown, local) = (keep.clone(), row.clone(), local.clone());
        date_time::choose_zone(row.upcast_ref(), &title, move |zone| {
            keep(zone.to_variant());
            shown.set_subtitle(&describe(zone));
            local.set_visible(true);
        });
    });
    row.upcast()
}

fn accept_drops(
    area: &gtk::Widget,
    groups: &[adw::PreferencesGroup],
    shuffle: &Rc<Shuffle>,
    dropped: impl Fn(usize, String, Option<String>) + Clone + 'static,
) {
    area.add_css_class("applet-lane");
    let groups: Rc<[adw::PreferencesGroup]> = groups.into();
    let over =
        move |shuffle: &Shuffle, area: &gtk::Widget, y: f64| -> Option<(usize, Option<Slot>)> {
            let spans: Vec<(f64, f64)> = groups
                .iter()
                .map(|group| {
                    group.compute_bounds(area).map_or((0.0, 0.0), |bounds| {
                        (
                            f64::from(bounds.y()),
                            f64::from(bounds.y() + bounds.height()),
                        )
                    })
                })
                .collect();
            let (first, last) = (spans.first()?.0, spans.last()?.1);
            if y < first || y > last {
                return None;
            }
            let (index, _) = spans.iter().enumerate().min_by(|(_, a), (_, b)| {
                let away = |(top, bottom): &(f64, f64)| (top - y).max(y - bottom).max(0.0);
                away(a).total_cmp(&away(b))
            })?;
            let group = &groups[index];
            let point = area.compute_point(group, &gtk::graphene::Point::new(0.0, y as f32))?;
            Some((
                index,
                shuffle.slot_at(group.upcast_ref(), f64::from(point.y())),
            ))
        };
    let over = Rc::new(over);
    let drop = gtk::DropTarget::new(String::static_type(), gdk::DragAction::MOVE);
    {
        let (weak, over) = (Rc::downgrade(shuffle), Rc::clone(&over));
        drop.connect_motion(move |target, _, y| {
            if let (Some(shuffle), Some(area)) = (weak.upgrade(), target.widget()) {
                shuffle.make_way(over(&shuffle, &area, y).and_then(|(_, slot)| slot));
            }
            gdk::DragAction::MOVE
        });
    }
    let weak = Rc::downgrade(shuffle);
    drop.connect_leave(move |_| {
        if let Some(shuffle) = weak.upgrade() {
            shuffle.make_way(None);
        }
    });
    let weak = Rc::downgrade(shuffle);
    drop.connect_drop(move |target, value, _, y| {
        let (Ok(instance), Some(area), Some(shuffle)) =
            (value.get::<String>(), target.widget(), weak.upgrade())
        else {
            return false;
        };
        let Some((index, slot)) = over(&shuffle, &area, y) else {
            return false;
        };
        let before = match slot {
            Some(Slot::Above(row)) => Some(row.widget_name().to_string()),
            _ => None,
        };
        let dropped = dropped.clone();
        glib::idle_add_local_once(move || dropped(index, instance, before));
        true
    });
    area.add_controller(drop);
}

#[derive(Clone, PartialEq)]
enum Slot {
    Above(adw::ActionRow),
    Below(adw::ActionRow),
}

struct Gap {
    slot: Slot,
    open: Sprung,
}

#[derive(Default)]
struct Shuffle {
    rows: RefCell<Vec<adw::ActionRow>>,
    dragged: RefCell<Option<(adw::ActionRow, i32)>>,
    gaps: RefCell<Vec<Gap>>,
}

impl Shuffle {
    fn take_rows(&self, rows: Vec<adw::ActionRow>) {
        self.dragged.take();
        self.gaps.take();
        self.rows.replace(rows);
    }

    fn rows_of(&self, group: &gtk::Widget) -> Vec<adw::ActionRow> {
        let dragged = self.dragged.borrow().as_ref().map(|(row, _)| row.clone());
        self.rows
            .borrow()
            .iter()
            .filter(|row| row.is_ancestor(group) && Some(*row) != dragged.as_ref())
            .cloned()
            .collect()
    }

    fn begin(self: &Rc<Self>, row: &adw::ActionRow) {
        let height = row.height();
        let group = row
            .ancestor(adw::PreferencesGroup::static_type())
            .unwrap_or_else(|| row.clone().upcast());
        let siblings: Vec<adw::ActionRow> = self
            .rows
            .borrow()
            .iter()
            .filter(|kept| kept.is_ancestor(&group))
            .cloned()
            .collect();
        let at = siblings.iter().position(|kept| kept == row);
        let home = at.and_then(|at| {
            siblings
                .get(at + 1)
                .map(|next| Slot::Above(next.clone()))
                .or_else(|| {
                    at.checked_sub(1)
                        .map(|previous| Slot::Below(siblings[previous].clone()))
                })
        });
        self.dragged.replace(Some((row.clone(), height)));
        row.set_visible(false);
        if let Some(home) = home {
            self.make_way(Some(home));
            if let Some(gap) = self.gaps.borrow().last() {
                gap.open.set(1.0);
            }
        }
    }

    fn end(&self) {
        for gap in self.gaps.take() {
            gap.open.set(0.0);
        }
        if let Some((row, _)) = self.dragged.take() {
            row.set_visible(true);
        }
    }

    /// Where the row dragged goes dropped at `y` on `group`: above the
    /// first row whose middle is below, else after the last. Rows are taken
    /// where they would be without the room opened, so that room opening
    /// does not move where it is.
    fn slot_at(&self, group: &gtk::Widget, y: f64) -> Option<Slot> {
        let rows = self.rows_of(group);
        let mut apart = 0.0;
        for row in &rows {
            apart += f64::from(row.margin_top());
            let Some(bounds) = row.compute_bounds(group) else {
                continue;
            };
            let middle = f64::from(bounds.y() + bounds.height() / 2.0) - apart;
            if middle > y {
                return Some(Slot::Above(row.clone()));
            }
        }
        rows.last().map(|last| Slot::Below(last.clone()))
    }

    fn make_way(self: &Rc<Self>, slot: Option<Slot>) {
        let Some(height) = self.dragged.borrow().as_ref().map(|(_, height)| *height) else {
            return;
        };
        for gap in self.gaps.borrow().iter() {
            if Some(&gap.slot) != slot.as_ref() && gap.open.target() > 0.0 {
                let (weak, closed) = (Rc::downgrade(self), gap.slot.clone());
                gap.open.to(0.0, travelling(Spring::SWIFT), move || {
                    if let Some(shuffle) = weak.upgrade() {
                        shuffle.gaps.borrow_mut().retain(|gap| gap.slot != closed);
                    }
                });
            }
        }
        let Some(slot) = slot else {
            return;
        };
        let open = self
            .gaps
            .borrow()
            .iter()
            .find(|gap| gap.slot == slot)
            .map(|gap| gap.open.clone());
        let open = open.unwrap_or_else(|| {
            let open = match &slot {
                Slot::Above(row) => {
                    let room = row.clone();
                    Sprung::new(row, 0.0, move |open| {
                        room.set_margin_top((open * f64::from(height)).round() as i32);
                    })
                }
                Slot::Below(row) => {
                    let room = row.clone();
                    Sprung::new(row, 0.0, move |open| {
                        room.set_margin_bottom((open * f64::from(height)).round() as i32);
                    })
                }
            };
            self.gaps.borrow_mut().push(Gap {
                slot,
                open: open.clone(),
            });
            open
        });
        open.to(1.0, travelling(Spring::SWIFT), || ());
    }
}

fn pick(parent: &gtk::Widget, place: Place, placed: &[String], picked: impl Fn(&str) + 'static) {
    let (parent, placed) = (parent.clone(), placed.to_vec());
    glib::spawn_future_local(async move {
        look_for_programs().await;
        show_picker(&parent, place, &placed, picked);
    });
}

fn show_picker(
    parent: &gtk::Widget,
    place: Place,
    placed: &[String],
    picked: impl Fn(&str) + 'static,
) {
    let list = adw::PreferencesGroup::new();
    let dialog = adw::Dialog::builder()
        .title(gettext("Add Applet"))
        .content_width(420)
        .build();
    let picked = Rc::new(picked);
    let panel = installed_settings(meridian_applets::PANEL_SCHEMA);
    let enabled = panel.as_ref().map(program::enabled).unwrap_or_default();
    for offered in offered(place) {
        let taken = offered.once && placed.contains(&offered.id);
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&offered.name)
            .subtitle(if taken {
                gettext("Placed already")
            } else {
                offered.description.clone()
            })
            .activatable(true)
            .sensitive(!taken)
            .build();
        row.add_prefix(&gtk::Image::from_icon_name(&offered.icon));
        let to_enable = offered.program.clone().filter(|found| {
            enabled
                .get(&offered.id)
                .is_none_or(|approved| *approved != (found.source.clone(), found.commit.clone()))
        });
        let (picked, dialog, panel, id, parent) = (
            Rc::clone(&picked),
            dialog.downgrade(),
            panel.clone(),
            offered.id,
            parent.clone(),
        );
        row.connect_activated(move |_| {
            let Some(dialog) = dialog.upgrade() else {
                return;
            };
            dialog.close();
            match (&to_enable, &panel) {
                (Some(found), Some(panel)) => {
                    let (picked, panel, found, id, parent) = (
                        Rc::clone(&picked),
                        panel.clone(),
                        found.clone(),
                        id.clone(),
                        parent.clone(),
                    );
                    glib::spawn_future_local(async move {
                        if !ask_to_enable(&panel, &found, &parent).await {
                            return;
                        }
                        if let Err(error) = check_out(&found).await {
                            show_error(&parent, &gettext("Could Not Enable the Applet"), &error)
                                .await;
                            return;
                        }
                        program::set_enabled(&panel, &id, Some((&found.source, &found.commit)));
                        picked(&id);
                    });
                }
                _ => picked(&id),
            }
        });
        list.add(&row);
    }
    let page = adw::PreferencesPage::new();
    page.add(&list);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&page));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(parent));
}

async fn ask_to_reset(parent: &gtk::Widget) -> bool {
    let alert = adw::AlertDialog::new(
        Some(&gettext("Reset the Applets?")),
        Some(&gettext(
            "The default applets go back in their places; those added are taken off.",
        )),
    );
    alert.add_response("cancel", &gettext("_Cancel"));
    alert.add_response("reset", &gettext("_Reset"));
    alert.set_response_appearance("reset", adw::ResponseAppearance::Destructive);
    alert.set_close_response("cancel");
    alert.choose_future(Some(parent)).await == "reset"
}

async fn ask_to_enable(panel: &gio::Settings, found: &Found, parent: &gtk::Widget) -> bool {
    let location = sources::sources(panel)
        .into_iter()
        .find(|source| source.name == found.source)
        .map(|source| source.location);
    let body = match location {
        Some(location) if !found.commit.is_empty() => gettext_f(
            "It is a program from {repository}, at commit {commit}, and stays at that commit \
             until the source is updated. It runs as you, and can reach what you can: enable \
             only an applet you trust.",
            &[
                ("repository", &location),
                ("commit", sources::Commit::short(&found.commit)),
            ],
        ),
        _ => gettext_f(
            "It is a program in {folder}. It runs as you, and can reach what you can: enable \
             only an applet you trust.",
            &[("folder", &found.manifest.folder.display().to_string())],
        ),
    };
    let alert = adw::AlertDialog::new(
        Some(&gettext_f(
            "Run “{applet}”?",
            &[("applet", &found.manifest.name)],
        )),
        Some(&body),
    );
    alert.add_response("cancel", &gettext("_Cancel"));
    alert.add_response("enable", &gettext("_Enable"));
    alert.set_response_appearance("enable", adw::ResponseAppearance::Suggested);
    alert.set_close_response("cancel");
    alert.choose_future(Some(parent)).await == "enable"
}

async fn check_out(found: &Found) -> Result<(), String> {
    if found.commit.is_empty() {
        return Ok(());
    }
    sources::check_out(
        &sources::clone_folder(&found.source),
        &found.commit,
        &sources::checkout_folder(&found.source, &found.commit),
    )
    .await
}

fn drag_from(row: &adw::ActionRow, instance: &str, shuffle: &Rc<Shuffle>) {
    let source = gtk::DragSource::builder()
        .actions(gdk::DragAction::MOVE)
        .build();
    let taken_at = Rc::new(Cell::new((0.0, 0.0)));
    {
        let (taken_at, instance) = (Rc::clone(&taken_at), instance.to_owned());
        source.connect_prepare(move |_, x, y| {
            taken_at.set((x, y));
            Some(gdk::ContentProvider::for_value(&instance.to_value()))
        });
    }
    let (weak, dragging) = (row.downgrade(), Rc::downgrade(shuffle));
    source.connect_drag_begin(move |_, drag| {
        let (Some(row), Some(shuffle)) = (weak.upgrade(), dragging.upgrade()) else {
            return;
        };
        let picture =
            gtk::Picture::for_paintable(&gtk::WidgetPaintable::new(Some(&row)).current_image());
        picture.set_size_request(row.width(), row.height());
        // Its own drawing is not clipped to its corners, a child's is.
        let card = gtk::Box::builder()
            .overflow(gtk::Overflow::Hidden)
            .css_classes(["card"])
            .build();
        card.append(&picture);
        if let Ok(icon) = gtk::DragIcon::for_drag(drag).downcast::<gtk::DragIcon>() {
            icon.set_child(Some(&card));
        }
        let (x, y) = taken_at.get();
        drag.set_hotspot(x as i32, y as i32);
        shuffle.begin(&row);
    });
    let weak = Rc::downgrade(shuffle);
    source.connect_drag_end(move |_, _, _| {
        // After a drop, whose rows shown anew come first.
        let weak = weak.clone();
        glib::idle_add_local_once(move || {
            if let Some(shuffle) = weak.upgrade() {
                shuffle.end();
            }
        });
    });
    row.add_controller(source);
}

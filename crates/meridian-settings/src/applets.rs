//! The applets on the panel and in the dock: the panel's layout of every
//! display, or of one with a layout of its own, in its three lanes, and the
//! dock's in one; applets added, taken off and dragged from place to place.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use gtk::gdk;
use meridian_applets::{BuiltIn, EVERY_DISPLAY, Lane, Place, Placement};
use meridian_i18n::gettext;

use crate::rows::{object, row_button};

pub struct Lanes {
    panel: gio::Settings,
    groups: [adw::PreferencesGroup; 3],
    display: adw::ComboRow,
    own_layout: adw::SwitchRow,
    connectors: RefCell<Vec<String>>,
    rows: RefCell<Vec<adw::ActionRow>>,
}

impl Lanes {
    pub fn new(builder: &gtk::Builder, panel: &gio::Settings) -> Rc<Self> {
        let lanes = Rc::new(Self {
            panel: panel.clone(),
            groups: ["lane_start", "lane_center", "lane_end"].map(|id| object(builder, id)),
            display: object(builder, "applets_display"),
            own_layout: object(builder, "own_layout"),
            connectors: RefCell::default(),
            rows: RefCell::default(),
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
        for (lane, group) in Lane::ALL.into_iter().zip(&lanes.groups) {
            lanes.accept_drops(lane, group);
        }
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
        self.display.set_visible(monitors.len() > 1);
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
        for row in self.rows.take() {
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
        self.rows.replace(rows);
    }

    fn group_of(&self, row: &adw::ActionRow) -> Option<&adw::PreferencesGroup> {
        self.groups.iter().find(|group| row.is_ancestor(*group))
    }

    fn row(self: &Rc<Self>, placement: &Placement, editable: bool) -> adw::ActionRow {
        let (weak, instance) = (Rc::downgrade(self), placement.instance.clone());
        applet_row(&placement.instance, editable, move || {
            if let Some(lanes) = weak.upgrade() {
                lanes.change(|placements| placements.retain(|kept| kept.instance != instance));
            }
        })
    }

    fn change(&self, change: impl FnOnce(&mut Vec<Placement>)) {
        let (kept, mut placements) = self.layout();
        change(&mut placements);
        meridian_applets::set_layout(&self.panel, &kept, placements);
    }

    fn accept_drops(self: &Rc<Self>, lane: Lane, group: &adw::PreferencesGroup) {
        let weak = Rc::downgrade(self);
        accept_drops(group, move |instance, y, group| {
            let Some(lanes) = weak.upgrade() else {
                return;
            };
            let before = row_before(&lanes.rows.borrow(), group, &instance, y);
            lanes.change(|placements| {
                let Some(at) = placements.iter().position(|kept| kept.instance == instance) else {
                    return;
                };
                let mut moved = placements.remove(at);
                moved.lane = lane;
                let to = before
                    .and_then(|before| placements.iter().position(|kept| kept.instance == before))
                    .or_else(|| {
                        placements
                            .iter()
                            .rposition(|kept| kept.lane == lane)
                            .map(|last| last + 1)
                    })
                    .unwrap_or(placements.len());
                placements.insert(to, moved);
            });
        });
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

/// The dock's applets, in the group after Show Apps.
pub struct DockApplets {
    dock: gio::Settings,
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
}

impl DockApplets {
    pub fn new(builder: &gtk::Builder, dock: &gio::Settings) -> Rc<Self> {
        let applets = Rc::new(Self {
            dock: dock.clone(),
            group: object(builder, "applets_group"),
            rows: RefCell::default(),
        });
        let weak = Rc::downgrade(&applets);
        object::<gtk::Button>(builder, "add_dock_applet").connect_clicked(move |button| {
            if let Some(applets) = weak.upgrade() {
                let weak = Rc::downgrade(&applets);
                pick(
                    button.upcast_ref(),
                    Place::Dock,
                    &applets.placed(),
                    move |kind| {
                        if let Some(applets) = weak.upgrade() {
                            applets.change(|placed| placed.push(kind.to_owned()));
                        }
                    },
                );
            }
        });
        let weak = Rc::downgrade(&applets);
        accept_drops(&applets.group, move |instance, y, group| {
            let Some(applets) = weak.upgrade() else {
                return;
            };
            let before = row_before(&applets.rows.borrow(), group, &instance, y);
            applets.change(|placed| {
                placed.retain(|kept| *kept != instance);
                let to = before
                    .and_then(|before| placed.iter().position(|kept| *kept == before))
                    .unwrap_or(placed.len());
                placed.insert(to, instance);
            });
        });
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
        for row in self.rows.take() {
            self.group.remove(&row);
        }
        let rows = self
            .placed()
            .into_iter()
            .map(|instance| {
                let (weak, gone) = (Rc::downgrade(self), instance.clone());
                let row = applet_row(&instance, true, move || {
                    if let Some(applets) = weak.upgrade() {
                        applets.change(|placed| placed.retain(|kept| *kept != gone));
                    }
                });
                self.group.add(&row);
                row
            })
            .collect();
        self.rows.replace(rows);
    }
}

fn applet_row(instance: &str, draggable: bool, remove: impl Fn() + 'static) -> adw::ActionRow {
    let kind = meridian_applets::kind(instance);
    let built_in = BuiltIn::find(kind);
    let name = built_in.map_or_else(|| kind.to_owned(), BuiltIn::name);
    let row = adw::ActionRow::builder().title(&name).build();
    row.set_widget_name(instance);
    if let Some(built_in) = built_in {
        row.set_subtitle(&built_in.description());
        row.add_prefix(&gtk::Image::from_icon_name(built_in.icon));
    }
    row.add_prefix(
        &gtk::Image::builder()
            .icon_name("list-drag-handle-symbolic")
            .css_classes(["dim-label"])
            .build(),
    );
    let button = row_button("list-remove-symbolic", &gettext("Remove"));
    button.connect_clicked(move |_| remove());
    row.add_suffix(&button);
    if draggable {
        drag_from(&row, instance);
    }
    row
}

fn row_before(
    rows: &[adw::ActionRow],
    group: &gtk::Widget,
    dragged: &str,
    y: f64,
) -> Option<String> {
    rows.iter()
        .filter(|row| row.is_ancestor(group) && row.widget_name() != dragged)
        .find(|row| {
            row.compute_bounds(group)
                .is_some_and(|bounds| f64::from(bounds.y() + bounds.height() / 2.0) > y)
        })
        .map(|row| row.widget_name().to_string())
}

fn accept_drops(
    group: &adw::PreferencesGroup,
    dropped: impl Fn(String, f64, &gtk::Widget) + Clone + 'static,
) {
    let drop = gtk::DropTarget::new(String::static_type(), gdk::DragAction::MOVE);
    drop.connect_drop(move |target, value, _, y| {
        let (Ok(instance), Some(group)) = (value.get::<String>(), target.widget()) else {
            return false;
        };
        let dropped = dropped.clone();
        glib::idle_add_local_once(move || dropped(instance, y, &group));
        true
    });
    group.add_controller(drop);
}

fn pick(
    parent: &gtk::Widget,
    place: Place,
    placed: &[String],
    picked: impl Fn(&'static str) + 'static,
) {
    let list = adw::PreferencesGroup::new();
    let dialog = adw::Dialog::builder()
        .title(gettext("Add Applet"))
        .content_width(420)
        .build();
    let picked = Rc::new(picked);
    for built_in in meridian_applets::BUILT_INS
        .iter()
        .filter(|built_in| built_in.place == place)
    {
        let taken = built_in.once && placed.iter().any(|kind| kind == built_in.id);
        let row = adw::ActionRow::builder()
            .title(built_in.name())
            .subtitle(if taken {
                gettext("Placed already")
            } else {
                built_in.description()
            })
            .activatable(true)
            .sensitive(!taken)
            .build();
        row.add_prefix(&gtk::Image::from_icon_name(built_in.icon));
        let (picked, dialog, id) = (Rc::clone(&picked), dialog.downgrade(), built_in.id);
        row.connect_activated(move |_| {
            picked(id);
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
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

fn drag_from(row: &adw::ActionRow, instance: &str) {
    let source = gtk::DragSource::builder()
        .actions(gdk::DragAction::MOVE)
        .content(&gdk::ContentProvider::for_value(&instance.to_value()))
        .build();
    let weak = row.downgrade();
    source.connect_drag_begin(move |source, _| {
        if let Some(row) = weak.upgrade() {
            source.set_icon(Some(&gtk::WidgetPaintable::new(Some(&row))), 0, 0);
        }
    });
    row.add_controller(source);
}

//! The applets on the panel: the layout of every display, or of one with a
//! layout of its own, in its three lanes, applets added to them, taken off
//! and dragged from place to place.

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
        let built_in = BuiltIn::find(placement.kind());
        let name = built_in.map_or_else(|| placement.kind().to_owned(), BuiltIn::name);
        let row = adw::ActionRow::builder().title(&name).build();
        row.set_widget_name(&placement.instance);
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
        let remove = row_button("list-remove-symbolic", &gettext("Remove"));
        let (weak, instance) = (Rc::downgrade(self), placement.instance.clone());
        remove.connect_clicked(move |_| {
            if let Some(lanes) = weak.upgrade() {
                lanes.change(|placements| placements.retain(|kept| kept.instance != instance));
            }
        });
        row.add_suffix(&remove);
        if editable {
            drag_from(&row, &placement.instance);
        }
        row
    }

    fn change(&self, change: impl FnOnce(&mut Vec<Placement>)) {
        let (kept, mut placements) = self.layout();
        change(&mut placements);
        meridian_applets::set_layout(&self.panel, &kept, placements);
    }

    fn accept_drops(self: &Rc<Self>, lane: Lane, group: &adw::PreferencesGroup) {
        let drop = gtk::DropTarget::new(String::static_type(), gdk::DragAction::MOVE);
        let weak = Rc::downgrade(self);
        drop.connect_drop(move |target, value, _, y| {
            let (Some(lanes), Ok(instance), Some(group)) =
                (weak.upgrade(), value.get::<String>(), target.widget())
            else {
                return false;
            };
            let before = lanes
                .rows
                .borrow()
                .iter()
                .filter(|row| row.is_ancestor(&group) && row.widget_name() != instance)
                .find(|row| {
                    row.compute_bounds(&group)
                        .is_some_and(|bounds| f64::from(bounds.y() + bounds.height() / 2.0) > y)
                })
                .map(|row| row.widget_name().to_string());
            // Kept once the drag is over, the rows it came from gone then.
            glib::idle_add_local_once(move || {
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
            });
            true
        });
        group.add_controller(drop);
    }

    fn pick(self: &Rc<Self>, lane: Lane, parent: &gtk::Widget) {
        let (_, placements) = self.layout();
        let list = adw::PreferencesGroup::new();
        let dialog = adw::Dialog::builder()
            .title(gettext("Add Applet"))
            .content_width(420)
            .build();
        for built_in in panel_built_ins() {
            let placed = placements.iter().any(|kept| kept.kind() == built_in.id);
            let row = adw::ActionRow::builder()
                .title(built_in.name())
                .subtitle(if built_in.once && placed {
                    gettext("On the panel already")
                } else {
                    built_in.description()
                })
                .activatable(true)
                .sensitive(!(built_in.once && placed))
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(built_in.icon));
            let (weak, dialog, id) = (Rc::downgrade(self), dialog.downgrade(), built_in.id);
            row.connect_activated(move |_| {
                if let Some(lanes) = weak.upgrade() {
                    lanes.change(|placements| {
                        let instance = meridian_applets::new_instance(
                            id,
                            placements.iter().map(|kept| kept.instance.as_str()),
                        );
                        let at = placements
                            .iter()
                            .rposition(|kept| kept.lane == lane)
                            .map_or(placements.len(), |last| last + 1);
                        placements.insert(at, Placement::new(lane, &instance));
                    });
                }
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
}

fn panel_built_ins() -> impl Iterator<Item = &'static BuiltIn> {
    meridian_applets::BUILT_INS
        .iter()
        .filter(|built_in| built_in.place == Place::Panel)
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

//! The system's clock, as timedated keeps it: set from the network or by
//! hand, and the time zone, chosen from those it lists.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::gettext;

use crate::rows::{builder, follow, installed_settings, object, write};

const TIMEDATED: &str = "org.freedesktop.timedate1";
const TIMEDATED_PATH: &str = "/org/freedesktop/timedate1";
const ZONES_HEIGHT: i32 = 480;
const WORLD_CLOCKS: &str = "world-clocks";

pub fn page() -> gtk::Widget {
    let builder = builder("date-time");
    let group: adw::PreferencesGroup = object(&builder, "time_group");
    let automatic: adw::SwitchRow = object(&builder, "automatic");
    let now_row: adw::ActionRow = object(&builder, "now_row");
    let zone_row: adw::ActionRow = object(&builder, "zone_row");
    let add_clock: gtk::Button = object(&builder, "add_clock");
    let panel = installed_settings("org.meridian.panel");
    match &panel {
        Some(panel) => show_clocks(&object(&builder, "clocks_group"), panel),
        None => object::<gtk::Widget>(&builder, "clocks_group").set_visible(false),
    }
    show_time(&now_row);
    glib::spawn_future_local(async move {
        let Ok(proxy) = gio::DBusProxy::for_bus_future(
            gio::BusType::System,
            gio::DBusProxyFlags::NONE,
            None,
            TIMEDATED,
            TIMEDATED_PATH,
            TIMEDATED,
        )
        .await
        else {
            return;
        };
        automatic.connect_active_notify({
            let proxy = proxy.clone();
            move |automatic| {
                let on = automatic.is_active();
                if flag(&proxy, "NTP") != on {
                    call(&proxy, "SetNTP", &(on, true).to_variant());
                }
            }
        });
        now_row.connect_activated({
            let proxy = proxy.clone();
            move |row| set_time_dialog(row, &proxy)
        });
        zone_row.connect_activated({
            let proxy = proxy.clone();
            move |row| {
                let setter = proxy.clone();
                time_zone_dialog(
                    row.upcast_ref(),
                    &proxy,
                    &gettext("Time Zone"),
                    move |zone| {
                        call(&setter, "SetTimezone", &(zone, true).to_variant());
                    },
                );
            }
        });
        if let Some(panel) = panel {
            add_clock.connect_clicked({
                let proxy = proxy.clone();
                move |button| {
                    let panel = panel.clone();
                    time_zone_dialog(
                        button.upcast_ref(),
                        &proxy,
                        &gettext("Add City"),
                        move |zone| {
                            let mut zones: Vec<String> = panel
                                .strv(WORLD_CLOCKS)
                                .iter()
                                .map(ToString::to_string)
                                .collect();
                            if !zones.iter().any(|kept| kept == zone) {
                                zones.push(zone.to_owned());
                                write(&panel, WORLD_CLOCKS, &zones.to_variant());
                            }
                        },
                    );
                }
            });
        }
        follow(&proxy, move |proxy| {
            group.set_visible(proxy.name_owner().is_some());
            add_clock.set_sensitive(proxy.name_owner().is_some());
            automatic.set_visible(flag(proxy, "CanNTP"));
            let ntp = flag(proxy, "NTP");
            if automatic.is_active() != ntp {
                automatic.set_active(ntp);
            }
            now_row.set_sensitive(!ntp);
            let zone: Option<String> = proxy
                .cached_property("Timezone")
                .and_then(|zone| zone.get());
            zone_row.set_subtitle(&zone.as_deref().map(describe_zone).unwrap_or_default());
        });
    });
    object(&builder, "page")
}

fn flag(proxy: &gio::DBusProxy, name: &str) -> bool {
    proxy
        .cached_property(name)
        .and_then(|value| value.get())
        .unwrap_or(false)
}

fn call(proxy: &gio::DBusProxy, method: &'static str, parameters: &glib::Variant) {
    let (proxy, parameters) = (proxy.clone(), parameters.clone());
    glib::spawn_future_local(async move {
        if let Err(error) = proxy
            .call_future(method, Some(&parameters), gio::DBusCallFlags::NONE, -1)
            .await
        {
            tracing::warn!("timedated did not {method}: {error}");
        }
    });
}

fn show_time(row: &adw::ActionRow) {
    let interface = installed_settings("org.gnome.desktop.interface");
    let show = {
        let row = row.downgrade();
        move || {
            let Some(row) = row.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let twelve = interface
                .as_ref()
                .is_some_and(|interface| interface.string("clock-format") == "12h");
            let format = if twelve {
                "%A, %-d %B %Y, %-I:%M %p"
            } else {
                "%A, %-d %B %Y, %H:%M"
            };
            if let Ok(now) = glib::DateTime::now_local().and_then(|now| now.format(format)) {
                row.set_subtitle(&now);
            }
            glib::ControlFlow::Continue
        }
    };
    show();
    glib::timeout_add_seconds_local(1, show);
}

/// Europe/Kyiv as "Kyiv, Europe (EEST, UTC+03:00)".
pub fn describe_zone(zone: &str) -> String {
    let (region, city) = zone.rsplit_once('/').unwrap_or(("", zone));
    let place = if region.is_empty() {
        city.replace('_', " ")
    } else {
        format!("{}, {}", city.replace('_', " "), region.replace('_', " "))
    };
    let offset = glib::TimeZone::from_identifier(Some(zone))
        .and_then(|zone| glib::DateTime::now(&zone).ok())
        .and_then(|now| now.format("%Z, UTC%:z").ok());
    match offset {
        Some(offset) => format!("{place} ({offset})"),
        None => place,
    }
}

fn show_clocks(group: &adw::PreferencesGroup, panel: &gio::Settings) {
    let rows: Rc<RefCell<Vec<adw::ActionRow>>> = Rc::default();
    let show = {
        let group = group.clone();
        move |panel: &gio::Settings| {
            for row in rows.take() {
                group.remove(&row);
            }
            for zone in &panel.strv(WORLD_CLOCKS) {
                let zone = zone.to_string();
                let row = adw::ActionRow::builder()
                    .use_markup(false)
                    .title(describe_zone(&zone))
                    .build();
                let remove = gtk::Button::builder()
                    .icon_name("list-remove-symbolic")
                    .tooltip_text(gettext("Remove"))
                    .valign(gtk::Align::Center)
                    .css_classes(["flat"])
                    .build();
                let panel = panel.clone();
                remove.connect_clicked(move |_| {
                    let kept: Vec<String> = panel
                        .strv(WORLD_CLOCKS)
                        .iter()
                        .filter(|kept| kept.as_str() != zone)
                        .map(ToString::to_string)
                        .collect();
                    write(&panel, WORLD_CLOCKS, &kept.to_variant());
                });
                row.add_suffix(&remove);
                group.add(&row);
                rows.borrow_mut().push(row);
            }
        }
    };
    show(panel);
    panel.connect_changed(Some(WORLD_CLOCKS), move |panel, _| show(panel));
}

/// Asks for a city in a dialog titled `title` over `parent`, handing its
/// zone to `choose`.
pub fn choose_zone(parent: &gtk::Widget, title: &str, choose: impl Fn(&str) + 'static) {
    let (parent, title) = (parent.clone(), title.to_owned());
    glib::spawn_future_local(async move {
        match gio::DBusProxy::for_bus_future(
            gio::BusType::System,
            gio::DBusProxyFlags::NONE,
            None,
            TIMEDATED,
            TIMEDATED_PATH,
            TIMEDATED,
        )
        .await
        {
            Ok(proxy) => time_zone_dialog(&parent, &proxy, &title, choose),
            Err(error) => tracing::warn!("no timedated to list the time zones: {error}"),
        }
    });
}

fn time_zone_dialog(
    parent: &gtk::Widget,
    proxy: &gio::DBusProxy,
    title: &str,
    choose: impl Fn(&str) + 'static,
) {
    let proxy = proxy.clone();
    let parent = parent.clone();
    let title = title.to_owned();
    glib::spawn_future_local(async move {
        let zones: Vec<String> = match proxy
            .call_future("ListTimezones", None, gio::DBusCallFlags::NONE, -1)
            .await
        {
            Ok(zones) => zones
                .get::<(Vec<String>,)>()
                .map(|(zones,)| zones)
                .unwrap_or_default(),
            Err(error) => {
                tracing::warn!("timedated did not list the time zones: {error}");
                return;
            }
        };
        let names: Vec<&str> = zones.iter().map(String::as_str).collect();
        let list = gtk::StringList::new(&names);
        let search = gtk::SearchEntry::builder()
            .placeholder_text(gettext("Search for a city or region"))
            .search_delay(0)
            .build();
        let filter = gtk::StringFilter::builder()
            .expression(gtk::PropertyExpression::new(
                gtk::StringObject::static_type(),
                None::<&gtk::Expression>,
                "string",
            ))
            .ignore_case(true)
            .match_mode(gtk::StringFilterMatchMode::Substring)
            .build();
        search
            .bind_property("text", &filter, "search")
            .transform_to(|_, text: String| Some(text.replace(' ', "_")))
            .build();
        let found = gtk::FilterListModel::new(Some(list), Some(filter));
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            item.downcast_ref::<gtk::ListItem>()
                .expect("a list item")
                .set_child(Some(&gtk::Label::builder().xalign(0.0).build()));
        });
        factory.connect_bind(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
            if let (Some(label), Some(zone)) = (
                item.child().and_downcast::<gtk::Label>(),
                item.item().and_downcast::<gtk::StringObject>(),
            ) {
                label.set_text(&zone.string().replace('_', " "));
            }
        });
        let view = gtk::ListView::builder()
            .model(&gtk::NoSelection::new(Some(found.clone())))
            .factory(&factory)
            .single_click_activate(true)
            .css_classes(["navigation-sidebar"])
            .build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.set_margin_top(6);
        content.set_margin_bottom(6);
        content.set_margin_start(6);
        content.set_margin_end(6);
        content.append(&search);
        content.append(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .child(&view)
                .build(),
        );
        let view_toolbar = adw::ToolbarView::new();
        view_toolbar.add_top_bar(&adw::HeaderBar::new());
        view_toolbar.set_content(Some(&content));
        let dialog = adw::Dialog::builder()
            .title(title)
            .content_width(420)
            .content_height(ZONES_HEIGHT)
            .child(&view_toolbar)
            .build();
        let choose = Rc::new(choose);
        let choose = {
            let dialog = dialog.downgrade();
            move |position: u32| {
                if let Some(zone) = found.item(position).and_downcast::<gtk::StringObject>() {
                    choose(zone.string().as_str());
                }
                if let Some(dialog) = dialog.upgrade() {
                    dialog.close();
                }
            }
        };
        let first = choose.clone();
        view.connect_activate(move |_, position| choose(position));
        search.connect_activate(move |_| first(0));
        dialog.set_focus(Some(&search));
        dialog.present(Some(&parent));
    });
}

fn set_time_dialog(parent: &adw::ActionRow, proxy: &gio::DBusProxy) {
    let now = glib::DateTime::now_local().ok();
    let calendar = gtk::Calendar::new();
    let spin = |most: f64, value: i32| {
        gtk::SpinButton::builder()
            .adjustment(&gtk::Adjustment::new(
                f64::from(value),
                0.0,
                most,
                1.0,
                5.0,
                0.0,
            ))
            .orientation(gtk::Orientation::Vertical)
            .wrap(true)
            .numeric(true)
            .build()
    };
    let hour = spin(23.0, now.as_ref().map_or(0, glib::DateTime::hour));
    let minute = spin(59.0, now.as_ref().map_or(0, glib::DateTime::minute));
    // Two digits, as a clock shows them.
    for spin in [&hour, &minute] {
        spin.connect_output(|spin| {
            spin.set_text(&format!("{:02}", spin.value_as_int()));
            glib::Propagation::Stop
        });
    }
    let time = gtk::Box::builder()
        .spacing(6)
        .halign(gtk::Align::Center)
        .build();
    time.append(&hour);
    time.append(&gtk::Label::new(Some(":")));
    time.append(&minute);
    let set = gtk::Button::builder()
        .label(gettext("Set"))
        .css_classes(["suggested-action", "pill"])
        .halign(gtk::Align::Center)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
    for margin in [
        gtk::Box::set_margin_top,
        gtk::Box::set_margin_bottom,
        gtk::Box::set_margin_start,
        gtk::Box::set_margin_end,
    ] {
        margin(&content, 18);
    }
    content.append(&calendar);
    content.append(&time);
    content.append(&set);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&content));
    let dialog = adw::Dialog::builder()
        .title(gettext("Date & Time"))
        .child(&toolbar)
        .build();
    let (proxy, weak) = (proxy.clone(), dialog.downgrade());
    set.connect_clicked(move |_| {
        let day = calendar.date();
        let chosen = glib::DateTime::from_local(
            day.year(),
            day.month(),
            day.day_of_month(),
            hour.value_as_int(),
            minute.value_as_int(),
            0.0,
        );
        match chosen {
            Ok(chosen) => call(
                &proxy,
                "SetTime",
                &(chosen.to_unix() * 1_000_000, false, true).to_variant(),
            ),
            Err(error) => tracing::warn!("no such time: {error}"),
        }
        if let Some(dialog) = weak.upgrade() {
            dialog.close();
        }
    });
    dialog.present(Some(parent));
}

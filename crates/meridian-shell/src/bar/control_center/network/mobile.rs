//! Mobile data on the card, while `ModemManager` tells of a modem: a tile
//! switching whether the connection for its SIM comes up by itself, with
//! the operator and what the modem reaches it over under its name; and a
//! page where data on another operator's network is allowed. A SIM with no
//! connection saved for it gets one, to its operator's first access point
//! for the internet, with data on and none abroad.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use glib::variant::ToVariant;
use meridian_i18n::{gettext, gettext_f};
use meridian_modem::{Gsm, Modem, State};
use meridian_toolkit::{Align, View, empty, style::Style, switch};

use super::{
    CONNECTION, DEVICE, Link, MANAGER, Network, PATH, SETTINGS, SETTINGS_PATH, UNAVAILABLE, call,
    modem_shown, object_path,
};
use crate::{
    apps,
    bar::{
        Bars, Message,
        control_center::{
            Event, Page,
            controls::{Switchable, switch_tile},
            parts::{choice, heading, page},
        },
    },
    control_center::layout::Size,
};

const ON_ICON: &str = "network-cellular-signal-excellent-symbolic";
const OFF_ICON: &str = "network-cellular-disabled-symbolic";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const SETTINGS_PAGE: &str = "mobile-network";

#[derive(Clone, Copy)]
pub(in crate::bar) enum Heard {
    Switch,
    Roaming,
    Unlock,
    Open,
}

fn heard(heard: Heard) -> Message {
    super::heard(super::Heard::Mobile(heard))
}

async fn tell_no_access_point(operator: String) {
    let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
        return;
    };
    let told = Rc::new(Cell::new(0_u32));
    // Kept by what hears of the notification, until it is pressed or gone.
    let hearing: Rc<RefCell<Option<gio::SignalSubscription>>> = Rc::default();
    let (id, kept) = (Rc::clone(&told), Rc::clone(&hearing));
    hearing.replace(Some(bus.subscribe_to_signal(
        Some(NOTIFICATIONS),
        Some(NOTIFICATIONS),
        None,
        Some(NOTIFICATIONS_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let of = signal
                .parameters
                .try_child_value(0)
                .and_then(|of| of.get::<u32>());
            if id.get() == 0 || of != Some(id.get()) {
                return;
            }
            if signal.signal_name == "ActionInvoked" {
                apps::open_settings_page(SETTINGS_PAGE);
            }
            if matches!(signal.signal_name, "ActionInvoked" | "NotificationClosed") {
                kept.take();
            }
        },
    )));
    let body = if operator.is_empty() {
        gettext("No access point is known for this SIM. Add one in Settings.")
    } else {
        gettext_f(
            "No access point is known for {operator}. Add one in Settings.",
            &[("operator", &operator)],
        )
    };
    let arguments = (
        gettext("Mobile Network"),
        0_u32,
        "network-cellular-offline-symbolic",
        gettext("Mobile Data Is Not Set Up"),
        body,
        ["default", &gettext("Open Settings")].as_slice(),
        HashMap::<String, glib::Variant>::new(),
        -1_i32,
    )
        .to_variant();
    let reply = bus
        .call_future(
            Some(NOTIFICATIONS),
            NOTIFICATIONS_PATH,
            NOTIFICATIONS,
            "Notify",
            Some(&arguments),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await;
    match reply.map(|reply| reply.get::<(u32,)>()) {
        Ok(Some((shown,))) => told.set(shown),
        Ok(None) => {
            hearing.take();
        }
        Err(error) => {
            tracing::warn!("a SIM without an access point was not told of: {error}");
            hearing.take();
        }
    }
}

fn status(modem: &Modem, on: bool) -> String {
    match modem.state {
        State::NoSim => gettext("No SIM"),
        State::Unusable => gettext("Unavailable"),
        State::Locked => gettext("SIM Locked"),
        State::Off => gettext("Off"),
        _ if !on => gettext("Off"),
        State::Searching => gettext("Searching"),
        State::Registered => {
            let over = if modem.roaming {
                Some(gettext("Roaming"))
            } else {
                modem.technology.map(|over| over.name().to_owned())
            };
            let told: Vec<String> = [
                Some(modem.operator.clone()).filter(|operator| !operator.is_empty()),
                over,
            ]
            .into_iter()
            .flatten()
            .collect();
            if told.is_empty() {
                gettext("Connected")
            } else {
                told.join(" · ")
            }
        }
    }
}

impl Network {
    pub(in crate::bar::control_center) fn mobile_shows(&self) -> bool {
        !self.modems.is_empty()
    }

    pub(super) fn tile_modem(&self) -> Option<&Modem> {
        modem_shown(&self.modems, &self.snapshot.modem_links)
            .map(|(shown, _)| shown)
            .or(self.modems.first())
            .map(|mobile| &mobile.modem)
    }

    fn data_connection(&self) -> Option<&Gsm> {
        let sim = self.tile_modem()?.sim.as_ref();
        Gsm::for_sim(&self.snapshot.gsm, sim.map(|sim| sim.iccid.as_str()))
    }

    fn data_link(&self) -> Option<&Link> {
        let modem = self.tile_modem()?;
        (self.snapshot.modem_links.iter()).find(|link| link.udi == modem.path)
    }

    fn data_on(&self) -> bool {
        self.data_switched
            .unwrap_or_else(|| self.data_connection().is_some_and(Gsm::comes_up))
    }

    fn set_data_on(&mut self, on: bool) {
        let Some(gsm) = self.data_connection() else {
            return;
        };
        self.call(
            &gsm.path,
            CONNECTION,
            "Update",
            Some(gsm.with("connection", "autoconnect", Some(on.to_variant()))),
        );
        // Taken down just now, the device may still be read as up.
        let taken_down = self.data_switched == Some(false);
        match self.data_link() {
            // A device taken down by hand stays down until it is asked,
            // and one with no network yet until it is let come up again.
            Some(link) if on => {
                self.call(
                    &link.path,
                    "org.freedesktop.DBus.Properties",
                    "Set",
                    Some((DEVICE, "Autoconnect", true.to_variant()).to_variant()),
                );
                let down = !link.on() && !link.coming_up();
                if link.state > UNAVAILABLE && (down || taken_down) {
                    self.call(
                        PATH,
                        MANAGER,
                        "ActivateConnection",
                        Some(
                            (
                                object_path(&gsm.path),
                                object_path(&link.path),
                                object_path("/"),
                            )
                                .to_variant(),
                        ),
                    );
                }
            }
            Some(link) if link.state > UNAVAILABLE => {
                self.call(&link.path, DEVICE, "Disconnect", None);
            }
            _ => {}
        }
        self.data_switched = Some(on);
    }

    fn switch_roaming(&self) {
        if let Some(gsm) = self.data_connection() {
            self.call(
                &gsm.path,
                CONNECTION,
                "Update",
                Some(gsm.with("gsm", "home-only", Some(gsm.roams().to_variant()))),
            );
        }
    }
}

impl Bars {
    pub(super) fn set_up_mobile_data(&mut self) {
        let network = &mut self.center.network;
        if !network.snapshot.read || network.data_connection().is_some() {
            return;
        }
        let sim = network
            .tile_modem()
            .filter(|modem| {
                matches!(
                    modem.state,
                    State::Off | State::Searching | State::Registered
                )
            })
            .and_then(|modem| modem.sim.clone())
            .filter(|sim| !sim.iccid.is_empty() && !sim.operator_code.is_empty());
        let (Some(connection), Some(sim)) = (network.connection.clone(), sim) else {
            return;
        };
        if !network.set_up.insert(sim.iccid.clone()) {
            return;
        }
        glib::spawn_future_local(async move {
            let (code, operator) = (sim.operator_code.clone(), sim.operator.clone());
            let points = gio::spawn_blocking(move || {
                meridian_modem::installed_access_points(&code, &operator)
            })
            .await
            .unwrap_or_default();
            match points.first() {
                Some(point) => call(
                    &connection,
                    SETTINGS_PATH,
                    SETTINGS,
                    "AddConnection",
                    Some((Gsm::settings_for(&sim, point, &gettext("Mobile Data")),).to_variant()),
                ),
                None => tell_no_access_point(sim.operator).await,
            }
        });
    }

    pub(super) fn mobile_heard(&mut self, event: Heard) {
        let network = &mut self.center.network;
        match event {
            Heard::Switch => network.set_data_on(!network.data_on()),
            Heard::Roaming => network.switch_roaming(),
            // Asked once the card is gone, which would otherwise take the
            // focus back.
            Heard::Unlock => {
                network.sim_lock.ask_again();
                self.menu_closed();
                self.check_sim_lock();
            }
            Heard::Open => self.turn_to(Page::Mobile),
        }
    }

    pub(in crate::bar::control_center) fn mobile_view(
        &self,
        style: &Style,
        size: Size,
    ) -> View<Message> {
        let network = &self.center.network;
        let Some(modem) = network.tile_modem() else {
            return empty();
        };
        let on = network.data_on();
        switch_tile(
            style,
            self.tiles(),
            &Switchable {
                tinted: self.center.tints(),
                icon: if on { ON_ICON } else { OFF_ICON },
                title: gettext("Mobile Data"),
                subtitle: status(modem, on),
                on,
                waiting: on && network.data_link().is_some_and(Link::coming_up),
            },
            size,
            heard(Heard::Switch),
            heard(Heard::Open),
        )
    }

    pub(in crate::bar::control_center) fn mobile_page(&self, style: &Style) -> View<Message> {
        let network = &self.center.network;
        let mut list: Vec<View<Message>> = (network.tile_modem())
            .map(|modem| heading(&status(modem, true), None))
            .into_iter()
            .collect();
        if network
            .tile_modem()
            .is_some_and(|modem| modem.state == State::Locked)
        {
            list.push(choice(
                style,
                Some("system-lock-screen-symbolic"),
                &gettext("Unlock SIM…"),
                false,
                heard(Heard::Unlock),
            ));
        }
        list.extend(network.data_connection().map(|gsm| {
            choice(
                style,
                None,
                &gettext("Data While Roaming"),
                gsm.roams(),
                heard(Heard::Roaming),
            )
        }));
        page(
            style,
            &gettext("Mobile Data"),
            Some(
                switch(style, network.data_on())
                    .on_press(heard(Heard::Switch))
                    .align(Align::End, Align::Center),
            ),
            Message::Center(Event::Back),
            list,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tile_tells_the_network_or_what_keeps_the_modem_off_one() {
        let modem = |state| Modem {
            state,
            operator: "Home Mobile".to_owned(),
            technology: Some(meridian_modem::Technology::HspaPlus),
            ..Modem::default()
        };
        assert_eq!(
            status(&modem(State::Registered), true),
            "Home Mobile · HSPA+"
        );
        assert_eq!(status(&modem(State::Registered), false), "Off");
        assert_eq!(status(&modem(State::Searching), true), "Searching");
        assert_eq!(status(&modem(State::NoSim), true), "No SIM");
        assert_eq!(status(&modem(State::Locked), false), "SIM Locked");
        let abroad = Modem {
            roaming: true,
            ..modem(State::Registered)
        };
        assert_eq!(status(&abroad, true), "Home Mobile · Roaming");
    }
}

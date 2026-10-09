//! Tailscale on the Network page: up or down, this computer on the
//! tailnet, the exit node the traffic leaves through, and the devices
//! online; and, for a user not its operator, how to become it.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f};
use meridian_tailscale::{Tailnet, Watch};

use crate::rows::object;

struct Tailscale {
    group: adw::PreferencesGroup,
    switch: gtk::Switch,
    operator: adw::ActionRow,
    login: adw::ActionRow,
    machine: adw::ActionRow,
    exit_node: adw::ComboRow,
    peers: adw::ActionRow,
    peers_count: gtk::Label,
    tailnet: RefCell<Option<Tailnet>>,
    reading: RefCell<Option<glib::JoinHandle<()>>>,
    watch: RefCell<Option<Rc<Watch>>>,
    showing: Cell<bool>,
}

pub fn follow(builder: &gtk::Builder) {
    let tailscale = Rc::new(Tailscale {
        group: object(builder, "tailscale_group"),
        switch: object(builder, "tailscale_switch"),
        operator: object(builder, "tailscale_operator"),
        login: object(builder, "tailscale_login"),
        machine: object(builder, "tailscale_machine"),
        exit_node: object(builder, "tailscale_exit_node"),
        peers: object(builder, "tailscale_peers"),
        peers_count: object(builder, "tailscale_peers_count"),
        tailnet: RefCell::default(),
        reading: RefCell::default(),
        watch: RefCell::default(),
        showing: Cell::new(false),
    });
    tailscale.operator.set_subtitle(&gettext_f(
        "Allow it once with “sudo tailscale set --operator={user}”",
        &[("user", &glib::user_name().to_string_lossy())],
    ));
    // The switch keeps the group's state for as long as the page is there,
    // which is as long as Settings runs.
    let held = Rc::clone(&tailscale);
    tailscale.switch.connect_active_notify(move |switch| {
        if !held.showing.get() {
            let (on, weak) = (switch.is_active(), Rc::downgrade(&held));
            glib::spawn_future_local(async move {
                let switched = meridian_tailscale::set_running(on).await;
                refused(switched, &weak);
            });
        }
    });
    let weak = Rc::downgrade(&tailscale);
    tailscale.exit_node.connect_selected_notify(move |row| {
        let Some(tailscale) = weak.upgrade() else {
            return;
        };
        if tailscale.showing.get() {
            return;
        }
        let id = (tailscale.tailnet.borrow().as_ref())
            .and_then(|tailnet| {
                tailnet
                    .exit_nodes
                    .get((row.selected() as usize).checked_sub(1)?)
            })
            .map(|node| node.id.clone());
        let weak = Rc::downgrade(&tailscale);
        glib::spawn_future_local(async move {
            let chosen = meridian_tailscale::use_exit_node(id.as_deref()).await;
            refused(chosen, &weak);
        });
    });
    let weak = Rc::downgrade(&tailscale);
    let watch = Watch::start(move || {
        if let Some(tailscale) = weak.upgrade() {
            tailscale.read();
        }
    });
    tailscale.watch.replace(Some(watch));
}

/// Shows Tailscale as it is again once `tailscaled` refuses a switch,
/// which it tells nobody of.
fn refused(switched: Result<(), meridian_tailscale::Error>, tailscale: &Weak<Tailscale>) {
    if let Err(error) = switched {
        tracing::warn!("{error}");
        if let Some(tailscale) = tailscale.upgrade() {
            tailscale.read();
        }
    }
}

impl Tailscale {
    fn read(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let reading = glib::spawn_future_local(async move {
            let tailnet = meridian_tailscale::read().await;
            if let Some(tailscale) = weak.upgrade() {
                tailscale.reading.replace(None);
                tailscale.show(tailnet);
            }
        });
        // A later read replaces one still going.
        if let Some(earlier) = self.reading.replace(Some(reading)) {
            earlier.abort();
        }
    }

    fn show(&self, tailnet: Option<Tailnet>) {
        self.group.set_visible(tailnet.is_some());
        let Some(tailnet) = tailnet else {
            self.tailnet.replace(None);
            return;
        };
        let running = tailnet.running();
        self.showing.set(true);
        self.switch.set_active(running);
        self.switch.set_sensitive(tailnet.operator);
        self.operator.set_visible(!tailnet.operator);
        self.login
            .set_visible(tailnet.state == meridian_tailscale::State::NeedsLogin);
        self.machine.set_visible(running);
        let address = tailnet
            .addresses
            .iter()
            .find(|address| !address.contains(':'))
            .or(tailnet.addresses.first());
        self.machine
            .set_subtitle(&glib::markup_escape_text(&address.map_or_else(
                || tailnet.name.clone(),
                |address| format!("{} · {address}", tailnet.name),
            )));
        let names: Vec<String> = std::iter::once(gettext("None"))
            .chain(tailnet.exit_nodes.iter().map(|node| {
                if node.online {
                    node.name.clone()
                } else {
                    gettext_f("{device} (Offline)", &[("device", &node.name)])
                }
            }))
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        self.exit_node
            .set_model(Some(&gtk::StringList::new(&names)));
        let in_use = tailnet
            .exit_node
            .as_ref()
            .and_then(|id| tailnet.exit_nodes.iter().position(|node| &node.id == id));
        self.exit_node
            .set_selected(in_use.map_or(0, |index| index as u32 + 1));
        self.exit_node
            .set_visible(running && !tailnet.exit_nodes.is_empty());
        self.exit_node.set_sensitive(tailnet.operator);
        self.peers.set_visible(running);
        self.peers_count.set_text(&tailnet.peers_online.to_string());
        self.showing.set(false);
        self.tailnet.replace(Some(tailnet));
    }
}

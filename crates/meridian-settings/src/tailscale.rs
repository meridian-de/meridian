//! Tailscale on the Network page: up or down, this computer on the
//! tailnet, the exit node the traffic leaves through, and the devices
//! online; and, for a user not its operator, how to become it.

use std::rc::Rc;

use meridian_i18n::{gettext, gettext_f};
use meridian_tailscale::{State, Tailnet, Watch};
use meridian_toolkit::{
    Align, Sender, View, action_row, boxed_list, combo_row, icon, label, preferences_group,
    style::{DIM, Style},
    switch,
};

use crate::{
    network::Message as Network,
    window::{Message as Shown, Ui},
};

const EXIT_NODE: &str = "tailscale:exit-node";

#[derive(Clone)]
pub enum Message {
    /// Tailscale changed, to be read again.
    Changed,
    Read(Option<Rc<Tailnet>>),
    Running(bool),
    /// The exit node by its place, or none.
    ExitNode(Option<usize>),
}

pub struct Tailscale {
    tailnet: Option<Rc<Tailnet>>,
    reading: Option<glib::JoinHandle<()>>,
    _watch: Rc<Watch>,
}

impl Tailscale {
    pub fn follow(sender: &Sender<Shown>) -> Self {
        let sender = sender.clone();
        Self {
            tailnet: None,
            reading: None,
            _watch: Watch::start(move || sender.send(told(Message::Changed))),
        }
    }

    pub fn update(&mut self, sender: &Sender<Shown>, message: &Message) {
        match message {
            Message::Changed => {
                let sender = sender.clone();
                let reading = glib::spawn_future_local(async move {
                    let tailnet = meridian_tailscale::read().await;
                    sender.send(told(Message::Read(tailnet.map(Rc::new))));
                });
                // A later read replaces one still going.
                if let Some(earlier) = self.reading.replace(reading) {
                    earlier.abort();
                }
            }
            Message::Read(tailnet) => {
                self.reading = None;
                self.tailnet.clone_from(tailnet);
            }
            &Message::Running(on) => {
                let sender = sender.clone();
                glib::spawn_future_local(async move {
                    refused(meridian_tailscale::set_running(on).await, &sender);
                });
            }
            &Message::ExitNode(at) => {
                let id = (self.tailnet.as_ref())
                    .and_then(|tailnet| tailnet.exit_nodes.get(at?))
                    .map(|node| node.id.clone());
                let sender = sender.clone();
                glib::spawn_future_local(async move {
                    refused(
                        meridian_tailscale::use_exit_node(id.as_deref()).await,
                        &sender,
                    );
                });
            }
        }
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    pub fn group(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        let tailnet = self.tailnet.as_ref()?;
        let running = tailnet.running();
        let header = switch(style, running)
            .sensitive(tailnet.operator)
            .on_press(told(Message::Running(!running)))
            .align(Align::Center, Align::Center)
            .key("switch");
        let mut rows = Vec::new();
        if !tailnet.operator {
            rows.push(
                action_row(
                    style,
                    gettext("Switching Tailscale Is Not Allowed"),
                    gettext_f(
                        "Allow it once with “sudo tailscale set --operator={user}”",
                        &[("user", &glib::user_name().to_string_lossy())],
                    ),
                    [icon("dialog-information-symbolic", 16.0)],
                    [],
                    None,
                )
                .key("operator"),
            );
        }
        if tailnet.state == State::NeedsLogin {
            rows.push(
                action_row(
                    style,
                    gettext("Logged Out"),
                    gettext("Log in with “tailscale up”"),
                    [],
                    [],
                    None,
                )
                .key("login"),
            );
        }
        if running {
            let address = tailnet
                .addresses
                .iter()
                .find(|address| !address.contains(':'))
                .or(tailnet.addresses.first());
            rows.push(
                action_row(
                    style,
                    gettext("This Computer"),
                    address.map_or_else(
                        || tailnet.name.clone(),
                        |address| format!("{} · {address}", tailnet.name),
                    ),
                    [],
                    [],
                    None,
                )
                .key("machine"),
            );
            if !tailnet.exit_nodes.is_empty() {
                let names: Vec<String> = std::iter::once(gettext("None"))
                    .chain(tailnet.exit_nodes.iter().map(|node| {
                        if node.online {
                            node.name.clone()
                        } else {
                            gettext_f("{device} (Offline)", &[("device", &node.name)])
                        }
                    }))
                    .collect();
                let in_use = tailnet
                    .exit_node
                    .as_ref()
                    .and_then(|id| tailnet.exit_nodes.iter().position(|node| &node.id == id));
                rows.push(
                    combo_row(
                        style,
                        gettext("Exit Node"),
                        gettext("Sends all traffic through another device"),
                        &names,
                        in_use.map_or(0, |at| at + 1),
                        ui.is_open(EXIT_NODE),
                        Shown::Open(EXIT_NODE.to_owned()),
                        |at| {
                            Shown::Both(Rc::from([
                                Shown::Dismiss,
                                told(Message::ExitNode(at.checked_sub(1))),
                            ]))
                        },
                        Shown::Dismiss,
                    )
                    .sensitive(tailnet.operator)
                    .key("exit-node"),
                );
            }
            rows.push(
                action_row(
                    style,
                    gettext("Devices Online"),
                    "",
                    [],
                    [label(tailnet.peers_online.to_string()).opacity(DIM)],
                    None,
                )
                .key("peers"),
            );
        }
        Some(
            preferences_group(
                "Tailscale",
                "",
                Some(header),
                (!rows.is_empty()).then(|| boxed_list(style, false, None, rows)),
            )
            .key("tailscale"),
        )
    }
}

fn told(message: Message) -> Shown {
    Shown::Network(Network::Tailscale(message))
}

/// Reads Tailscale again once `tailscaled` refuses a switch, which it
/// tells nobody of.
fn refused(switched: Result<(), meridian_tailscale::Error>, sender: &Sender<Shown>) {
    if let Err(error) = switched {
        tracing::warn!("{error}");
        sender.send(told(Message::Changed));
    }
}

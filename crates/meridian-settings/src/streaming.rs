//! Streaming, both ways. This computer's session shown on other devices:
//! whether it waits for them, as `meridian-stream.service`, the devices
//! paired with it, and pairing one more with a code that the program shows,
//! beside the names and addresses the device can reach this computer at.
//! Other computers' sessions shown here: the PCs paired with, pairing with
//! one more by its code, what each is shown at, and connecting to one,
//! which the shell does.

use std::{collections::HashMap, ffi::OsStr, net::Ipv4Addr, rc::Rc};

use gio::prelude::*;
use meridian_displays::client::Outputs;
use meridian_i18n::{gettext, gettext_f};
use meridian_paired::{List, Machine, Quality, Size};
use meridian_toolkit::{
    Align, Sender, TITLE_FONT, View, action_row, boxed_list, column, combo_row, dialog, entry,
    entry_row, form_dialog, icon, label, preferences_group, preferences_page,
    style::{DIM, Style},
};

use crate::{
    rows::{Pill, button_row, installed_settings, pill, row_button, switch, text_button},
    window::{Message as Shown, Page, Ui},
};

const UNIT: &str = "meridian-stream.service";
const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";
const DIALOG_WIDTH: f32 = 420.0;
const SHELL: &str = "org.meridian.Shell";
const SHELL_PATH: &str = "/org/meridian/Shell";
const USUAL_RATES: [u32; 7] = [120_000, 90_000, 75_000, 60_000, 50_000, 45_000, 30_000];
const SIZE_MENU: &str = "streaming:size";
const RATE_MENU: &str = "streaming:rate";
const QUALITY_MENU: &str = "streaming:quality";
const ADDRESS_FIELD: &str = "streaming:address";
const CODE_FIELD: &str = "streaming:code";

#[derive(Clone, Debug)]
pub enum Message {
    /// Whether it waits for devices, as systemd tells it. None when it cannot
    /// say, as when the unit is not installed.
    Allowed(Option<bool>),
    Allow(bool),
    Pair,
    Code(String),
    /// This computer's address on its tailnet, if it is on one.
    Tailnet(Option<String>),
    PairingOver(bool),
    /// A device that may connect here is forgotten, by its key.
    Forget(String),
    PairPc,
    PcAddress(String),
    PcCode(String),
    PairPcNow,
    PcPairingOver(bool),
    /// A PC's options are shown, by its key.
    Details(String),
    Size(String, usize),
    Rate(String, usize),
    Quality(String, usize),
    Connect(String),
    ForgetPc(String),
    Close,
}

enum Pairing {
    Waiting {
        _program: Running,
        code: Option<String>,
        here: Here,
    },
    Failed,
}

struct Here {
    name: String,
    local: Vec<Ipv4Addr>,
    tailnet: Option<String>,
}

impl Here {
    fn now() -> Self {
        let connected = nix::ifaddrs::getifaddrs()
            .inspect_err(|error| tracing::warn!("this computer's addresses are not known: {error}"))
            .into_iter()
            .flatten()
            .filter(|found| {
                use nix::net::if_::InterfaceFlags as Flags;
                found.flags.contains(Flags::IFF_UP | Flags::IFF_RUNNING)
                    && !found
                        .flags
                        .intersects(Flags::IFF_LOOPBACK | Flags::IFF_POINTOPOINT)
            })
            .filter_map(|found| {
                let address = found.address?.as_sockaddr_in()?.ip();
                (!address.is_link_local()).then_some((found.interface_name, address))
            })
            .collect();
        let routes = std::fs::read_to_string("/proc/net/route")
            .inspect_err(|error| tracing::warn!("the routes are not known: {error}"))
            .unwrap_or_default();
        Self {
            name: glib::host_name().to_string(),
            local: reachable_at(connected, &routed(&routes)),
            tailnet: None,
        }
    }
}

fn routed(routes: &str) -> Vec<String> {
    routes
        .lines()
        .skip(1)
        .filter_map(|route| {
            let mut fields = route.split_whitespace();
            let interface = fields.next()?;
            (fields.next()? == "00000000").then(|| interface.to_owned())
        })
        .collect()
}

fn reachable_at(connected: Vec<(String, Ipv4Addr)>, routed: &[String]) -> Vec<Ipv4Addr> {
    let on_route = |(interface, _): &(String, Ipv4Addr)| routed.contains(interface);
    let any_on_route = connected.iter().any(on_route);
    connected
        .into_iter()
        .filter(|found| !any_on_route || on_route(found))
        .map(|(_, address)| address)
        .collect()
}

struct Running(gio::Subprocess);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.force_exit();
    }
}

#[derive(Default)]
struct PcPairing {
    address: String,
    code: String,
    trying: bool,
    wrong: bool,
}

impl PcPairing {
    fn ready(&self) -> bool {
        !self.trying && !self.address.trim().is_empty() && !self.code.trim().is_empty()
    }
}

struct Panel {
    width: u32,
    height: u32,
    millihertz: u32,
}

struct Streaming {
    sender: Sender<Shown>,
    settings: Option<gio::Settings>,
    allowed: Option<bool>,
    devices: Vec<Machine>,
    pairing: Option<Pairing>,
    pcs: Vec<Machine>,
    panel: Option<Panel>,
    pc_pairing: Option<PcPairing>,
    details: Option<String>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let told = sender.clone();
    glib::spawn_future_local(async move {
        told.send(Shown::Streaming(Message::Allowed(allowed().await)));
    });
    Box::new(Streaming {
        sender: sender.clone(),
        settings: installed_settings(sender, "org.meridian.stream"),
        allowed: None,
        devices: meridian_paired::machines(List::Devices),
        pairing: None,
        pcs: meridian_paired::machines(List::Pcs),
        panel: panel(),
        pc_pairing: None,
        details: None,
    })
}

fn panel() -> Option<Panel> {
    let outputs = Outputs::connect()
        .inspect_err(|error| tracing::warn!("this display's size is not known: {error}"))
        .ok()?;
    let (heads, primary) = (outputs.heads(), outputs.primary());
    let shown = || heads.iter().filter(|head| head.enabled);
    let head = shown()
        .find(|head| primary.as_ref() == Some(&head.name))
        .or_else(|| shown().next())?;
    let mode = head.current?;
    let (width, height) = (
        u32::try_from(mode.width).ok()?,
        u32::try_from(mode.height).ok()?,
    );
    let (width, height) = if head.transform % 2 == 1 {
        (height, width)
    } else {
        (width, height)
    };
    let millihertz = u32::try_from(mode.refresh)
        .ok()
        .filter(|&rate| rate > 0)
        .unwrap_or(60_000);
    Some(Panel {
        width,
        height,
        millihertz,
    })
}

fn rates(panel: u32) -> Vec<u32> {
    let mut rates = vec![panel, panel / 2];
    rates.extend(USUAL_RATES.into_iter().filter(|&rate| rate <= panel));
    rates.sort_unstable_by(|left, right| right.cmp(left));
    // Rates within a hertz of each other are one choice.
    rates.dedup_by(|lower, higher| higher.abs_diff(*lower) < 1000);
    rates
}

fn size_name(size: Size, panel: Option<&Panel>) -> String {
    let name = match size {
        Size::Automatic => return gettext("Automatic"),
        Size::Native => gettext("Native"),
        Size::ThreeQuarters => gettext("Three-Quarters"),
        Size::Half => gettext("Half"),
    };
    let Some(panel) = panel else {
        return name;
    };
    let part = size.parts()[0];
    gettext_f(
        "{size}, {width} × {height}",
        &[
            ("size", &name),
            (
                "width",
                &meridian_paired::part_of(panel.width, part).to_string(),
            ),
            (
                "height",
                &meridian_paired::part_of(panel.height, part).to_string(),
            ),
        ],
    )
}

fn rate_names(offered: &[u32]) -> Vec<String> {
    std::iter::once(gettext("Automatic"))
        .chain(offered.iter().map(|millihertz| {
            gettext_f(
                "{hertz} Hz",
                &[("hertz", &millihertz.div_ceil(1000).to_string())],
            )
        }))
        .collect()
}

const QUALITIES: [Quality; 3] = [Quality::Automatic, Quality::Sharper, Quality::Faster];

fn quality_name(quality: Quality) -> String {
    match quality {
        Quality::Automatic => gettext("Automatic"),
        Quality::Sharper => gettext("Sharper"),
        Quality::Faster => gettext("Faster"),
    }
}

async fn systemd(
    bus: &gio::DBusConnection,
    method: &str,
    arguments: glib::Variant,
) -> Result<glib::Variant, glib::Error> {
    bus.call_future(
        Some(SYSTEMD),
        SYSTEMD_PATH,
        SYSTEMD_MANAGER,
        method,
        Some(&arguments),
        None,
        gio::DBusCallFlags::NONE,
        -1,
    )
    .await
}

async fn allowed() -> Option<bool> {
    let read = async {
        let bus = gio::bus_get_future(gio::BusType::Session).await?;
        systemd(&bus, "GetUnitFileState", (UNIT,).to_variant()).await
    };
    match read.await {
        Ok(state) => state
            .try_child_value(0)
            .and_then(|state| state.get::<String>())
            .map(|state| state == "enabled"),
        Err(error) => {
            tracing::warn!("cannot read whether {UNIT} is on: {error}");
            None
        }
    }
}

async fn allow(allowed: bool) -> Result<(), glib::Error> {
    let bus = gio::bus_get_future(gio::BusType::Session).await?;
    if allowed {
        systemd(
            &bus,
            "EnableUnitFiles",
            (vec![UNIT], false, false).to_variant(),
        )
        .await?;
        systemd(&bus, "Reload", ().to_variant()).await?;
        systemd(&bus, "StartUnit", (UNIT, "replace").to_variant()).await?;
    } else {
        systemd(&bus, "StopUnit", (UNIT, "replace").to_variant()).await?;
        systemd(&bus, "DisableUnitFiles", (vec![UNIT], false).to_variant()).await?;
        systemd(&bus, "Reload", ().to_variant()).await?;
    }
    Ok(())
}

fn start_pairing(sender: &Sender<Shown>) -> Result<Running, glib::Error> {
    let program = gio::Subprocess::newv(
        &[OsStr::new("meridian-stream"), OsStr::new("pair-show")],
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
    )?;
    let running = Running(program.clone());
    let sender = sender.clone();
    let output = program
        .stdout_pipe()
        .expect("a pipe, as it was started with");
    glib::spawn_future_local(async move {
        let lines = gio::DataInputStream::new(&output);
        let code = lines
            .read_line_utf8_future(glib::Priority::DEFAULT)
            .await
            .ok()
            .flatten();
        if let Some(code) = code {
            sender.send(Shown::Streaming(Message::Code(code.to_string())));
        }
        let paired = program.wait_check_future().await.is_ok();
        sender.send(Shown::Streaming(Message::PairingOver(paired)));
    });
    Ok(running)
}

fn spaced(code: &str) -> String {
    let (start, end) = code.split_at(code.len() / 2);
    format!("{start} {end}")
}

fn pair_with_pc(sender: &Sender<Shown>, address: &str, code: &str) {
    let started = gio::Subprocess::newv(
        &[
            OsStr::new("meridian-stream"),
            OsStr::new("pair-enter"),
            OsStr::new("--"),
            OsStr::new(address),
        ],
        gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
    );
    let sender = sender.clone();
    let program = match started {
        Ok(program) => program,
        Err(error) => {
            tracing::warn!("cannot start pairing with {address}: {error}");
            sender.send(Shown::Streaming(Message::PcPairingOver(false)));
            return;
        }
    };
    let line = format!("{code}\n");
    glib::spawn_future_local(async move {
        let paired =
            program.communicate_utf8_future(Some(line)).await.is_ok() && program.is_successful();
        sender.send(Shown::Streaming(Message::PcPairingOver(paired)));
    });
}

fn connect(key: &str) {
    let key = key.to_owned();
    glib::spawn_future_local(async move {
        let called = async {
            let bus = gio::bus_get_future(gio::BusType::Session).await?;
            bus.call_future(
                Some(SHELL),
                SHELL_PATH,
                "org.gtk.Actions",
                "Activate",
                Some(
                    &(
                        "stream-connect",
                        vec![key.to_variant()],
                        HashMap::<String, glib::Variant>::new(),
                    )
                        .to_variant(),
                ),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
        };
        if let Err(error) = called.await {
            tracing::warn!("the shell did not connect to {key}: {error}");
        }
    });
}

impl Streaming {
    fn read_machines(&mut self) {
        self.devices = meridian_paired::machines(List::Devices);
        self.pcs = meridian_paired::machines(List::Pcs);
    }

    fn pc(&self, key: &str) -> Option<&Machine> {
        self.pcs.iter().find(|pc| pc.key() == key)
    }

    /// Changes what is chosen for a PC, as its file is now: the stream
    /// may have written to it since it was read.
    fn choose(&mut self, key: &str, choose: impl FnOnce(&mut Machine)) {
        let Some(mut machine) = self.pc(key).and_then(|pc| Machine::read(pc.file.clone())) else {
            return;
        };
        choose(&mut machine);
        if let Err(error) = machine.keep() {
            tracing::warn!("what was chosen for {} is not kept: {error}", machine.name);
        }
        self.read_machines();
    }

    fn pair_pc_now(&mut self) {
        let Some(pairing) = self.pc_pairing.as_mut().filter(|pairing| pairing.ready()) else {
            return;
        };
        pairing.trying = true;
        pairing.wrong = false;
        pair_with_pc(&self.sender, pairing.address.trim(), pairing.code.trim());
    }

    fn update_pcs(&mut self, message: &Message) {
        match message {
            Message::PairPc => self.pc_pairing = Some(PcPairing::default()),
            Message::PcAddress(told) => {
                if let Some(pairing) = &mut self.pc_pairing {
                    pairing.address.clone_from(told);
                }
            }
            Message::PcCode(told) => {
                if let Some(pairing) = &mut self.pc_pairing {
                    pairing.code.clone_from(told);
                }
            }
            Message::PairPcNow => self.pair_pc_now(),
            Message::PcPairingOver(paired) => {
                if *paired {
                    self.pc_pairing = None;
                } else if let Some(pairing) = &mut self.pc_pairing {
                    pairing.trying = false;
                    pairing.wrong = true;
                }
                self.read_machines();
            }
            Message::Details(key) => {
                self.read_machines();
                self.details = Some(key.clone());
            }
            Message::Size(key, at) => {
                let size = Size::ALL.get(*at).copied().unwrap_or_default();
                self.choose(key, |pc| pc.size = size);
            }
            Message::Rate(key, at) => {
                let millihertz = at.checked_sub(1).and_then(|at| {
                    let panel = self.panel.as_ref().map_or(60_000, |panel| panel.millihertz);
                    rates(panel).get(at).copied()
                });
                self.choose(key, |pc| pc.millihertz = millihertz);
            }
            Message::Quality(key, at) => {
                let quality = QUALITIES.get(*at).copied().unwrap_or_default();
                self.choose(key, |pc| pc.quality = quality);
            }
            Message::Connect(key) => {
                self.details = None;
                connect(key);
            }
            Message::ForgetPc(key) => {
                if let Some(pc) = self.pc(key)
                    && let Err(error) = pc.forget()
                {
                    tracing::warn!("cannot forget {}: {error}", pc.name);
                }
                self.details = None;
                self.read_machines();
            }
            _ => {}
        }
    }

    fn this_pc_group(&self, style: &Style) -> View<Shown> {
        let mut allowing = Vec::new();
        if let Some(allowed) = self.allowed {
            allowing.push(meridian_toolkit::switch_row(
                style,
                gettext("Allow Connections"),
                gettext("Asks for your password each time"),
                allowed,
                Shown::Streaming(Message::Allow(!allowed)),
            ));
        } else {
            allowing.push(action_row(
                style,
                gettext("Allow Connections"),
                gettext("Not available in this session"),
                [],
                [],
                None,
            ));
        }
        if let Some(settings) = &self.settings {
            allowing.push(switch(
                style,
                settings,
                "confirm-connections",
                gettext("Ask Here Each Time"),
                gettext("Someone at this PC allows each connection"),
            ));
        }
        let mut paired: Vec<View<Shown>> = self
            .devices
            .iter()
            .map(|device| {
                action_row(
                    style,
                    device.name.clone(),
                    String::new(),
                    [],
                    [row_button(
                        "user-trash-symbolic",
                        &gettext("Forget"),
                        Shown::Streaming(Message::Forget(device.key().to_owned())),
                    )],
                    None,
                )
                .key(device.key().to_owned())
            })
            .collect();
        paired.push(
            button_row(
                style,
                Some("list-add-symbolic"),
                gettext("Pair a Device"),
                Shown::Streaming(Message::Pair),
            )
            .key("pair"),
        );
        preferences_group(
            gettext("Connect to This PC"),
            gettext("Paired devices can show and control this PC."),
            None,
            [
                boxed_list(style, false, None, allowing).key("allowing"),
                boxed_list(style, false, None, paired).key("devices"),
            ],
        )
        .key("this-pc")
    }

    fn pcs_group(&self, style: &Style) -> View<Shown> {
        let mut pcs: Vec<View<Shown>> = self
            .pcs
            .iter()
            .map(|pc| {
                action_row(
                    style,
                    pc.name.clone(),
                    pc.address.clone(),
                    [icon("computer-symbolic", 24.0)],
                    [
                        text_button(gettext("Connect"))
                            .on_press(Shown::Streaming(Message::Connect(pc.key().to_owned())))
                            .key("connect"),
                        icon("go-next-symbolic", 16.0),
                    ],
                    Some(Shown::Streaming(Message::Details(pc.key().to_owned()))),
                )
                .key(pc.key().to_owned())
            })
            .collect();
        pcs.push(
            button_row(
                style,
                Some("list-add-symbolic"),
                gettext("Add a PC"),
                Shown::Streaming(Message::PairPc),
            )
            .key("pair-pc"),
        );
        let mut lists = vec![boxed_list(style, false, None, pcs).key("pcs")];
        if let Some(settings) = &self.settings {
            lists.push(
                boxed_list(
                    style,
                    false,
                    None,
                    [switch(
                        style,
                        settings,
                        "live-previews",
                        gettext("Live Previews"),
                        gettext("Streams not shown keep playing in the overview"),
                    )],
                )
                .key("previews"),
            );
        }
        preferences_group(
            gettext("Connect to Another PC"),
            gettext("Its screen shows here, on a workspace of its own."),
            None,
            lists,
        )
        .key("from-a-pc")
    }

    fn code_dialog(style: &Style, pairing: &Pairing) -> View<Shown> {
        let content = match pairing {
            Pairing::Waiting { code, here, .. } => {
                let value = |title: String, value: String| {
                    action_row(style, title, "", [], [label(value).opacity(DIM)], None)
                };
                let mut rows = vec![value(gettext("Name"), here.name.clone()).key("name")];
                rows.extend(here.local.iter().map(|address| {
                    value(gettext("Local Network"), address.to_string()).key(address.to_string())
                }));
                if let Some(address) = &here.tailnet {
                    rows.push(value("Tailscale".to_owned(), address.clone()).key("tailnet"));
                }
                column([
                    label(code.as_deref().map_or_else(String::new, spaced))
                        .font(TITLE_FONT)
                        .align(Align::Center, Align::Center),
                    label(gettext(
                        "On the other device, press Add a PC and type this code with one of these.",
                    ))
                    .wrap()
                    .align(Align::Center, Align::Center),
                    boxed_list(style, false, None, rows),
                ])
            }
            Pairing::Failed => column([label(gettext(
                "No device paired. A code works for two minutes and three tries, and a \
                 firewall here has to let in UDP ports 47990 and 47991.",
            ))
            .wrap()
            .align(Align::Center, Align::Center)]),
        };
        dialog(
            style,
            gettext("Pair a Device"),
            DIALOG_WIDTH,
            Shown::Streaming(Message::Close),
            content
                .spacing(12.0)
                .margin(meridian_toolkit::Sides::all(18.0)),
        )
    }

    fn field(ui: &Ui, style: &Style, id: &str, title: String, text: &str) -> View<Shown> {
        let edited = id.to_owned();
        let field = entry(text)
            .on_input(move |text| {
                Shown::Streaming(if edited == ADDRESS_FIELD {
                    Message::PcAddress(text)
                } else {
                    Message::PcCode(text)
                })
            })
            .on_submit(Shown::Streaming(Message::PairPcNow))
            .on_focus({
                let id = id.to_owned();
                move |focus| {
                    if focus {
                        Shown::Draft(id.clone(), String::new())
                    } else {
                        Shown::Undraft(id.clone())
                    }
                }
            })
            .align(Align::Fill, Align::Center);
        let field = if id == ADDRESS_FIELD {
            field.take_focus(id.to_owned())
        } else {
            field
        };
        entry_row(
            style,
            title,
            ui.draft(id).is_some(),
            text.is_empty(),
            field,
            [],
        )
        .key(id.to_owned())
    }

    fn pc_pairing_dialog(ui: &Ui, style: &Style, pairing: &PcPairing) -> View<Shown> {
        let description = if pairing.trying {
            gettext("Pairing")
        } else if pairing.wrong {
            gettext("That did not work. Check the code and the address, and try again.")
        } else {
            gettext("On the PC, press Pair a Device under Connect to This PC.")
        };
        let rows = [
            Self::field(
                ui,
                style,
                ADDRESS_FIELD,
                gettext("Name or Address"),
                &pairing.address,
            ),
            Self::field(ui, style, CODE_FIELD, gettext("Code"), &pairing.code),
        ];
        let content = preferences_page([preferences_group(
            "",
            description,
            None,
            [boxed_list(style, false, None, rows)],
        )])
        .grows_to(ui.dialog_room());
        form_dialog(
            style,
            gettext("Add a PC"),
            DIALOG_WIDTH,
            (gettext("Cancel"), Shown::Streaming(Message::Close)),
            (
                gettext("Add"),
                pairing
                    .ready()
                    .then_some(Shown::Streaming(Message::PairPcNow)),
            ),
            content,
        )
    }

    fn options(&self, ui: &Ui, style: &Style, pc: &Machine) -> [View<Shown>; 3] {
        let key = pc.key().to_owned();
        let panel = self.panel.as_ref();
        let menu = |id: &str,
                    title: String,
                    names: &[String],
                    chosen: usize,
                    picked: fn(String, usize) -> Message| {
            let key = key.clone();
            combo_row(
                style,
                title,
                "",
                names,
                chosen,
                ui.is_open(id),
                Shown::Open(id.to_owned()),
                move |at| {
                    Shown::Both(Rc::from([
                        Shown::Dismiss,
                        Shown::Streaming(picked(key.clone(), at)),
                    ]))
                },
                Shown::Dismiss,
            )
            .key(id.to_owned())
        };
        let sizes: Vec<String> = Size::ALL
            .iter()
            .map(|&size| size_name(size, panel))
            .collect();
        let size = Size::ALL
            .iter()
            .position(|&size| size == pc.size)
            .unwrap_or(0);
        let offered = rates(panel.map_or(60_000, |panel| panel.millihertz));
        let rate_names = rate_names(&offered);
        let rate = pc
            .millihertz
            .and_then(|asked| offered.iter().position(|&rate| rate == asked))
            .map_or(0, |at| at + 1);
        let quality = match pc.qualities {
            Some(true) => {
                let names: Vec<String> = QUALITIES.into_iter().map(quality_name).collect();
                let chosen = QUALITIES
                    .iter()
                    .position(|&quality| quality == pc.quality)
                    .unwrap_or(0);
                menu(QUALITY_MENU, gettext("Quality"), &names, chosen, Message::Quality)
            }
            offered => action_row(
                style,
                gettext("Quality"),
                if offered.is_some() {
                    gettext("The PC's encoder has one quality")
                } else {
                    gettext("Automatic, until the PC tells what its encoder offers when first connected to")
                },
                [],
                [],
                None,
            )
            .key(QUALITY_MENU),
        };
        [
            menu(SIZE_MENU, gettext("Size"), &sizes, size, Message::Size),
            menu(
                RATE_MENU,
                gettext("Refresh Rate"),
                &rate_names,
                rate,
                Message::Rate,
            ),
            quality,
        ]
    }

    fn details_dialog(&self, ui: &Ui, style: &Style, pc: &Machine) -> View<Shown> {
        let key = pc.key().to_owned();
        let content = preferences_page([
            preferences_group(
                "",
                pc.address.clone(),
                None,
                [boxed_list(style, false, None, self.options(ui, style, pc))],
            )
            .key("shown-at"),
            column([
                pill(style, gettext("Connect"), Pill::Suggested)
                    .on_press(Shown::Streaming(Message::Connect(key.clone())))
                    .key("connect"),
                pill(style, gettext("Forget This PC"), Pill::Destructive)
                    .on_press(Shown::Streaming(Message::ForgetPc(key.clone())))
                    .key("forget"),
            ])
            .spacing(12.0)
            .align(Align::Center, Align::Center)
            .key("buttons"),
        ])
        .grows_to(ui.dialog_room());
        dialog(
            style,
            pc.name.clone(),
            DIALOG_WIDTH,
            Shown::Streaming(Message::Close),
            content,
        )
    }
}

impl Page for Streaming {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::Streaming(message) => message,
            Shown::Escape => &Message::Close,
            _ => return,
        };
        match message {
            Message::Allowed(allowed) => self.allowed = *allowed,
            Message::Allow(allowing) => {
                let (allowing, told) = (*allowing, self.sender.clone());
                self.allowed = Some(allowing);
                glib::spawn_future_local(async move {
                    if let Err(error) = allow(allowing).await {
                        tracing::warn!("cannot turn {UNIT} on or off: {error}");
                    }
                    told.send(Shown::Streaming(Message::Allowed(allowed().await)));
                });
            }
            Message::Pair => {
                self.pairing = Some(match start_pairing(&self.sender) {
                    Ok(running) => {
                        let told = self.sender.clone();
                        glib::spawn_future_local(async move {
                            let address = meridian_tailscale::read()
                                .await
                                .filter(meridian_tailscale::Tailnet::running)
                                .and_then(|tailnet| {
                                    tailnet
                                        .addresses
                                        .into_iter()
                                        .find(|address| !address.contains(':'))
                                });
                            told.send(Shown::Streaming(Message::Tailnet(address)));
                        });
                        Pairing::Waiting {
                            _program: running,
                            code: None,
                            here: Here::now(),
                        }
                    }
                    Err(error) => {
                        tracing::warn!("cannot start pairing: {error}");
                        Pairing::Failed
                    }
                });
            }
            Message::Code(told) => {
                if let Some(Pairing::Waiting { code, .. }) = &mut self.pairing {
                    *code = Some(told.trim().to_owned());
                }
            }
            Message::Tailnet(address) => {
                if let Some(Pairing::Waiting { here, .. }) = &mut self.pairing {
                    here.tailnet.clone_from(address);
                }
            }
            Message::PairingOver(paired) => {
                if self.pairing.is_some() {
                    self.pairing = (!paired).then_some(Pairing::Failed);
                }
                self.read_machines();
            }
            Message::Forget(key) => {
                if let Some(device) = self.devices.iter().find(|device| device.key() == key)
                    && let Err(error) = device.forget()
                {
                    tracing::warn!("cannot forget {}: {error}", device.name);
                }
                self.read_machines();
            }
            Message::Close => {
                self.pairing = None;
                self.pc_pairing = None;
                self.details = None;
            }
            _ => self.update_pcs(message),
        }
    }

    fn view(&self, _: &Ui, style: &Style) -> View<Shown> {
        preferences_page([self.this_pc_group(style), self.pcs_group(style)])
    }

    fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        if let Some(pairing) = &self.pairing {
            return Some(Self::code_dialog(style, pairing));
        }
        if let Some(pairing) = &self.pc_pairing {
            return Some(Self::pc_pairing_dialog(ui, style, pairing));
        }
        let pc = self.pc(self.details.as_deref()?)?;
        Some(self.details_dialog(ui, style, pc))
    }

    fn showing(&mut self, shown: bool) {
        if shown {
            self.read_machines();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUTES: &str = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0
wlan0\t0001A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0
docker0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0
";

    fn connected() -> Vec<(String, Ipv4Addr)> {
        vec![
            ("docker0".to_owned(), Ipv4Addr::new(172, 17, 0, 1)),
            ("wlan0".to_owned(), Ipv4Addr::new(192, 168, 1, 20)),
        ]
    }

    #[test]
    fn only_the_interfaces_default_routes_leave_by_are_routed() {
        assert_eq!(routed(ROUTES), ["wlan0"]);
    }

    #[test]
    fn a_device_is_told_the_address_on_the_default_route() {
        assert_eq!(
            reachable_at(connected(), &routed(ROUTES)),
            [Ipv4Addr::new(192, 168, 1, 20)]
        );
    }

    #[test]
    fn without_a_default_route_every_connected_address_is_told() {
        assert_eq!(reachable_at(connected(), &[]).len(), 2);
    }
}

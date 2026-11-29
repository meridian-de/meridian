//! Streaming, both ways. This computer's session shown on other devices:
//! whether it waits for them, as `meridian-stream.service`, the devices
//! paired with it, and pairing one more with a code that the program shows,
//! beside the names and addresses the device can reach this computer at.
//! Other computers' sessions shown here: the PCs paired with, pairing with
//! one more by its code, what each is shown at, and connecting to one,
//! which the shell does.

use meridian_i18n::tr;
use std::{collections::HashMap, ffi::OsStr, net::Ipv4Addr, pin::pin};

use futures_util::{AsyncBufReadExt, AsyncWriteExt, StreamExt};
use meridian_config::groups;
use meridian_displays::client::Outputs;
use meridian_paired::{List, Machine, Quality, Size};
use meridian_toolkit::{
    Align, Font, Sender, View, Widget, WidgetInput, WidgetLayout, WidgetLook, card_list, column,
    combo_row, dialog, entry, entry_row, form_dialog, icon, label, list_row, section, sections,
    style::DIM, switch_row,
};

use crate::{
    config,
    rows::row_button,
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
    /// Whether someone here allows each connection.
    Confirm(bool),
    LivePreviews(bool),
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
            name: meridian_desktop::system::host_name(),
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

struct Running(#[expect(dead_code, reason = "held for its drop")] async_channel::Sender<()>);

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
    meridian_loop::spawn(async move {
        told.send(Shown::Streaming(Message::Allowed(allowed().await)));
    });
    Box::new(Streaming {
        sender: sender.clone(),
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
        Size::Automatic => return tr!("automatic"),
        Size::Native => tr!("native"),
        Size::ThreeQuarters => tr!("three-quarters"),
        Size::Half => tr!("half"),
    };
    let Some(panel) = panel else {
        return name;
    };
    let part = size.parts()[0];
    tr!(
        "size-width-height",
        size = &name,
        width = &meridian_paired::part_of(panel.width, part).to_string(),
        height = &meridian_paired::part_of(panel.height, part).to_string()
    )
}

fn rate_names(offered: &[u32]) -> Vec<String> {
    std::iter::once(tr!("automatic"))
        .chain(
            offered
                .iter()
                .map(|millihertz| tr!("hertz-hz", hertz = &millihertz.div_ceil(1000).to_string())),
        )
        .collect()
}

const QUALITIES: [Quality; 3] = [Quality::Automatic, Quality::Sharper, Quality::Faster];

fn quality_name(quality: Quality) -> String {
    match quality {
        Quality::Automatic => tr!("automatic"),
        Quality::Sharper => tr!("sharper"),
        Quality::Faster => tr!("faster"),
    }
}

async fn systemd(
    bus: &zbus::Connection,
    method: &str,
    body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
) -> zbus::Result<zbus::Message> {
    bus.call_method(
        Some(SYSTEMD),
        SYSTEMD_PATH,
        Some(SYSTEMD_MANAGER),
        method,
        body,
    )
    .await
}

async fn allowed() -> Option<bool> {
    let read = async {
        let bus = meridian_loop::bus::session().await?;
        let (file_state,) = systemd(&bus, "GetUnitFileState", &(UNIT,))
            .await?
            .body()
            .deserialize::<(String,)>()?;
        let (path,) = systemd(&bus, "LoadUnit", &(UNIT,))
            .await?
            .body()
            .deserialize::<(zbus::zvariant::OwnedObjectPath,)>()?;
        let active: zbus::zvariant::OwnedValue = bus
            .call_method(
                Some(SYSTEMD),
                path,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &("org.freedesktop.systemd1.Unit", "ActiveState"),
            )
            .await?
            .body()
            .deserialize()?;
        let active = active
            .downcast_ref::<zbus::zvariant::Str<'_>>()
            .ok()
            .is_some_and(|state| state == "active" || state == "activating");
        Ok::<bool, zbus::Error>(file_state == "enabled" && active)
    };
    match read.await {
        Ok(on) => Some(on),
        Err(error) => {
            tracing::warn!("cannot read whether {UNIT} is on: {error}");
            None
        }
    }
}

async fn allow(allowed: bool) -> zbus::Result<()> {
    let bus = meridian_loop::bus::session().await?;
    if allowed {
        systemd(&bus, "EnableUnitFiles", &(vec![UNIT], false, false)).await?;
        systemd(&bus, "Reload", &()).await?;
        systemd(&bus, "StartUnit", &(UNIT, "replace")).await?;
    } else {
        systemd(&bus, "StopUnit", &(UNIT, "replace")).await?;
        systemd(&bus, "DisableUnitFiles", &(vec![UNIT], false)).await?;
        systemd(&bus, "Reload", &()).await?;
    }
    Ok(())
}

fn start_pairing(sender: &Sender<Shown>) -> std::io::Result<Running> {
    let mut program = async_process::Command::new("meridian-stream")
        .arg("pair-show")
        .stdout(async_process::Stdio::piped())
        .stderr(async_process::Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let (running, stopped) = async_channel::bounded(1);
    let sender = sender.clone();
    let output = program
        .stdout
        .take()
        .expect("a pipe, as it was started with");
    meridian_loop::spawn(async move {
        let waiting = async {
            let mut lines = futures_util::io::BufReader::new(output).lines();
            if let Some(Ok(code)) = lines.next().await {
                sender.send(Shown::Streaming(Message::Code(code)));
            }
            program.status().await.is_ok_and(|status| status.success())
        };
        let stopped = async {
            let _ = stopped.recv().await;
            false
        };
        if let futures_util::future::Either::Left((paired, _)) =
            futures_util::future::select(pin!(waiting), pin!(stopped)).await
        {
            sender.send(Shown::Streaming(Message::PairingOver(paired)));
        }
    });
    Ok(Running(running))
}

fn spaced(code: &str) -> String {
    let (start, end) = code.split_at(code.len() / 2);
    format!("{start} {end}")
}

fn pair_with_pc(sender: &Sender<Shown>, address: &str, code: &str) {
    let started = async_process::Command::new("meridian-stream")
        .args([
            OsStr::new("pair-enter"),
            OsStr::new("--"),
            OsStr::new(address),
        ])
        .stdin(async_process::Stdio::piped())
        .stdout(async_process::Stdio::null())
        .stderr(async_process::Stdio::null())
        .spawn();
    let sender = sender.clone();
    let mut program = match started {
        Ok(program) => program,
        Err(error) => {
            tracing::warn!("cannot start pairing with {address}: {error}");
            sender.send(Shown::Streaming(Message::PcPairingOver(false)));
            return;
        }
    };
    let line = format!("{code}\n");
    meridian_loop::spawn(async move {
        let mut input = program
            .stdin
            .take()
            .expect("a pipe, as it was started with");
        let written = input.write_all(line.as_bytes()).await;
        drop(input);
        let ended = program.status().await;
        let paired = written.is_ok() && ended.is_ok_and(|status| status.success());
        sender.send(Shown::Streaming(Message::PcPairingOver(paired)));
    });
}

fn connect(key: &str) {
    let key = key.to_owned();
    meridian_loop::spawn(async move {
        let called = async {
            let activated = (
                "stream-connect",
                vec![zbus::zvariant::Value::from(key.as_str())],
                HashMap::<&str, zbus::zvariant::Value<'_>>::new(),
            );
            meridian_loop::bus::session()
                .await?
                .call_method(
                    Some(SHELL),
                    SHELL_PATH,
                    Some("org.gtk.Actions"),
                    "Activate",
                    &activated,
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
        let code: String = pairing.code.split_whitespace().collect();
        pair_with_pc(&self.sender, pairing.address.trim(), &code);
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

    fn this_pc_group(&self) -> View<Shown> {
        let mut allowing: Vec<View<_>> = Vec::new();
        if let Some(allowed) = self.allowed {
            allowing.push(
                switch_row(
                    tr!("allow-connections"),
                    allowed,
                    Shown::Streaming(Message::Allow(!allowed)),
                )
                .subtitle(tr!("asks-for-your-password-each-time"))
                .into(),
            );
        } else {
            allowing.push(
                list_row(tr!("allow-connections"))
                    .subtitle(tr!("not-available-in-this-session"))
                    .into(),
            );
        }
        let confirm = config::get::<groups::Stream>().confirm_connections;
        allowing.push(
            switch_row(
                tr!("ask-here-each-time"),
                confirm,
                Shown::Streaming(Message::Confirm(!confirm)),
            )
            .subtitle(tr!("someone-at-this-pc-allows-each"))
            .key("confirm-connections")
            .into(),
        );
        let paired: Vec<View<Shown>> = self
            .devices
            .iter()
            .map(|device| {
                list_row(device.name.clone())
                    .suffix(row_button(
                        "user-trash-symbolic",
                        &tr!("forget"),
                        Shown::Streaming(Message::Forget(device.key().to_owned())),
                    ))
                    .key(device.key().to_owned())
            })
            .map(Into::into)
            .collect();
        section(tr!("connect-to-this-pc"))
            .description(tr!("paired-devices-can-show-and-control"))
            .suffix(
                row_button(
                    "list-add-symbolic",
                    &tr!("pair-a-device"),
                    Shown::Streaming(Message::Pair),
                )
                .key("pair"),
            )
            .content(card_list(allowing).key("allowing"))
            .content(card_list(paired).key("devices"))
            .key("this-pc")
            .into()
    }

    fn pcs_group(&self) -> View<Shown> {
        let pcs: Vec<View<Shown>> = self
            .pcs
            .iter()
            .map(|pc| {
                list_row(pc.name.clone())
                    .subtitle(pc.address.clone())
                    .prefix(icon("computer-symbolic", 24.0))
                    .suffix(
                        meridian_toolkit::button(tr!("connect"))
                            .on_press(Shown::Streaming(Message::Connect(pc.key().to_owned())))
                            .key("connect"),
                    )
                    .on_press(Shown::Streaming(Message::Details(pc.key().to_owned())))
                    .key(pc.key().to_owned())
            })
            .map(Into::into)
            .collect();
        let live = config::get::<groups::Stream>().live_previews;
        let previews = switch_row(
            tr!("live-previews"),
            live,
            Shown::Streaming(Message::LivePreviews(!live)),
        )
        .subtitle(tr!("streams-not-shown-keep-playing-in"))
        .key("live-previews");
        let lists = vec![
            card_list(pcs).key("pcs"),
            card_list([previews]).key("previews"),
        ];
        section(tr!("connect-to-another-pc"))
            .description(tr!("its-screen-shows-here-on-a"))
            .suffix(
                row_button(
                    "list-add-symbolic",
                    &tr!("add-a-pc"),
                    Shown::Streaming(Message::PairPc),
                )
                .key("pair-pc"),
            )
            .contents(lists)
            .key("from-a-pc")
            .into()
    }

    fn code_dialog(pairing: &Pairing) -> View<Shown> {
        let content = match pairing {
            Pairing::Waiting { code, here, .. } => {
                let value = |title: String, value: String| {
                    list_row(title).suffix(label(value).opacity(DIM))
                };
                let mut rows = vec![value(tr!("name"), here.name.clone()).key("name")];
                rows.extend(here.local.iter().map(|address| {
                    value(tr!("local-network"), address.to_string()).key(address.to_string())
                }));
                if let Some(address) = &here.tailnet {
                    rows.push(value("Tailscale".to_owned(), address.clone()).key("tailnet"));
                }
                column![
                    label(code.as_deref().map_or_else(String::new, spaced))
                        .font(Font::TITLE)
                        .align(Align::Center, Align::Center),
                    label(tr!("on-the-other-device-press-add"))
                        .wrap()
                        .align(Align::Center, Align::Center),
                    card_list(rows),
                ]
            }
            Pairing::Failed => column![
                label(tr!("no-device-paired-a-code-works"))
                    .wrap()
                    .align(Align::Center, Align::Center)
            ],
        };
        dialog(
            tr!("pair-a-device"),
            Shown::Streaming(Message::Close),
            content
                .spacing(12.0)
                .margin(meridian_toolkit::Insets::all(18.0)),
        )
        .width(DIALOG_WIDTH)
        .into()
    }

    fn field(id: &str, title: String, text: &str) -> View<Shown> {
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
            field.focus_on_show()
        } else {
            field
        };
        entry_row(title, field).key(id.to_owned()).into()
    }

    fn pc_pairing_dialog(ui: &Ui, pairing: &PcPairing) -> View<Shown> {
        let description = if pairing.trying {
            tr!("pairing-2")
        } else if pairing.wrong {
            tr!("that-did-not-work-check-the")
        } else {
            tr!("on-the-pc-press-pair-a")
        };
        let rows = [
            Self::field(ADDRESS_FIELD, tr!("name-or-address"), &pairing.address),
            Self::field(CODE_FIELD, tr!("code"), &pairing.code),
        ];
        let content = sections([section("").description(description).rows(rows)])
            .scrolled()
            .max_content_size(ui.dialog_room());
        form_dialog(tr!("add-a-pc"), content)
            .width(DIALOG_WIDTH)
            .cancel(tr!("cancel"), Shown::Streaming(Message::Close))
            .confirm(
                tr!("add"),
                pairing
                    .ready()
                    .then_some(Shown::Streaming(Message::PairPcNow)),
            )
            .into()
    }

    fn options(&self, pc: &Machine) -> [View<Shown>; 3] {
        let key = pc.key().to_owned();
        let panel = self.panel.as_ref();
        let menu = |id: &str,
                    title: String,
                    names: &[String],
                    chosen: usize,
                    picked: fn(String, usize) -> Message| {
            let key = key.clone();
            combo_row(title, names, chosen, move |at| {
                Shown::Streaming(picked(key.clone(), at))
            })
            .key(id.to_owned())
            .into()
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
                menu(
                    QUALITY_MENU,
                    tr!("quality"),
                    &names,
                    chosen,
                    Message::Quality,
                )
            }
            offered => list_row(tr!("quality"))
                .subtitle(if offered.is_some() {
                    tr!("the-pcs-encoder-has-one-quality")
                } else {
                    tr!("automatic-until-the-pc-tells-what")
                })
                .key(QUALITY_MENU)
                .into(),
        };
        [
            menu(SIZE_MENU, tr!("size"), &sizes, size, Message::Size),
            menu(
                RATE_MENU,
                tr!("refresh-rate"),
                &rate_names,
                rate,
                Message::Rate,
            ),
            quality,
        ]
    }

    fn details_dialog(&self, ui: &Ui, pc: &Machine) -> View<Shown> {
        let key = pc.key().to_owned();
        let content = sections([
            View::from(
                section("")
                    .description(pc.address.clone())
                    .rows(self.options(pc))
                    .key("shown-at"),
            ),
            column![
                meridian_toolkit::button(tr!("connect"))
                    .large()
                    .suggested()
                    .on_press(Shown::Streaming(Message::Connect(key.clone())))
                    .key("connect"),
                View::from(
                    meridian_toolkit::button(tr!("forget-this-pc"))
                        .large()
                        .destructive()
                )
                .on_press(Shown::Streaming(Message::ForgetPc(key.clone())))
                .key("forget"),
            ]
            .spacing(12.0)
            .align(Align::Center, Align::Center)
            .key("buttons")
            .into(),
        ])
        .scrolled()
        .max_content_size(ui.dialog_room());
        dialog(pc.name.clone(), Shown::Streaming(Message::Close), content)
            .width(DIALOG_WIDTH)
            .into()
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
            &Message::Confirm(confirm) => {
                config::change::<groups::Stream>(move |stream| {
                    stream.confirm_connections = confirm;
                });
            }
            &Message::LivePreviews(live) => {
                config::change::<groups::Stream>(move |stream| stream.live_previews = live);
            }
            Message::Allow(allowing) => {
                let (allowing, told) = (*allowing, self.sender.clone());
                self.allowed = Some(allowing);
                meridian_loop::spawn(async move {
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
                        meridian_loop::spawn(async move {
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

    fn view(&self, _: &Ui) -> View<Shown> {
        sections([self.this_pc_group(), self.pcs_group()]).into()
    }

    fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        if let Some(pairing) = &self.pairing {
            return Some(Self::code_dialog(pairing));
        }
        if let Some(pairing) = &self.pc_pairing {
            return Some(Self::pc_pairing_dialog(ui, pairing));
        }
        let pc = self.pc(self.details.as_deref()?)?;
        Some(self.details_dialog(ui, pc))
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

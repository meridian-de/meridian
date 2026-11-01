//! Streaming this session to other devices: whether this computer waits for
//! them, as `meridian-stream.service`, the devices paired with it, as
//! `meridian-stream` keeps them in files named by their keys, and pairing one
//! more with a code that the program shows.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Sender, TITLE_FONT, View, action_row, boxed_list, column, dialog, label,
    preferences_group, preferences_page, style::Style,
};

use crate::{
    rows::{button_row, installed_settings, row_button, switch},
    window::{Message as Shown, Page, Ui},
};

const UNIT: &str = "meridian-stream.service";
const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";
const CODE_WIDTH: f32 = 360.0;

#[derive(Clone, Debug)]
pub enum Message {
    /// Whether it waits for devices, as systemd tells it. None when it cannot
    /// say, as when the unit is not installed.
    Allowed(Option<bool>),
    Allow(bool),
    Pair,
    Code(String),
    PairingOver(bool),
    Forget(PathBuf),
    Close,
}

struct Device {
    name: String,
    file: PathBuf,
}

enum Pairing {
    Waiting {
        _program: Running,
        code: Option<String>,
    },
    Failed,
}

struct Running(gio::Subprocess);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.force_exit();
    }
}

struct Streaming {
    sender: Sender<Shown>,
    settings: Option<gio::Settings>,
    allowed: Option<bool>,
    devices: Vec<Device>,
    pairing: Option<Pairing>,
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
        devices: devices(&devices_directory()),
        pairing: None,
    })
}

fn devices_directory() -> PathBuf {
    glib::user_data_dir().join("meridian-stream/devices")
}

fn devices(directory: &Path) -> Vec<Device> {
    let mut devices: Vec<Device> = std::fs::read_dir(directory)
        .map(|listing| {
            listing
                .filter_map(Result::ok)
                .filter_map(|entry| {
                    let told = std::fs::read(entry.path()).ok()?;
                    let name = String::from_utf8_lossy(&told)
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    Some(Device {
                        name,
                        file: entry.path(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    devices.sort_by_cached_key(|device| device.name.to_lowercase());
    devices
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
                    Ok(running) => Pairing::Waiting {
                        _program: running,
                        code: None,
                    },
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
            Message::PairingOver(paired) => {
                if self.pairing.is_some() {
                    self.pairing = (!paired).then_some(Pairing::Failed);
                }
                self.devices = devices(&devices_directory());
            }
            Message::Forget(file) => {
                if let Err(error) = std::fs::remove_file(file) {
                    tracing::warn!("cannot forget {}: {error}", file.display());
                }
                self.devices = devices(&devices_directory());
            }
            Message::Close => self.pairing = None,
        }
    }

    fn view(&self, _: &Ui, style: &Style) -> View<Shown> {
        let mut allowing = Vec::new();
        if let Some(allowed) = self.allowed {
            allowing.push(meridian_toolkit::switch_row(
                style,
                gettext("Allow Streaming"),
                gettext("Paired devices can show this session, after typing your password"),
                allowed,
                Shown::Streaming(Message::Allow(!allowed)),
            ));
        } else {
            allowing.push(action_row(
                style,
                gettext("Allow Streaming"),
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
                gettext("Someone at this computer allows each device that connects"),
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
                        Shown::Streaming(Message::Forget(device.file.clone())),
                    )],
                    None,
                )
                .key(device.file.to_string_lossy().into_owned())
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
        preferences_page([
            preferences_group(
                String::new(),
                gettext(
                    "While a device streams, the monitors here are dark and everything \
                     moves to it. Any key here brings up the lock screen, and unlocking \
                     takes the session back. A firewall has to let in UDP ports 47990 and 47991.",
                ),
                None,
                [boxed_list(style, false, None, allowing)],
            )
            .key("allowing"),
            preferences_group(
                gettext("Paired Devices"),
                gettext("Devices that entered a code shown here"),
                None,
                [boxed_list(style, false, None, paired)],
            )
            .key("devices"),
        ])
    }

    fn dialog(&self, _: &Ui, style: &Style) -> Option<View<Shown>> {
        let content = match self.pairing.as_ref()? {
            Pairing::Waiting { code, .. } => column([
                label(code.as_deref().map_or_else(String::new, spaced))
                    .font(TITLE_FONT)
                    .align(Align::Center, Align::Center),
                label(gettext(
                    "Type this code on the other device, in its Stream app.",
                ))
                .wrap()
                .align(Align::Center, Align::Center),
            ]),
            Pairing::Failed => column([label(gettext(
                "No device paired. A code is good for two minutes, for three tries.",
            ))
            .wrap()
            .align(Align::Center, Align::Center)]),
        };
        Some(dialog(
            style,
            gettext("Pair a Device"),
            CODE_WIDTH,
            Shown::Streaming(Message::Close),
            content
                .spacing(12.0)
                .margin(meridian_toolkit::Sides::all(18.0)),
        ))
    }
}

//! What the device is and runs: its name, which the hostname service keeps
//! and renames, the system and Meridian's version, and the hardware, all of
//! it copied as text for a bug report.

use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Sender, View, Widget, WidgetInput, WidgetLayout, WidgetLook, column, icon, label,
    preferences_groups, style::Scheme, with_style,
};
use serde::Deserialize;

use crate::{
    rows::{Pill, group, pill, property_row, text_row},
    window::{Message as Shown, Page, Ui},
};

const HOSTNAMED: &str = "org.freedesktop.hostname1";
const HOSTNAMED_PATH: &str = "/org/freedesktop/hostname1";
const NAME: &str = "about:name";
const MARK: f32 = 96.0;
const VERSION: &str = env!("CARGO_PKG_VERSION");

const UNFILLED: [&str; 12] = [
    "",
    "to be filled by o.e.m.",
    "system product name",
    "system manufacturer",
    "system version",
    "default string",
    "not applicable",
    "not specified",
    "none",
    "o.e.m.",
    "oem",
    "type1productconfigid",
];

const ARM_CORES: [(u32, &str); 19] = [
    (0xd03, "Cortex-A53"),
    (0xd04, "Cortex-A35"),
    (0xd05, "Cortex-A55"),
    (0xd07, "Cortex-A57"),
    (0xd08, "Cortex-A72"),
    (0xd09, "Cortex-A73"),
    (0xd0a, "Cortex-A75"),
    (0xd0b, "Cortex-A76"),
    (0xd0d, "Cortex-A77"),
    (0xd41, "Cortex-A78"),
    (0xd44, "Cortex-X1"),
    (0xd46, "Cortex-A510"),
    (0xd47, "Cortex-A710"),
    (0xd48, "Cortex-X2"),
    (0xd4d, "Cortex-A715"),
    (0xd4e, "Cortex-X3"),
    (0xd80, "Cortex-A520"),
    (0xd81, "Cortex-A720"),
    (0xd82, "Cortex-X4"),
];
const ARM: u32 = 0x41;

#[derive(Clone)]
pub enum Message {
    Hostnamed(gio::DBusProxy),
    Changed,
    Gpu(String),
    Rename(String),
    Copy,
}

#[derive(Deserialize)]
struct Told {
    gpu: String,
}

struct About {
    sender: Sender<Shown>,
    proxy: Option<gio::DBusProxy>,
    gpu: Option<String>,
    device: Device,
}

#[derive(Debug, Default, PartialEq)]
struct Device {
    system: Option<String>,
    kernel: Option<String>,
    model: Option<String>,
    processor: Option<String>,
    memory: Option<String>,
    storage: Option<String>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let told = sender.clone();
    glib::spawn_future_local(async move {
        let Ok(proxy) = gio::DBusProxy::for_bus_future(
            gio::BusType::System,
            gio::DBusProxyFlags::NONE,
            None,
            HOSTNAMED,
            HOSTNAMED_PATH,
            HOSTNAMED,
        )
        .await
        else {
            return;
        };
        told.send(Shown::About(Message::Hostnamed(proxy.clone())));
        let changed = told.clone();
        crate::rows::follow(&proxy, move |_| {
            changed.send(Shown::About(Message::Changed));
        });
    });
    let told = sender.clone();
    glib::spawn_future_local(async move {
        match crate::meridian::ask::<Told>("gpu").await {
            Ok(Told { gpu }) => told.send(Shown::About(Message::Gpu(gpu))),
            Err(error) => tracing::warn!("the GPU is not known: {error}"),
        }
    });
    let mut device = Device::read(Path::new("/"));
    device.system = glib::os_info("PRETTY_NAME")
        .or_else(|| glib::os_info("NAME"))
        .map(Into::into);
    Box::new(About {
        sender: sender.clone(),
        proxy: None,
        gpu: None,
        device,
    })
}

impl About {
    fn running(&self) -> Option<&gio::DBusProxy> {
        self.proxy
            .as_ref()
            .filter(|proxy| proxy.name_owner().is_some())
    }

    fn name(&self) -> String {
        let property = |name: &str| {
            self.running()?
                .cached_property(name)?
                .get::<String>()
                .filter(|value| !value.is_empty())
        };
        property("PrettyHostname")
            .or_else(|| property("StaticHostname"))
            .or_else(|| property("Hostname"))
            .unwrap_or_else(|| glib::host_name().into())
    }

    fn software(&self) -> Vec<(String, String)> {
        let device = &self.device;
        [
            (gettext("System"), device.system.clone()),
            (gettext("Kernel"), device.kernel.clone()),
            ("Meridian".to_owned(), Some(VERSION.to_owned())),
        ]
        .into_iter()
        .filter_map(|(title, value)| Some((title, value?)))
        .collect()
    }

    fn hardware(&self) -> Vec<(String, String)> {
        let device = &self.device;
        [
            (gettext("Model"), device.model.clone()),
            (gettext("Processor"), device.processor.clone()),
            (gettext("Memory"), device.memory.clone()),
            (gettext("Graphics"), self.gpu.clone()),
            (gettext("Storage"), device.storage.clone()),
        ]
        .into_iter()
        .filter_map(|(title, value)| Some((title, value?)))
        .collect()
    }

    fn details(&self) -> String {
        std::iter::once((gettext("Device Name"), self.name()))
            .chain(self.software())
            .chain(self.hardware())
            .fold(String::new(), |mut details, (title, value)| {
                let _ = writeln!(details, "{title}: {value}");
                details
            })
    }
}

impl Page for About {
    fn update(&mut self, ui: &Ui, message: &Shown) {
        let Shown::About(message) = message else {
            return;
        };
        match message {
            Message::Hostnamed(proxy) => self.proxy = Some(proxy.clone()),
            Message::Changed => {}
            Message::Gpu(name) => self.gpu = (!name.is_empty()).then(|| name.clone()),
            Message::Rename(name) => {
                let name = name.trim();
                if let Some(proxy) = self.running()
                    && !name.is_empty()
                    && name != self.name()
                {
                    rename(proxy, name.to_owned());
                }
            }
            Message::Copy => {
                if let Some(display) = ui.display() {
                    display.copy(self.details());
                    self.sender.send(Shown::Toast(gettext("Details copied")));
                }
            }
        }
    }

    fn view(&self, ui: &Ui) -> View<Shown> {
        // Other programs read the one `meridian` icon, the dark tile, which
        // the light style shows its own paper tile in place of.
        let head = column![
            with_style(|style| {
                let mark = match style.scheme {
                    Scheme::Light => "meridian-light",
                    Scheme::Dark => "meridian",
                };
                icon(mark, MARK)
            })
            .align(Align::Center, Align::Center),
            label("Meridian")
                .font(meridian_toolkit::Font::TITLE)
                .align(Align::Center, Align::Center),
            label(VERSION)
                .opacity(meridian_toolkit::style::DIM)
                .align(Align::Center, Align::Center),
        ]
        .spacing(6.0);
        let name = if self.running().is_some() {
            text_row(ui, NAME, gettext("Device Name"), &self.name(), |name| {
                Shown::About(Message::Rename(name))
            })
        } else {
            property_row(gettext("Device Name"), self.name()).key(NAME)
        };
        let rows = |properties: Vec<(String, String)>| {
            properties
                .into_iter()
                .map(|(title, value)| {
                    let key = title.clone();
                    property_row(title, value).key(key)
                })
                .collect::<Vec<_>>()
        };
        preferences_groups([
            head.key("head").into(),
            group("", "", [name]).key("name"),
            group(gettext("Software"), "", rows(self.software())).key("software"),
            group(gettext("Hardware"), "", rows(self.hardware())).key("hardware"),
            pill(gettext("Copy Details"), Pill::Plain)
                .on_press(Shown::About(Message::Copy))
                .align(Align::Center, Align::Center)
                .key("copy"),
        ])
    }
}

fn rename(proxy: &gio::DBusProxy, name: String) {
    let proxy = proxy.clone();
    glib::spawn_future_local(async move {
        // No timeout: the administrator may take a while over the password.
        let call = |method: &'static str, value: String| {
            proxy.call_future(
                method,
                Some(&(value, true).to_variant()),
                gio::DBusCallFlags::NONE,
                i32::MAX,
            )
        };
        if let Err(error) = call("SetPrettyHostname", name.clone()).await {
            tracing::warn!("hostnamed did not rename the device to {name:?}: {error}");
            return;
        }
        let network = network_name(&name);
        if network.is_empty() {
            return;
        }
        if let Err(error) = call("SetStaticHostname", network.clone()).await {
            tracing::warn!("hostnamed did not set the hostname {network:?}: {error}");
        }
    });
}

fn network_name(name: &str) -> String {
    let mut network = String::new();
    for character in name.chars() {
        if character.is_ascii_alphanumeric() {
            network.push(character.to_ascii_lowercase());
        } else if !network.is_empty() && !network.ends_with('-') {
            network.push('-');
        }
    }
    network.truncate(63);
    network.trim_end_matches('-').to_owned()
}

impl Device {
    fn read(root: &Path) -> Self {
        let read = |path: &str| text(&root.join(path));
        let kernel = read("proc/sys/kernel/osrelease").map(|release| {
            let kind = read("proc/sys/kernel/ostype").unwrap_or_else(|| "Linux".to_owned());
            format!("{kind} {release}")
        });
        let soc = read("sys/devices/soc0/family")
            .zip(read("sys/devices/soc0/machine"))
            .map(|(family, machine)| format!("{family} {machine}"));
        Self {
            system: None,
            kernel,
            model: model(root),
            processor: read("proc/cpuinfo").and_then(|cpuinfo| processor(&cpuinfo, soc)),
            memory: read("proc/meminfo").and_then(|meminfo| memory(&meminfo)),
            storage: storage(&root.join("sys/block")),
        }
    }
}

fn text(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    (!text.is_empty()).then(|| text.to_owned())
}

fn model(root: &Path) -> Option<String> {
    if let Some(model) = text(&root.join("sys/firmware/devicetree/base/model")) {
        return Some(model);
    }
    let dmi = root.join("sys/class/dmi/id");
    let read = |name: &str| {
        text(&dmi.join(name)).filter(|value| !UNFILLED.contains(&value.to_lowercase().as_str()))
    };
    let (vendor, product) = match (read("sys_vendor"), read("product_name")) {
        // Its product name is a part number; the version is the model.
        (Some(vendor), product) if vendor == "LENOVO" => {
            (Some(vendor), read("product_version").or(product))
        }
        (vendor, Some(product)) => (vendor, Some(product)),
        _ => (read("board_vendor"), read("board_name")),
    };
    let product = product?;
    match vendor {
        Some(vendor)
            if !product
                .to_lowercase()
                .starts_with(&vendor.split_whitespace().next()?.to_lowercase()) =>
        {
            Some(format!("{vendor} {product}"))
        }
        _ => Some(product),
    }
}

fn processor(cpuinfo: &str, soc: Option<String>) -> Option<String> {
    let field = |line: &str, key: &str| {
        let (name, value) = line.split_once(':')?;
        (name.trim() == key).then(|| value.trim().to_owned())
    };
    let threads = cpuinfo
        .lines()
        .filter(|line| field(line, "processor").is_some())
        .count();
    if threads == 0 {
        return None;
    }
    if let Some(model) = cpuinfo.lines().find_map(|line| field(line, "model name")) {
        let model = model.split_whitespace().collect::<Vec<_>>().join(" ");
        return Some(format!("{model} × {threads}"));
    }
    if let Some(soc) = soc {
        return Some(format!("{soc} × {threads}"));
    }
    let hex = |value: String| u32::from_str_radix(value.trim_start_matches("0x"), 16).ok();
    let mut implementer = None;
    let mut cores: Vec<(&str, usize)> = Vec::new();
    for line in cpuinfo.lines() {
        if let Some(value) = field(line, "CPU implementer") {
            implementer = hex(value);
        } else if let Some(part) = field(line, "CPU part").and_then(hex) {
            let name = ARM_CORES
                .iter()
                .find(|&&(known, _)| implementer == Some(ARM) && known == part)
                .map(|&(_, name)| name);
            let Some(name) = name else {
                return Some(format!("{} × {threads}", std::env::consts::ARCH));
            };
            match cores.iter_mut().find(|(kind, _)| *kind == name) {
                Some((_, count)) => *count += 1,
                None => cores.push((name, 1)),
            }
        }
    }
    if cores.is_empty() {
        return Some(format!("{} × {threads}", std::env::consts::ARCH));
    }
    Some(
        cores
            .iter()
            .map(|(name, count)| format!("{name} × {count}"))
            .collect::<Vec<_>>()
            .join(", "),
    )
}

fn memory(meminfo: &str) -> Option<String> {
    let kilobytes: u64 = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))?
        .trim()
        .strip_suffix("kB")?
        .trim()
        .parse()
        .ok()?;
    // Memory comes in powers of two, so it is told in them.
    Some(glib::format_size_full(kilobytes * 1024, glib::FormatSizeFlags::IEC_UNITS).into())
}

fn storage(block: &Path) -> Option<String> {
    let mut bytes = 0;
    for entry in fs::read_dir(block).ok()?.flatten() {
        let path: PathBuf = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !path.join("device").exists()
            || name.contains("boot")
            || name.contains("rpmb")
            || text(&path.join("removable")).as_deref() == Some("1")
        {
            continue;
        }
        let sectors: u64 = text(&path.join("size"))
            .and_then(|size| size.parse().ok())
            .unwrap_or(0);
        bytes += sectors * 512;
    }
    (bytes > 0).then(|| glib::format_size(bytes).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(files: &[(&str, &str)]) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "meridian-about-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).expect("the root made");
        for (path, text) in files {
            let file = root.join(path);
            fs::create_dir_all(file.parent().expect("a folder")).expect("a folder made");
            fs::write(file, text).expect("a file written");
        }
        root
    }

    const X86: &str = "processor\t: 0\nvendor_id\t: AuthenticAMD\n\
                       model name\t: AMD Ryzen 7 5800X  8-Core Processor\n\n\
                       processor\t: 1\nmodel name\t: AMD Ryzen 7 5800X  8-Core Processor\n";

    fn arm(cores: &[(u32, u32)]) -> String {
        let mut cpuinfo = String::new();
        for (at, (implementer, part)) in cores.iter().enumerate() {
            let _ = write!(
                cpuinfo,
                "processor\t: {at}\nCPU implementer\t: {implementer:#x}\nCPU part\t: {part:#x}\n\n"
            );
        }
        cpuinfo
    }

    #[test]
    fn a_processor_is_named_by_its_model_its_chip_or_its_cores() {
        assert_eq!(
            processor(X86, None).as_deref(),
            Some("AMD Ryzen 7 5800X 8-Core Processor × 2")
        );
        let phone = arm(&[(0x51, 0x805), (0x51, 0x805), (ARM, 0xd0d), (ARM, 0xd0d)]);
        assert_eq!(
            processor(&phone, Some("Snapdragon SM8250".to_owned())).as_deref(),
            Some("Snapdragon SM8250 × 4")
        );
        let board = arm(&[
            (ARM, 0xd0b),
            (ARM, 0xd0b),
            (ARM, 0xd05),
            (ARM, 0xd05),
            (ARM, 0xd05),
        ]);
        assert_eq!(
            processor(&board, None).as_deref(),
            Some("Cortex-A76 × 2, Cortex-A55 × 3")
        );
        assert_eq!(
            processor(&phone, None),
            Some(format!("{} × 4", std::env::consts::ARCH)),
            "cores not known"
        );
        assert_eq!(processor("", None), None);
    }

    #[test]
    fn a_device_reads_what_the_kernel_shows_of_it() {
        let root = root(&[
            ("proc/sys/kernel/ostype", "Linux\n"),
            ("proc/sys/kernel/osrelease", "7.3.3-142.aarch64\n"),
            ("proc/cpuinfo", X86),
            (
                "proc/meminfo",
                "MemTotal:        7706400 kB\nMemFree: 1 kB\n",
            ),
            ("sys/firmware/devicetree/base/model", "Xiaomi Pad 6\0"),
            ("sys/block/sda/device/vendor", "UFS"),
            ("sys/block/sda/removable", "0\n"),
            ("sys/block/sda/size", "495042560\n"),
            ("sys/block/sdb/device/vendor", "UFS"),
            ("sys/block/sdb/removable", "0\n"),
            ("sys/block/sdb/size", "32768\n"),
            ("sys/block/sr0/device/vendor", "DVD"),
            ("sys/block/sr0/removable", "1\n"),
            ("sys/block/sr0/size", "1000000\n"),
            ("sys/block/mmcblk0boot0/device/type", "MMC"),
            ("sys/block/mmcblk0boot0/size", "8192\n"),
            ("sys/block/zram0/size", "16000000\n"),
        ]);
        let device = Device::read(&root);
        fs::remove_dir_all(&root).expect("the root removed");
        assert_eq!(
            device,
            Device {
                system: None,
                kernel: Some("Linux 7.3.3-142.aarch64".to_owned()),
                model: Some("Xiaomi Pad 6".to_owned()),
                processor: Some("AMD Ryzen 7 5800X 8-Core Processor × 2".to_owned()),
                memory: Some("7.3\u{a0}GiB".to_owned()),
                storage: Some(glib::format_size((495_042_560 + 32768) * 512).into()),
            }
        );
    }

    #[test]
    fn a_model_left_unfilled_by_the_maker_is_the_boards() {
        let dmi = |files: &[(&str, &str)]| {
            let files: Vec<(String, &str)> = files
                .iter()
                .map(|(name, text)| (format!("sys/class/dmi/id/{name}"), *text))
                .collect();
            let files: Vec<(&str, &str)> = files
                .iter()
                .map(|(name, text)| (name.as_str(), *text))
                .collect();
            let root = root(&files);
            let model = model(&root);
            fs::remove_dir_all(&root).expect("the root removed");
            model
        };
        assert_eq!(
            dmi(&[
                ("sys_vendor", "Dell Inc.\n"),
                ("product_name", "XPS 13 9310\n")
            ])
            .as_deref(),
            Some("Dell Inc. XPS 13 9310")
        );
        assert_eq!(
            dmi(&[
                ("sys_vendor", "HP\n"),
                ("product_name", "HP EliteBook 840 G8\n")
            ])
            .as_deref(),
            Some("HP EliteBook 840 G8")
        );
        assert_eq!(
            dmi(&[
                ("sys_vendor", "LENOVO\n"),
                ("product_name", "20XW0055GE\n"),
                ("product_version", "ThinkPad X1 Carbon Gen 9\n"),
            ])
            .as_deref(),
            Some("LENOVO ThinkPad X1 Carbon Gen 9")
        );
        assert_eq!(
            dmi(&[
                ("sys_vendor", "To Be Filled By O.E.M.\n"),
                ("product_name", "To Be Filled By O.E.M.\n"),
                ("board_vendor", "ASRock\n"),
                ("board_name", "B550M Steel Legend\n"),
            ])
            .as_deref(),
            Some("ASRock B550M Steel Legend")
        );
        assert_eq!(dmi(&[]), None);
    }

    #[test]
    fn a_name_for_the_network_keeps_letters_and_digits() {
        assert_eq!(network_name("Studio PC"), "studio-pc");
        assert_eq!(network_name("Олена's  Laptop!"), "s-laptop");
        assert_eq!(network_name("  --  "), "");
        assert_eq!(network_name(&"a".repeat(70)).len(), 63);
    }
}

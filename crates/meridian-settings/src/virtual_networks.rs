//! Virtual networks on the Network page: libvirt's, with whether they run,
//! their address and bridge, and the virtual machines on them, so that a
//! bridge that is up has its reason shown. Read only, from libvirt's
//! read-only connection, which asks for no password, each time the page is
//! shown.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f, ngettext_f};

use crate::rows::object;

#[derive(Debug, Default, PartialEq, Eq)]
struct VirtualNetwork {
    name: String,
    active: bool,
    bridge: String,
    address: Option<String>,
    machines: Vec<String>,
}

struct Shown {
    group: adw::PreferencesGroup,
    list: gtk::ListBox,
    reading: RefCell<Option<glib::JoinHandle<()>>>,
}

pub fn follow(builder: &gtk::Builder, page: &gtk::Widget) {
    let shown = Rc::new(Shown {
        group: object(builder, "virtual_group"),
        list: object(builder, "virtual_networks"),
        reading: RefCell::default(),
    });
    if glib::find_program_in_path("virsh").is_none() {
        return;
    }
    page.connect_map(move |_| {
        let weak = Rc::downgrade(&shown);
        let reading = glib::spawn_future_local(async move {
            let networks = read().await;
            if let Some(shown) = weak.upgrade() {
                shown.show(&networks);
            }
        });
        if let Some(earlier) = shown.reading.replace(Some(reading)) {
            earlier.abort();
        }
    });
}

impl Shown {
    fn show(&self, networks: &[VirtualNetwork]) {
        self.list.remove_all();
        for network in networks {
            let subtitle = match (&network.address, network.active) {
                (_, false) => gettext("Not running"),
                (Some(address), true) => gettext_f(
                    "{address} on {bridge}",
                    &[("address", address), ("bridge", &network.bridge)],
                ),
                (None, true) => network.bridge.clone(),
            };
            let subtitle = match network.machines.len() {
                0 => subtitle,
                count => ngettext_f(
                    "{network} · {count} machine",
                    "{network} · {count} machines",
                    u32::try_from(count).unwrap_or(u32::MAX),
                    &[("network", &subtitle), ("count", &count.to_string())],
                ),
            };
            let title = glib::markup_escape_text(&network.name);
            let subtitle = glib::markup_escape_text(&subtitle);
            if network.machines.is_empty() {
                let row = adw::ActionRow::builder()
                    .title(title)
                    .subtitle(subtitle)
                    .build();
                row.add_prefix(&gtk::Image::from_icon_name("network-workgroup-symbolic"));
                self.list.append(&row);
                continue;
            }
            let row = adw::ExpanderRow::builder()
                .title(title)
                .subtitle(subtitle)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name("network-workgroup-symbolic"));
            for machine in &network.machines {
                let machine = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(machine))
                    .build();
                machine.add_prefix(&gtk::Image::from_icon_name("computer-symbolic"));
                row.add_row(&machine);
            }
            self.list.append(&row);
        }
        self.group.set_visible(!networks.is_empty());
    }
}

async fn virsh(arguments: &[&str]) -> Option<String> {
    let mut command = vec!["virsh", "-r", "-c", "qemu:///system"];
    command.extend_from_slice(arguments);
    let command: Vec<&std::ffi::OsStr> = command.iter().map(std::ffi::OsStr::new).collect();
    let process = gio::Subprocess::newv(
        &command,
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
    )
    .ok()?;
    let (out, _) = process.communicate_utf8_future(None).await.ok()?;
    process
        .is_successful()
        .then(|| out.map(String::from))
        .flatten()
}

async fn read() -> Vec<VirtualNetwork> {
    let Some(names) = virsh(&["net-list", "--all", "--name"]).await else {
        return Vec::new();
    };
    let mut networks = Vec::new();
    for name in names.lines().map(str::trim).filter(|name| !name.is_empty()) {
        let info = virsh(&["net-info", name]).await.unwrap_or_default();
        let definition = virsh(&["net-dumpxml", name]).await.unwrap_or_default();
        networks.push(VirtualNetwork {
            name: name.to_owned(),
            active: field(&info, "Active") == Some("yes"),
            bridge: field(&info, "Bridge").unwrap_or_default().to_owned(),
            address: address(&definition),
            machines: Vec::new(),
        });
    }
    let running = virsh(&["list", "--name"]).await.unwrap_or_default();
    for machine in running
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        let interfaces = virsh(&["domiflist", machine]).await.unwrap_or_default();
        for (kind, source) in sources(&interfaces) {
            let on = networks.iter_mut().find(|network| match kind {
                "network" => network.name == source,
                _ => network.bridge == source,
            });
            if let Some(network) = on
                && !network.machines.iter().any(|known| known == machine)
            {
                network.machines.push(machine.to_owned());
            }
        }
    }
    networks
}

fn field<'a>(info: &'a str, key: &str) -> Option<&'a str> {
    info.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        (name.trim() == key).then(|| value.trim())
    })
}

fn address(definition: &str) -> Option<String> {
    let start = definition.find("<ip ")?;
    let tag = &definition[start..start + definition[start..].find('>')?];
    let attribute = |name: &str| {
        let at = tag.find(&format!(" {name}="))? + name.len() + 2;
        let quote = tag[at..]
            .chars()
            .next()
            .filter(|&quote| quote == '\'' || quote == '"')?;
        let value = &tag[at + 1..];
        Some(value[..value.find(quote)?].to_owned())
    };
    let host = attribute("address")?;
    let prefix = attribute("prefix").or_else(|| {
        let mask: std::net::Ipv4Addr = attribute("netmask")?.parse().ok()?;
        Some(u32::from(mask).count_ones().to_string())
    });
    Some(prefix.map_or_else(|| host.clone(), |prefix| format!("{host}/{prefix}")))
}

fn sources(table: &str) -> Vec<(&str, &str)> {
    table
        .lines()
        .skip_while(|line| !line.trim_start().starts_with('-'))
        .skip(1)
        .filter_map(|line| {
            let mut columns = line.split_whitespace();
            let (_, kind, source) = (columns.next()?, columns.next()?, columns.next()?);
            Some((kind, source))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_network_s_state_and_bridge_are_read() {
        let info = "Name:           default\nActive:         yes\nBridge:         virbr0\n";
        assert_eq!(field(info, "Active"), Some("yes"));
        assert_eq!(field(info, "Bridge"), Some("virbr0"));
    }

    #[test]
    fn the_address_takes_its_prefix_from_a_netmask_or_as_given() {
        assert_eq!(
            address("<network><ip address='192.168.122.1' netmask='255.255.255.0'>"),
            Some("192.168.122.1/24".to_owned())
        );
        assert_eq!(
            address(r#"<ip family="ipv6" address="fd00::1" prefix="64"/>"#),
            Some("fd00::1/64".to_owned())
        );
        assert_eq!(address("<network><bridge name='br0'/></network>"), None);
    }

    #[test]
    fn an_unquoted_address_is_none() {
        assert_eq!(address("<ip address=é192.168.122.1é>"), None);
    }

    #[test]
    fn a_machine_s_interfaces_name_their_networks() {
        let table = " Interface   Type      Source    Model    MAC\n\
                     -------------------------------------------------------\n \
                     vnet0       network   default   virtio   52:54:00:12:34:56\n \
                     vnet1       bridge    br0       e1000    52:54:00:65:43:21\n";
        assert_eq!(sources(table), [("network", "default"), ("bridge", "br0")]);
    }
}

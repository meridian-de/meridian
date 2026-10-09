//! The proxy on the Network page: none, a configuration found at a URL, or
//! proxies given by hand, in the desktop's proxy settings that apps follow.

use std::rc::Rc;

use adw::prelude::*;

use crate::rows::{bind_choices, installed_settings, object};

const SCHEMA: &str = "org.gnome.system.proxy";
const MANUAL: [(&str, &str); 3] = [
    ("http", "proxy_http"),
    ("https", "proxy_https"),
    ("socks", "proxy_socks"),
];

struct Proxy {
    settings: gio::Settings,
    mode: adw::ComboRow,
    url: adw::EntryRow,
    manual: Vec<(gio::Settings, adw::EntryRow)>,
    ignored: adw::EntryRow,
}

pub fn follow(builder: &gtk::Builder) {
    let group: adw::PreferencesGroup = object(builder, "proxy_group");
    let Some(settings) = installed_settings(SCHEMA) else {
        return;
    };
    group.set_visible(true);
    let proxy = Rc::new(Proxy {
        mode: object(builder, "proxy_mode"),
        url: object(builder, "proxy_url"),
        manual: MANUAL
            .iter()
            .map(|(child, row)| (settings.child(child), object(builder, row)))
            .collect(),
        ignored: object(builder, "proxy_ignored"),
        settings,
    });
    bind_choices(
        &proxy.mode,
        &proxy.settings,
        "mode",
        ["none", "auto", "manual"]
            .map(ToVariant::to_variant)
            .to_vec(),
        None,
    );
    proxy.url.connect_apply({
        let settings = proxy.settings.clone();
        move |row| {
            let _ = settings.set_string("autoconfig-url", row.text().trim());
        }
    });
    for (settings, row) in &proxy.manual {
        let settings = settings.clone();
        row.connect_apply(move |row| {
            let (host, port) = host_and_port(&row.text());
            let _ = settings.set_string("host", &host);
            let _ = settings.set_int("port", port);
        });
    }
    proxy.ignored.connect_apply({
        let settings = proxy.settings.clone();
        move |row| {
            let hosts: Vec<String> = row
                .text()
                .split(',')
                .map(str::trim)
                .filter(|host| !host.is_empty())
                .map(str::to_owned)
                .collect();
            let _ = settings.set_value("ignore-hosts", &hosts.to_variant());
        }
    });
    proxy.show();
    let weak = Rc::downgrade(&proxy);
    let changed = move || {
        if let Some(proxy) = weak.upgrade() {
            proxy.show();
        }
    };
    for settings in std::iter::once(&proxy.settings).chain(proxy.manual.iter().map(|(s, _)| s)) {
        let changed = changed.clone();
        settings.connect_changed(None, move |_, _| changed());
    }
    // The settings keep the proxy for as long as the page is there.
    let held = Rc::clone(&proxy);
    group.connect_destroy(move |_| {
        let _ = &held;
    });
}

impl Proxy {
    fn show(&self) {
        let mode = self.settings.string("mode");
        self.url.set_visible(mode == "auto");
        for (_, row) in &self.manual {
            row.set_visible(mode == "manual");
        }
        self.ignored.set_visible(mode == "manual");
        let shown = |row: &adw::EntryRow, text: &str| {
            if !row.has_focus() {
                row.set_text(text);
            }
        };
        shown(&self.url, &self.settings.string("autoconfig-url"));
        for (settings, row) in &self.manual {
            let host = settings.string("host");
            let text = match settings.int("port") {
                _ if host.is_empty() => String::new(),
                0 => host.to_string(),
                port => format!("{host}:{port}"),
            };
            shown(row, &text);
        }
        let ignored: Vec<String> = self
            .settings
            .value("ignore-hosts")
            .get::<Vec<String>>()
            .unwrap_or_default();
        shown(&self.ignored, &ignored.join(", "));
    }
}

fn host_and_port(text: &str) -> (String, i32) {
    let text = text.trim();
    let text = text
        .split_once("://")
        .map_or(text, |(_, rest)| rest)
        .trim_end_matches('/');
    match text.rsplit_once(':') {
        // An IPv6 address alone has colons of its own.
        Some((host, port)) if !host.ends_with(':') => match port.parse() {
            Ok(port) => (host.trim_matches(['[', ']']).to_owned(), port),
            Err(_) => (text.to_owned(), 0),
        },
        _ => (text.to_owned(), 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proxy_typed_is_split_into_its_host_and_port() {
        assert_eq!(
            host_and_port("proxy.example.com:3128"),
            ("proxy.example.com".to_owned(), 3128)
        );
        assert_eq!(
            host_and_port(" http://proxy:8080/ "),
            ("proxy".to_owned(), 8080)
        );
        assert_eq!(host_and_port("proxy"), ("proxy".to_owned(), 0));
        assert_eq!(
            host_and_port("[fd00::1]:1080"),
            ("fd00::1".to_owned(), 1080)
        );
    }
}

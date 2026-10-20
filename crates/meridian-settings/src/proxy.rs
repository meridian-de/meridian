//! The proxy on the Network page: none, a configuration found at a URL, or
//! proxies given by hand, in the desktop's proxy settings that apps follow.

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{Sender, View, style::Style};

use crate::{
    network::Message as Network,
    rows::{Choice, choices, group, installed_settings, text_row, write},
    window::{Message as Shown, Ui},
};

const SCHEMA: &str = "org.gnome.system.proxy";
const MANUAL: [&str; 3] = ["http", "https", "socks"];

/// What is applied, as typed.
#[derive(Clone)]
pub enum Message {
    Url(String),
    /// The proxy of `MANUAL` at this place.
    Manual(usize, String),
    Ignored(String),
}

pub struct Proxy {
    settings: gio::Settings,
    manual: Vec<gio::Settings>,
}

impl Proxy {
    pub fn follow(sender: &Sender<Shown>) -> Option<Self> {
        let settings = installed_settings(sender, SCHEMA)?;
        let manual = MANUAL
            .iter()
            .map(|child| {
                let child = settings.child(child);
                let sender = sender.clone();
                child.connect_changed(None, move |_, _| sender.send(Shown::Refresh));
                child
            })
            .collect();
        Some(Self { settings, manual })
    }

    pub fn update(&self, message: &Message) {
        match message {
            Message::Url(url) => write(&self.settings, "autoconfig-url", &url.trim().to_variant()),
            Message::Manual(at, typed) => {
                if let Some(settings) = self.manual.get(*at) {
                    let (host, port) = host_and_port(typed);
                    write(settings, "host", &host.to_variant());
                    write(settings, "port", &port.to_variant());
                }
            }
            Message::Ignored(typed) => {
                let hosts: Vec<String> = typed
                    .split(',')
                    .map(str::trim)
                    .filter(|host| !host.is_empty())
                    .map(str::to_owned)
                    .collect();
                write(&self.settings, "ignore-hosts", &hosts.to_variant());
            }
        }
    }

    pub fn group(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let told = |message: Message| Shown::Network(Network::Proxy(message));
        let mut rows = vec![choices(
            ui,
            style,
            &self.settings,
            "mode",
            gettext("Mode"),
            "",
            vec![
                Choice::new("none", gettext("Off")),
                Choice::new("auto", gettext("Automatic")),
                Choice::new("manual", gettext("Manual")),
            ],
            None,
        )];
        match self.settings.string("mode").as_str() {
            "auto" => rows.push(text_row(
                ui,
                style,
                "proxy:url",
                gettext("Configuration URL"),
                &self.settings.string("autoconfig-url"),
                move |typed| told(Message::Url(typed)),
            )),
            "manual" => {
                let titles = [
                    gettext("HTTP Proxy"),
                    gettext("HTTPS Proxy"),
                    gettext("SOCKS Proxy"),
                ];
                for (at, (settings, title)) in self.manual.iter().zip(titles).enumerate() {
                    let host = settings.string("host");
                    let text = match settings.int("port") {
                        _ if host.is_empty() => String::new(),
                        0 => host.to_string(),
                        port => format!("{host}:{port}"),
                    };
                    rows.push(text_row(
                        ui,
                        style,
                        &format!("proxy:{}", MANUAL[at]),
                        title,
                        &text,
                        move |typed| told(Message::Manual(at, typed)),
                    ));
                }
                let ignored: Vec<String> = self
                    .settings
                    .value("ignore-hosts")
                    .get::<Vec<String>>()
                    .unwrap_or_default();
                rows.push(text_row(
                    ui,
                    style,
                    "proxy:ignored",
                    gettext("Not Through the Proxy"),
                    &ignored.join(", "),
                    move |typed| told(Message::Ignored(typed)),
                ));
            }
            _ => {}
        }
        group(style, gettext("Proxy"), "", rows).key("proxy")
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

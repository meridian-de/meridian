//! The camera's flash light, lit as a torch. Its LED is the one whose
//! function, the last part of its name, is a torch or a flash; logind sets
//! its brightness for the session's user, who needs no rights of their own
//! for it.

use std::path::Path;

use glib::prelude::*;

use super::Event;
use crate::bar::{Bars, Message};

const LEDS: &str = "/sys/class/leds";

pub(super) struct Torch {
    name: String,
    max: u32,
    lit: bool,
}

impl Torch {
    pub(super) fn find() -> Option<Self> {
        let names: Vec<String> = std::fs::read_dir(LEDS)
            .ok()?
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect();
        let name = flash_led(&names)?.to_owned();
        let max = read(&name, "max_brightness").filter(|&max| max > 0)?;
        let lit = read(&name, "brightness").is_some_and(|level| level > 0);
        Some(Self { name, max, lit })
    }

    pub(super) fn lit(&self) -> bool {
        self.lit
    }

    pub(super) fn refresh(&mut self) {
        self.lit = read(&self.name, "brightness").is_some_and(|level| level > 0);
    }
}

fn read(name: &str, file: &str) -> Option<u32> {
    std::fs::read_to_string(Path::new(LEDS).join(name).join(file))
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn flash_led(names: &[String]) -> Option<&str> {
    let function = |name: &&String| name.rsplit(':').next().unwrap_or_default().to_owned();
    ["torch", "flash"].iter().find_map(|wanted| {
        names
            .iter()
            .find(|name| function(name).starts_with(wanted))
            .map(String::as_str)
    })
}

impl Bars {
    pub(in crate::bar) fn refresh_torch(&mut self) {
        if let Some(torch) = &mut self.center.torch {
            torch.refresh();
        }
    }

    pub(super) fn torch_pressed(&mut self) {
        let Some(torch) = &self.center.torch else {
            return;
        };
        let level = if torch.lit { 0 } else { torch.max };
        let parameters = ("leds", torch.name.as_str(), level).to_variant();
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            let reply = match gio::bus_get_future(gio::BusType::System).await {
                Ok(system) => {
                    system
                        .call_future(
                            Some("org.freedesktop.login1"),
                            "/org/freedesktop/login1/session/auto",
                            "org.freedesktop.login1.Session",
                            "SetBrightness",
                            Some(&parameters),
                            None,
                            gio::DBusCallFlags::NONE,
                            -1,
                        )
                        .await
                }
                Err(error) => Err(error),
            };
            if let Err(error) = reply {
                tracing::warn!("logind did not light the torch: {error}");
            }
            sender.send(Message::Center(Event::TorchSet));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::flash_led;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|&name| name.to_owned()).collect()
    }

    #[test]
    fn a_torch_is_taken_before_a_flash_and_other_leds_never() {
        let leds = names(&["input3::capslock", "white:flash", "led:torch_0", "mmc0::"]);
        assert_eq!(flash_led(&leds), Some("led:torch_0"));
        let leds = names(&["input3::capslock", "white:flash"]);
        assert_eq!(flash_led(&leds), Some("white:flash"));
        let leds = names(&["input3::capslock", "lcd-backlight", "enp42s0-0::lan"]);
        assert_eq!(flash_led(&leds), None);
    }
}

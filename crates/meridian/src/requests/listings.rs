//! What is asked to be listed or started: shortcuts, window rules, input
//! devices, programs, and displays turned dark.

use crate::{
    control::{DeviceInfo, Fake, Request, Response, RuleInfo, ShortcutInfo},
    seat::keyboard::{Keysym, xkb},
    settings::{ACTION_NAMES, Modifiers, WindowRule},
    state::State,
};
use input::{Device, DeviceCapability};

fn keys(modifiers: Modifiers, keysym: Keysym) -> String {
    [
        (modifiers.logo, "Super"),
        (modifiers.ctrl, "Control"),
        (modifiers.alt, "Alt"),
        (modifiers.shift, "Shift"),
    ]
    .into_iter()
    .filter(|&(held, _)| held)
    .map(|(_, name)| name.to_owned())
    .chain([xkb::keysym_get_name(keysym)])
    .collect::<Vec<_>>()
    .join("+")
}

fn does(rule: &WindowRule) -> Vec<String> {
    let on_off = |on: bool| if on { "on" } else { "off" };
    [
        rule.workspace.map(|number| format!("workspace {number}")),
        rule.size
            .map(|(width, height)| format!("size {width}x{height}")),
        rule.position.map(|(x, y)| format!("position {x},{y}")),
        rule.maximized.then(|| "maximized".to_owned()),
        rule.above.then(|| "above".to_owned()),
        rule.sticky.then(|| "sticky".to_owned()),
        rule.opacity.map(|opacity| format!("opacity {opacity}")),
        rule.titlebar
            .map(|titlebar| format!("titlebar {}", on_off(titlebar))),
        rule.shadow
            .map(|shadow| format!("shadow {}", on_off(shadow))),
        rule.hidden_from_captures
            .then(|| "hidden from captures".to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn quoted(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_./=:@%+,".contains(character));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

pub(crate) fn device_info(device: &Device) -> DeviceInfo {
    let has = |capability| device.has_capability(capability);
    let pointer = if has(DeviceCapability::Gesture) {
        "touchpad"
    } else {
        "pointer"
    };
    let kinds = [
        (has(DeviceCapability::Keyboard), "keyboard"),
        (has(DeviceCapability::Pointer), pointer),
        (has(DeviceCapability::Touch), "touch"),
        (has(DeviceCapability::TabletTool), "tablet"),
        (has(DeviceCapability::TabletPad), "tablet-pad"),
        (has(DeviceCapability::Switch), "switch"),
    ]
    .into_iter()
    .filter(|&(is, _)| is)
    .map(|(_, kind)| kind.to_owned())
    .collect();
    DeviceInfo {
        name: device.name().into_owned(),
        kinds,
    }
}

impl State {
    pub(super) fn desktop_request(&mut self, request: Request) -> Response {
        match request {
            Request::Actions => {
                Response::Actions(ACTION_NAMES.iter().map(|&name| name.to_owned()).collect())
            }
            Request::Action(action) => {
                self.run_action(action, Modifiers::default());
                Response::Done
            }
            Request::Shortcuts => Response::Shortcuts(self.shortcuts_info()),
            Request::Rules => Response::Rules(self.rules_info()),
            Request::Version => Response::Version(env!("CARGO_PKG_VERSION").to_owned()),
            Request::Devices => Response::Devices(
                self.devices
                    .iter()
                    .map(|(_, device)| device.clone())
                    .collect(),
            ),
            Request::PointerPlace => Response::PointerPlace {
                x: self.shell.pointer.x,
                y: self.shell.pointer.y,
                output: self
                    .output_at(self.shell.pointer)
                    .map(|output| output.name()),
            },
            Request::Spawn(words) => self.spawn_words(&words),
            Request::OutputPower { output, on } => self.output_power(output.as_deref(), on),
            Request::Dim(dimmed) => {
                self.set_dim(dimmed);
                Response::Done
            }
            Request::OnScreenKeyboard(switch) => self.on_screen_keyboard_request(switch),
            Request::Fake(Fake::Touchscreen(true)) => {
                self.add_touchscreen();
                Response::Done
            }
            Request::Fake(Fake::Touchscreen(false)) => {
                self.remove_touchscreen();
                Response::Done
            }
            Request::Fake(Fake::Motor(there)) => {
                self.fake_motor(there);
                Response::Done
            }
            Request::Felt => Response::Felt(
                self.felt()
                    .into_iter()
                    .map(|feel| feel.name().to_owned())
                    .collect(),
            ),
            Request::Fake(Fake::Away(away)) => {
                if let crate::backend::Backend::Headless(headless) = &mut self.backend {
                    headless.set_away(away);
                }
                self.queue_frame();
                Response::Done
            }
            other => Response::error(format!("{other:?} is not answered here")),
        }
    }

    fn shortcuts_info(&self) -> Vec<ShortcutInfo> {
        self.shell
            .desktop
            .input
            .shortcuts
            .iter()
            .map(|shortcut| ShortcutInfo {
                keys: keys(shortcut.modifiers, shortcut.keysym),
                action: shortcut.action.name(),
            })
            .chain(
                self.global_shortcuts
                    .keys()
                    .map(|(modifiers, keysym)| ShortcutInfo {
                        keys: keys(modifiers, keysym),
                        action: "app".to_owned(),
                    }),
            )
            .collect()
    }

    fn rules_info(&self) -> Vec<RuleInfo> {
        self.shell
            .desktop
            .window_rules
            .iter()
            .map(|rule| RuleInfo {
                app_id: rule.app_id.clone(),
                title: rule.title.clone(),
                tag: rule.tag.clone(),
                does: does(rule),
                windows: self
                    .shell
                    .windows
                    .iter()
                    .filter(|window| {
                        window.mapped
                            && rule.matches(&window.app_id(), &window.title(), &window.tag())
                    })
                    .map(|window| window.id)
                    .collect(),
            })
            .collect()
    }

    fn spawn_words(&self, words: &[String]) -> Response {
        let command: Vec<String> = words.iter().map(|word| quoted(word)).collect();
        let program = words[0].rsplit('/').next().unwrap_or("command");
        self.spawn_app(&command.join(" "), program);
        Response::Done
    }

    fn output_power(&mut self, name: Option<&str>, on: bool) -> Response {
        let outputs: Vec<_> = self
            .shell
            .outputs
            .iter()
            .filter(|output| name.is_none_or(|name| output.name() == name))
            .cloned()
            .collect();
        if outputs.is_empty() {
            return Response::error(match name {
                Some(name) => format!("no output named {name} is on"),
                None => "no output is on".to_owned(),
            });
        }
        for output in &outputs {
            self.set_lit(output, on);
        }
        self.queue_frame();
        Response::Done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_quoted_for_the_shell_unless_plain() {
        assert_eq!(quoted("firefox"), "firefox");
        assert_eq!(
            quoted("--new-window=https://x.org/a"),
            "--new-window=https://x.org/a"
        );
        assert_eq!(quoted("two words"), "'two words'");
        assert_eq!(quoted("it's"), r"'it'\''s'");
        assert_eq!(quoted("$HOME"), "'$HOME'");
    }

    #[test]
    fn keys_are_named_modifiers_first() {
        let modifiers = Modifiers {
            logo: true,
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(keys(modifiers, Keysym::Tab), "Super+Shift+Tab");
        assert_eq!(keys(Modifiers::default(), Keysym::Print), "Print");
    }
}

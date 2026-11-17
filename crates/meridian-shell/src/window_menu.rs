//! The window menu: what can be done with a window, shown where meridian
//! asks, over everything on that display, until one is chosen or the menu is
//! clicked away.

use std::rc::Rc;

use meridian_i18n::gettext;
use meridian_loop::bus::{self, Properties};
use meridian_toolkit::{
    Anchor, App, Component, Context, KeyboardInteractivity, Keysym, Layer, LayerOptions, MenuItem,
    Surface, WidgetInput, layer, menu, menu_at, overlay, style::Choices,
};

use zbus::zvariant::OwnedValue;

use crate::{Shell, session};

const ACTION: &str = "window-menu";

#[derive(Debug, Clone, PartialEq)]
struct Asked {
    window: u32,
    output: String,
    x: f64,
    y: f64,
    above: bool,
    sticky: bool,
    maximized: bool,
    workspace: u32,
    workspaces: u32,
}

impl Asked {
    fn from_value(value: OwnedValue) -> Option<Self> {
        let told = Properties::try_from(value).ok()?;
        Some(Self {
            window: bus::get(&told, "window")?,
            output: bus::get(&told, "output")?,
            x: bus::get(&told, "x")?,
            y: bus::get(&told, "y")?,
            above: bus::get(&told, "above")?,
            sticky: bus::get(&told, "sticky")?,
            maximized: bus::get(&told, "maximized")?,
            workspace: bus::get(&told, "workspace")?,
            workspaces: bus::get(&told, "workspaces")?,
        })
    }
}

pub struct WindowMenu {
    app: App<Shown>,
}

impl WindowMenu {
    pub fn new(shell: &Rc<Shell>, application: &crate::actions::Actions) -> Rc<Self> {
        let menu = Rc::new(Self {
            app: App::new(&shell.display, |_| Shown::default()),
        });
        let (weak, display) = (Rc::downgrade(&menu), shell.display.clone());
        application.add(ACTION, Some("a{sv}"), move |asked| {
            let asked = asked.and_then(Asked::from_value);
            let (Some(menu), Some(asked)) = (weak.upgrade(), asked) else {
                return;
            };
            let Some(output) = display
                .outputs()
                .into_iter()
                .find(|output| output.name == asked.output)
            else {
                tracing::warn!("no display {}", asked.output);
                return;
            };
            // Into the larger part of the display, above or below the point.
            let downward = asked.y * 2.0 <= f64::from(output.height);
            menu.app.sender().send(Message::Show(asked, downward));
        });
        menu
    }
}

#[derive(Debug, Clone)]
enum Message {
    Show(Asked, bool),
    Chose(String),
    Close,
}

#[derive(Default)]
struct Shown {
    open: Option<(Asked, bool)>,
    opened: u64,
}

impl Component for Shown {
    type Message = Message;

    fn choices(&self, session: Choices) -> Choices {
        session.for_shell()
    }

    fn update(&mut self, message: Message) {
        match message {
            Message::Show(asked, downward) => {
                self.open = Some((asked, downward));
                self.opened += 1;
            }
            Message::Chose(line) => {
                self.open = None;
                session::tell_meridian(&line);
            }
            Message::Close => self.open = None,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        let Some((asked, downward)) = &self.open else {
            return Vec::new();
        };
        #[expect(
            clippy::cast_possible_truncation,
            reason = "points on a display are well within f32"
        )]
        let point = menu_at(
            (asked.x as f32, asked.y as f32),
            *downward,
            menu(sections(asked)),
            Message::Close,
        );
        let under = overlay![point]
            .on_press(Message::Close)
            .on_key(|keystroke| {
                (keystroke.pressed && keystroke.keysym == Keysym::Escape).then_some(Message::Close)
            });
        vec![layer(
            self.opened,
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
                exclusive_zone: -1,
                keyboard: KeyboardInteractivity::Exclusive,
                output: Some(asked.output.clone()),
                namespace: "window-menu".to_owned(),
                ..LayerOptions::default()
            },
            under,
        )]
    }
}

fn sections(asked: &Asked) -> Vec<Vec<MenuItem<Message>>> {
    let id = asked.window;
    let on_off = |on: bool| if on { "on" } else { "off" };
    let item = |label: String, line: String| MenuItem::new(label, Message::Chose(line));
    let maximize = if asked.maximized {
        gettext("Unmaximize")
    } else {
        gettext("Maximize")
    };
    let mut moves = Vec::new();
    if !asked.sticky {
        if asked.workspace > 1 {
            moves.push(item(
                gettext("Move to Workspace Left"),
                format!("window workspace {id} {}", asked.workspace - 1),
            ));
        }
        if asked.workspace < asked.workspaces {
            moves.push(item(
                gettext("Move to Workspace Right"),
                format!("window workspace {id} {}", asked.workspace + 1),
            ));
        }
    }
    vec![
        vec![
            item(gettext("Minimize"), format!("window minimize {id} on")),
            item(
                maximize,
                format!("window maximize {id} {}", on_off(!asked.maximized)),
            ),
        ],
        vec![
            item(
                gettext("Always on Top"),
                format!("window above {id} {}", on_off(!asked.above)),
            )
            .checked(asked.above),
            item(
                gettext("On Every Workspace"),
                format!("window sticky {id} {}", on_off(!asked.sticky)),
            )
            .checked(asked.sticky),
        ],
        moves,
        vec![item(gettext("Close"), format!("window close {id}"))],
    ]
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use zbus::zvariant::Value;

    use super::*;

    fn asked(workspace: u32, sticky: bool) -> Asked {
        Asked {
            window: 7,
            output: "HEADLESS-1".to_owned(),
            x: 10.0,
            y: 20.0,
            above: false,
            sticky,
            maximized: true,
            workspace,
            workspaces: 3,
        }
    }

    fn labels(sections: &[Vec<MenuItem<Message>>]) -> Vec<String> {
        sections
            .iter()
            .flatten()
            .map(|item| item.label().to_owned())
            .collect()
    }

    #[test]
    fn what_meridian_tells_is_read() {
        let asked = asked(2, false);
        let told = Value::from(HashMap::from([
            ("window", Value::from(asked.window)),
            ("output", Value::from(asked.output.as_str())),
            ("x", Value::from(asked.x)),
            ("y", Value::from(asked.y)),
            ("above", Value::from(asked.above)),
            ("sticky", Value::from(asked.sticky)),
            ("maximized", Value::from(asked.maximized)),
            ("workspace", Value::from(asked.workspace)),
            ("workspaces", Value::from(asked.workspaces)),
        ]));
        let told = told.try_to_owned().expect("no file descriptors");
        assert_eq!(Asked::from_value(told), Some(asked));
        let none = Value::from(HashMap::<&str, Value>::new());
        assert_eq!(
            Asked::from_value(none.try_to_owned().expect("no file descriptors")),
            None
        );
    }

    #[test]
    fn moves_are_offered_only_where_there_is_a_workspace_to_go_to() {
        assert_eq!(
            labels(&sections(&asked(1, false))),
            [
                "Minimize",
                "Unmaximize",
                "Always on Top",
                "On Every Workspace",
                "Move to Workspace Right",
                "Close"
            ]
        );
        assert!(labels(&sections(&asked(3, false))).contains(&"Move to Workspace Left".to_owned()));
        assert!(
            !labels(&sections(&asked(3, false))).contains(&"Move to Workspace Right".to_owned())
        );
        assert!(
            !labels(&sections(&asked(2, true)))
                .iter()
                .any(|label| label.starts_with("Move"))
        );
    }
}

//! The window menu: what can be done with a window, shown where meridian
//! asks, over everything on that display, until one is chosen or the menu is
//! clicked away.

use meridian_toolkit::Widget;
use std::rc::Rc;

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Anchor, App, Component, Context, KeyboardInteractivity, Keysym, Layer, LayerOptions, MenuItem,
    Surface, layer, menu, menu_at, overlay, style::Choices,
};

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
    fn from_variant(variant: &glib::Variant) -> Option<Self> {
        let dict = glib::VariantDict::new(Some(variant));
        let value = |key: &str| dict.lookup_value(key, None);
        Some(Self {
            window: value("window")?.get()?,
            output: value("output")?.get()?,
            x: value("x")?.get()?,
            y: value("y")?.get()?,
            above: value("above")?.get()?,
            sticky: value("sticky")?.get()?,
            maximized: value("maximized")?.get()?,
            workspace: value("workspace")?.get()?,
            workspaces: value("workspaces")?.get()?,
        })
    }
}

pub struct WindowMenu {
    app: App<Shown>,
}

impl WindowMenu {
    pub fn new(shell: &Rc<Shell>, application: &gio::Application) -> Rc<Self> {
        let menu = Rc::new(Self {
            app: App::new(&shell.display, |_| Shown::default()),
        });
        let action = gio::SimpleAction::new(ACTION, Some(glib::VariantTy::VARDICT));
        let (weak, display) = (Rc::downgrade(&menu), shell.display.clone());
        action.connect_activate(move |_, asked| {
            let asked = asked.and_then(Asked::from_variant);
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
        application.add_action(&action);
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
        let told = glib::VariantDict::new(None);
        let asked = asked(2, false);
        told.insert("window", asked.window);
        told.insert("output", &asked.output);
        told.insert("x", asked.x);
        told.insert("y", asked.y);
        told.insert("above", asked.above);
        told.insert("sticky", asked.sticky);
        told.insert("maximized", asked.maximized);
        told.insert("workspace", asked.workspace);
        told.insert("workspaces", asked.workspaces);
        assert_eq!(Asked::from_variant(&told.end()), Some(asked));
        assert_eq!(
            Asked::from_variant(&glib::VariantDict::new(None).end()),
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

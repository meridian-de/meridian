//! The window menu: what can be done with a window, shown where meridian
//! asks, over everything on that display, until one is chosen or the menu is
//! clicked away.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use meridian_i18n::gettext;

use crate::{
    Shell,
    menu::{self, Opens},
    session,
};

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
    shell: Rc<Shell>,
    application: adw::Application,
    shown: RefCell<Option<gtk::Window>>,
}

impl WindowMenu {
    pub fn new(shell: &Rc<Shell>, application: &adw::Application) -> Rc<Self> {
        let menu = Rc::new(Self {
            shell: Rc::clone(shell),
            application: application.clone(),
            shown: RefCell::default(),
        });
        let action = gio::SimpleAction::new(ACTION, Some(glib::VariantTy::VARDICT));
        let weak = Rc::downgrade(&menu);
        action.connect_activate(move |_, asked| {
            let asked = asked.and_then(Asked::from_variant);
            if let (Some(menu), Some(asked)) = (weak.upgrade(), asked) {
                menu.show(&asked);
            }
        });
        application.add_action(&action);
        menu
    }

    fn show(self: &Rc<Self>, asked: &Asked) {
        self.close();
        let Some(monitor) = monitor(&asked.output) else {
            tracing::warn!("no display {}", asked.output);
            return;
        };
        let layer = gtk::Window::builder()
            .application(&self.application)
            .title(gettext("Window Menu"))
            .css_classes(["window-menu"])
            .build();
        layer.init_layer_shell();
        layer.set_namespace(Some("window-menu"));
        layer.set_layer(Layer::Overlay);
        layer.set_monitor(Some(&monitor));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            layer.set_anchor(edge, true);
        }
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_mode(KeyboardMode::Exclusive);
        // Not "window", whose minimize and close GtkWindow keeps for itself.
        layer.insert_action_group("window-menu", Some(&actions(asked)));
        let under = gtk::Box::new(gtk::Orientation::Vertical, 0);
        layer.set_child(Some(&under));

        let popover = gtk::PopoverMenu::from_model(Some(&model(asked)));
        popover.set_parent(&under);
        popover.set_halign(gtk::Align::Start);
        // Into the larger part of the display, above or below the point.
        let opens = if asked.y * 2.0 <= f64::from(monitor.geometry().height()) {
            popover.set_position(gtk::PositionType::Bottom);
            Opens::Downward
        } else {
            popover.set_position(gtk::PositionType::Top);
            Opens::Upward
        };
        popover.set_pointing_to(Some(&gdk::Rectangle::new(
            asked.x.round() as i32,
            asked.y.round() as i32,
            1,
            1,
        )));
        let weak = Rc::downgrade(self);
        let closing = layer.clone();
        // Gone once closed, after the item chosen has run.
        popover.connect_closed(move |_| {
            let (weak, closing) = (weak.clone(), closing.clone());
            glib::idle_add_local_once(move || {
                if let Some(menu) = weak.upgrade() {
                    let shown = menu.shown.borrow().clone();
                    if shown.as_ref() == Some(&closing) {
                        menu.close();
                    }
                }
            });
        });
        menu::dress(&self.shell, popover.upcast_ref(), opens);
        self.shown.replace(Some(layer.clone()));
        layer.present();
        let weak = Rc::downgrade(self);
        let shown = layer.clone();
        menu::when_laid_out(&layer, move || {
            let open = weak
                .upgrade()
                .is_some_and(|menu| menu.shown.borrow().as_ref() == Some(&shown));
            if open {
                popover.popup();
            }
        });
    }

    fn close(&self) {
        if let Some(layer) = self.shown.take() {
            layer.destroy();
        }
    }
}

fn monitor(connector: &str) -> Option<gdk::Monitor> {
    let display = gdk::Display::default()?;
    display
        .monitors()
        .iter::<gdk::Monitor>()
        .flatten()
        .find(|monitor| monitor.connector().as_deref() == Some(connector))
}

fn model(asked: &Asked) -> gio::Menu {
    let menu = gio::Menu::new();
    let size = gio::Menu::new();
    size.append(Some(&gettext("Minimize")), Some("window-menu.minimize"));
    let maximize = if asked.maximized {
        gettext("Unmaximize")
    } else {
        gettext("Maximize")
    };
    size.append(Some(&maximize), Some("window-menu.maximize"));
    menu.append_section(None, &size);

    let kept = gio::Menu::new();
    kept.append(Some(&gettext("Always on Top")), Some("window-menu.above"));
    kept.append(
        Some(&gettext("On Every Workspace")),
        Some("window-menu.sticky"),
    );
    menu.append_section(None, &kept);

    if !asked.sticky {
        let moves = gio::Menu::new();
        if asked.workspace > 1 {
            moves.append(
                Some(&gettext("Move to Workspace Left")),
                Some("window-menu.left"),
            );
        }
        if asked.workspace < asked.workspaces {
            moves.append(
                Some(&gettext("Move to Workspace Right")),
                Some("window-menu.right"),
            );
        }
        if moves.n_items() > 0 {
            menu.append_section(None, &moves);
        }
    }

    let close = gio::Menu::new();
    close.append(Some(&gettext("Close")), Some("window-menu.close"));
    menu.append_section(None, &close);
    menu
}

fn actions(asked: &Asked) -> gio::SimpleActionGroup {
    let id = asked.window;
    let on_off = |on: bool| if on { "on" } else { "off" };
    let group = gio::SimpleActionGroup::new();
    let lines = [
        ("minimize", format!("window minimize {id} on")),
        (
            "maximize",
            format!("window maximize {id} {}", on_off(!asked.maximized)),
        ),
        (
            "left",
            format!(
                "window workspace {id} {}",
                asked.workspace.saturating_sub(1)
            ),
        ),
        (
            "right",
            format!("window workspace {id} {}", asked.workspace + 1),
        ),
        ("close", format!("window close {id}")),
    ];
    for (name, line) in lines {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(move |_, _| session::tell_meridian(&line));
        group.add_action(&action);
    }
    for (name, on) in [("above", asked.above), ("sticky", asked.sticky)] {
        let action = gio::SimpleAction::new_stateful(name, None, &on.to_variant());
        let line = format!("window {name} {id} {}", on_off(!on));
        action.connect_activate(move |_, _| session::tell_meridian(&line));
        group.add_action(&action);
    }
    group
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

    fn labels(menu: &gio::Menu) -> Vec<String> {
        let mut labels = Vec::new();
        for section in 0..menu.n_items() {
            let Some(items) = menu
                .item_link(section, gio::MENU_LINK_SECTION)
                .and_then(|items| items.downcast::<gio::Menu>().ok())
            else {
                continue;
            };
            for item in 0..items.n_items() {
                if let Some(label) = items
                    .item_attribute_value(item, gio::MENU_ATTRIBUTE_LABEL, None)
                    .and_then(|label| label.get::<String>())
                {
                    labels.push(label);
                }
            }
        }
        labels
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
            labels(&model(&asked(1, false))),
            [
                "Minimize",
                "Unmaximize",
                "Always on Top",
                "On Every Workspace",
                "Move to Workspace Right",
                "Close"
            ]
        );
        assert!(labels(&model(&asked(3, false))).contains(&"Move to Workspace Left".to_owned()));
        assert!(!labels(&model(&asked(3, false))).contains(&"Move to Workspace Right".to_owned()));
        assert!(
            !labels(&model(&asked(2, true)))
                .iter()
                .any(|label| label.starts_with("Move"))
        );
    }
}

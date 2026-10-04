//! The color picker: meridian's crosshair until a click, then a card at
//! the pointer with the color clicked and a row for each way of writing
//! it. Enter or a click puts a row on the clipboard; Escape or a click
//! anywhere else closes the card with nothing copied.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::LayerShell;

use crate::{
    Shell,
    motion::{self, Unfold},
    overlays,
    painted::Painted,
    picker,
    session::{self, AskError},
    swatch,
};
use meridian_glass::{Corners, Tier};
use meridian_i18n::gettext;

const ACTION: &str = "pick-color";
const STYLE: &str = include_str!("color_picker.css");
const WIDTH: i32 = 320;
const NOTATIONS: [(&str, &str); 6] = [
    ("HEX", "hex"),
    ("RGB", "rgb"),
    ("HSL", "hsl"),
    ("HSV", "hsv"),
    ("OKLCH", "oklch"),
    ("CMYK", "cmyk"),
];

struct Picked {
    color: gdk::RGBA,
    written: Vec<String>,
}

pub struct ColorPicker {
    shell: Rc<Shell>,
    window: gtk::Window,
    card: gtk::Box,
    list: gtk::ListBox,
    shown_color: Rc<Cell<gdk::RGBA>>,
    swatch: Painted,
    written: RefCell<Vec<String>>,
    picking: Cell<bool>,
    unfold: Unfold,
    closing: Rc<Cell<bool>>,
}

impl ColorPicker {
    pub fn new(shell: &Rc<Shell>, application: &adw::Application) -> Rc<Self> {
        motion::add_timed_style(STYLE);
        let window = picker::layer(application, &gettext("Colour Picked"), "color-picker");
        let shown_color = Rc::new(Cell::new(gdk::RGBA::BLACK));
        let swatch = swatch::new(14.0, {
            let shown_color = Rc::clone(&shown_color);
            move || shown_color.get()
        });
        swatch.add_css_class("color-picker-swatch");
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Browse)
            .css_classes(["picker-list"])
            .build();
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["picker-card"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .width_request(WIDTH)
            .build();
        let inside = gtk::Box::new(gtk::Orientation::Vertical, 0);
        inside.append(&swatch);
        inside.append(&list);
        card.append(&inside);
        window.set_child(Some(&card));
        let unfold = Unfold::new(&card, &inside);
        unfold.set(false);

        let picker = Rc::new(Self {
            shell: Rc::clone(shell),
            window,
            card,
            list,
            shown_color,
            swatch,
            written: RefCell::default(),
            picking: Cell::new(false),
            unfold,
            closing: Rc::default(),
        });
        shell
            .glass
            .make(&picker.card, Corners::Radius(24), Tier::Card);
        picker.connect();
        let action = gio::SimpleAction::new(ACTION, None);
        let weak = Rc::downgrade(&picker);
        action.connect_activate(move |_, _| {
            if let Some(picker) = weak.upgrade() {
                picker.pick();
            }
        });
        application.add_action(&action);
        picker
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            if let Some(picker) = weak.upgrade() {
                picker.copy(row.index());
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| match (key, weak.upgrade()) {
            (gdk::Key::Escape, Some(picker)) => {
                picker.close();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        self.window.add_controller(keys);
        let weak = Rc::downgrade(self);
        picker::close_outside(&self.window, &self.card, move || {
            if let Some(picker) = weak.upgrade() {
                picker.close();
            }
        });
    }

    fn pick(self: &Rc<Self>) {
        if self.picking.replace(true) {
            return;
        }
        self.close();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let answer = session::ask_meridian(&["color"]).await;
            let place = session::pointer_place().await;
            let Some(picker) = weak.upgrade() else {
                return;
            };
            picker.picking.set(false);
            match answer.and_then(|answer| picked_of(&answer)) {
                Ok(Some(color)) => {
                    let (connector, at) =
                        place.map_or((None, None), |(connector, at)| (Some(connector), at));
                    picker.open(&color, connector.as_deref(), at);
                }
                // Given up on.
                Ok(None) => {}
                Err(error) => tracing::warn!("no colour picked: {error}"),
            }
        });
    }

    fn show_rows(&self) {
        self.list.remove_all();
        for ((notation, _), written) in NOTATIONS.iter().zip(self.written.borrow().iter()) {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            row.append(
                &gtk::Label::builder()
                    .label(*notation)
                    .xalign(0.0)
                    .css_classes(["color-picker-notation"])
                    .build(),
            );
            row.append(
                &gtk::Label::builder()
                    .label(written)
                    .xalign(0.0)
                    .hexpand(true)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["color-picker-written"])
                    .build(),
            );
            self.list.append(&row);
            picker::glaze_row(&row);
        }
    }

    fn copy(&self, index: i32) {
        let written = usize::try_from(index)
            .ok()
            .and_then(|index| self.written.borrow().get(index).cloned());
        if let Some(written) = written {
            self.shell.wayland.copy(&written);
        }
        self.close();
    }

    fn shown(&self) -> bool {
        self.window.is_visible() && !self.closing.get()
    }

    fn open(self: &Rc<Self>, picked: &Picked, connector: Option<&str>, at: Option<(i32, i32)>) {
        self.unfold.stop();
        self.closing.set(false);
        let weak = Rc::downgrade(self);
        self.shell.overlays.opening(ACTION, move || {
            if let Some(picker) = weak.upgrade() {
                picker.close();
            }
        });
        self.shown_color.set(picked.color);
        self.swatch.queue_draw();
        self.written.replace(picked.written.clone());
        self.show_rows();
        let monitor = picker::monitor_named(connector);
        self.window.set_monitor(monitor.as_ref());
        picker::put_corner_at(&self.card, monitor.as_ref(), at);
        self.window.present();
        overlays::hold(&self.window);
        if let Some(first) = self.list.row_at_index(0) {
            first.grab_focus();
        }
        self.unfold.set(true);
    }

    fn close(&self) {
        if !self.shown() {
            return;
        }
        self.shell.overlays.closed(ACTION);
        overlays::let_through(&self.window);
        self.closing.set(true);
        let (window, closing) = (self.window.clone(), Rc::clone(&self.closing));
        self.unfold.to(false, move || {
            closing.set(false);
            window.set_visible(false);
        });
    }
}

fn picked_of(answer: &str) -> Result<Option<Picked>, AskError> {
    let answer: serde_json::Value = serde_json::from_str(answer)?;
    if answer["ok"] != true {
        return Ok(None);
    }
    let unexpected = || AskError::Unexpected(answer.to_string());
    let color = answer["color"]
        .as_str()
        .and_then(|color| gdk::RGBA::parse(color).ok())
        .ok_or_else(unexpected)?;
    let written = NOTATIONS
        .iter()
        .map(|(_, name)| answer["formats"][name].as_str().map(str::to_owned))
        .collect::<Option<_>>()
        .ok_or_else(unexpected)?;
    Ok(Some(Picked { color, written }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_gives_the_colour_and_each_notation_in_order() {
        let answer = r##"{"ok":true,"color":"#3584e4","formats":{"cmyk":"cmyk(77%, 42%, 0%, 11%)","hex":"#3584e4","hsl":"hsl(213, 76%, 55%)","hsv":"hsv(213, 77%, 89%)","oklch":"oklch(61.4% 0.164 255.3)","rgb":"rgb(53, 132, 228)"}}"##;
        let picked = picked_of(answer).unwrap().unwrap();
        assert_eq!(picked.color, gdk::RGBA::parse("#3584e4").unwrap());
        assert_eq!(
            picked.written,
            [
                "#3584e4",
                "rgb(53, 132, 228)",
                "hsl(213, 76%, 55%)",
                "hsv(213, 77%, 89%)",
                "oklch(61.4% 0.164 255.3)",
                "cmyk(77%, 42%, 0%, 11%)"
            ]
        );
        assert!(
            picked_of(r#"{"ok":false,"error":"given up"}"#)
                .unwrap()
                .is_none()
        );
        assert!(picked_of(r##"{"ok":true,"color":"#3584e4"}"##).is_err());
    }
}

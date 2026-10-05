//! The buttons under the controls while they are laid out: Add Controls,
//! and Reset, which a first click arms for a while, turning it red, and a
//! second click within it puts the default layout back with. They come in
//! split from a seam between them, and go back into it.

use std::{cell::Cell, rc::Rc, time::Duration};

use adw::prelude::*;
use meridian_i18n::gettext;

use crate::{
    motion::{Fade, Spring},
    slide::{Pose, Slide},
};

const SPACING: i32 = 8;
/// How small each is at the seam, before they split.
const JOINED: f64 = 0.6;
/// How long Reset waits for its second click.
const ARMED: Duration = Duration::from_secs(3);

struct ResetFace {
    fill: Fade,
    plain: Fade,
    armed: Fade,
}

impl ResetFace {
    fn new(button: &gtk::Button) -> Self {
        let fill = gtk::Box::builder().css_classes(["armed-fill"]).build();
        fill.set_opacity(0.0);
        let plain = gtk::Label::new(Some(&gettext("Reset")));
        let armed = gtk::Label::builder()
            .label(gettext("Reset"))
            .css_classes(["armed"])
            .build();
        armed.set_opacity(0.0);
        let overlay = gtk::Overlay::builder().child(&fill).build();
        for label in [&plain, &armed] {
            label.set_margin_start(14);
            label.set_margin_end(14);
            overlay.add_overlay(label);
        }
        overlay.set_measure_overlay(&plain, true);
        button.set_child(Some(&overlay));
        Self {
            fill: Fade::new(&fill),
            plain: Fade::new(&plain),
            armed: Fade::new(&armed),
        }
    }

    fn arm(&self, armed: bool) {
        self.fill.to(armed, Spring::QUICK, || ());
        self.armed.to(armed, Spring::QUICK, || ());
        self.plain.to(!armed, Spring::QUICK, || ());
    }
}

pub struct EditButtons {
    /// Takes only the room it shows in, for what is under it to move along.
    pub widget: Slide,
    pub add: gtk::Button,
    reset: gtk::Button,
    face: ResetFace,
    add_shown: Slide,
    reset_shown: Slide,
    shown: Cell<bool>,
    armed: Cell<bool>,
    armings: Cell<u64>,
}

impl EditButtons {
    pub fn new() -> Rc<Self> {
        let pill = || {
            gtk::Button::builder()
                .css_classes(["edit-pill", "sinks"])
                .build()
        };
        let (add, reset) = (pill(), pill());
        add.set_label(&gettext("Add Controls"));
        reset.add_css_class("reset");
        let face = ResetFace::new(&reset);
        let (add_shown, reset_shown) = (Slide::new(&add), Slide::new(&reset));
        let row = gtk::Box::builder()
            .spacing(SPACING)
            .halign(gtk::Align::Center)
            .margin_top(12)
            .build();
        for shown in [&add_shown, &reset_shown] {
            shown.set_shown(false);
            row.append(shown);
        }
        let widget = Slide::new(&row);
        widget.set_makes_room();
        // Kept laid out, faded and taking no room, so that editing begins
        // with nothing new to lay out.
        widget.set_shown(false);
        widget.set_can_target(false);
        Rc::new(Self {
            widget,
            add,
            reset,
            face,
            add_shown,
            reset_shown,
            shown: Cell::new(false),
            armed: Cell::new(false),
            armings: Cell::default(),
        })
    }

    /// Splits them from the seam, or sends them back into it, Reset
    /// disarmed.
    pub fn show(self: &Rc<Self>, shown: bool) {
        self.shown.set(shown);
        self.arm(false);
        // The room first, for them to be on the screen to move. It opens
        // quicker than they split, for most of their way apart to show in
        // it, and closes slower than they join, for the same.
        let (room, split) = if shown {
            (Spring::QUICK, Spring::SMOOTH)
        } else {
            (Spring::SMOOTH, Spring::QUICK)
        };
        self.widget.set_can_target(shown);
        self.widget.show(shown, Pose::default(), room, || ());
        let gap = f64::from(SPACING);
        // Each shrunk about its edge at the seam, and moved up to it, so
        // that they grow apart from it without covering each other.
        for (pill, inner, toward) in [
            (&self.add_shown, 1.0, gap / 2.0),
            (&self.reset_shown, 0.0, -gap / 2.0),
        ] {
            let width = f64::from(pill.measure(gtk::Orientation::Horizontal, -1).1);
            let height = f64::from(pill.measure(gtk::Orientation::Vertical, -1).1);
            let mut aside =
                Pose::scaled_about(JOINED, (width * inner, height / 2.0), (width, height));
            aside.x += toward;
            pill.show(shown, aside, split, || ());
        }
    }

    /// Runs `reset` on Reset clicked again while armed, and `add` on Add
    /// Controls clicked. A press anywhere else in `area` disarms Reset.
    pub fn connect(
        self: &Rc<Self>,
        area: &impl IsA<gtk::Widget>,
        reset: impl Fn() + 'static,
        add: impl Fn(&gtk::Button) + 'static,
    ) {
        let weak = Rc::downgrade(self);
        self.reset.connect_clicked(move |_| {
            // Not while they go.
            let Some(buttons) = weak.upgrade().filter(|buttons| buttons.shown.get()) else {
                return;
            };
            if buttons.armed.get() {
                buttons.arm(false);
                reset();
            } else {
                buttons.arm(true);
            }
        });
        let weak = Rc::downgrade(self);
        self.add.connect_clicked(move |button| {
            if weak.upgrade().is_some_and(|buttons| buttons.shown.get()) {
                add(button);
            }
        });
        let pressed = gtk::GestureClick::builder()
            .propagation_phase(gtk::PropagationPhase::Capture)
            .button(0)
            .build();
        let weak = Rc::downgrade(self);
        pressed.connect_pressed(move |gesture, _, x, y| {
            let Some(buttons) = weak.upgrade().filter(|buttons| buttons.armed.get()) else {
                return;
            };
            let on_reset = gesture
                .widget()
                .and_then(|area| area.pick(x, y, gtk::PickFlags::DEFAULT))
                .is_some_and(|picked| {
                    picked.is_ancestor(&buttons.reset) || picked == buttons.reset
                });
            if !on_reset {
                buttons.arm(false);
            }
        });
        area.as_ref().add_controller(pressed);
    }

    fn arm(self: &Rc<Self>, armed: bool) {
        if self.armed.replace(armed) == armed {
            return;
        }
        self.face.arm(armed);
        if !armed {
            return;
        }
        let arming = self.armings.get() + 1;
        self.armings.set(arming);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(ARMED, move || {
            if let Some(buttons) = weak.upgrade()
                && buttons.armings.get() == arming
            {
                buttons.arm(false);
            }
        });
    }
}

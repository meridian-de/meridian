//! The shell's questions, such as whether to restart: a card in the middle
//! of the display the pointer is on, over the screen dimmed, on a layer of
//! its own that keeps the keyboard until the question is answered. Escape,
//! Cancel or a click beside the card leaves it unanswered. The card is there
//! at once, and fades out as one with what it asks.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::{Shell, motion, session};
use meridian_glass::{Corners, Tier};

const STYLE: &str = include_str!("question.css");
const RADIUS: i32 = 28;

pub fn load_style() {
    motion::add_timed_style(STYLE);
}

/// What answering does, which the answer's button shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Suggested,
    Destructive,
}

pub struct Question {
    pub heading: String,
    pub body: String,
    /// The button that answers it, with a mnemonic.
    pub answer: String,
    pub kind: Answer,
    /// Whether pressing Enter confirms the dialog.
    pub answer_by_default: bool,
    /// Under the body, such as an entry for a password; it gets the focus.
    pub extra: Option<gtk::Widget>,
}

/// A question asked, which can be taken away before it is answered.
#[derive(Clone, Default)]
pub struct Asked(Rc<Taken>);

#[derive(Default)]
struct Taken {
    leave: RefCell<Option<Rc<dyn Fn()>>>,
    left: RefCell<Option<Box<dyn FnOnce()>>>,
    away: Cell<bool>,
}

impl Asked {
    /// Takes the question away unanswered, as if it were left.
    pub fn dismiss(&self) {
        self.0.away.set(true);
        if let Some(leave) = self.0.leave.take() {
            leave();
        }
    }
}

impl Question {
    /// Shows it on the display the pointer is on; `answered` runs once it
    /// is answered, never when it is left.
    pub fn ask(self, shell: &Rc<Shell>, answered: impl FnOnce() + 'static) -> Asked {
        self.ask_or_leave(shell, answered, || ())
    }

    /// As [`Question::ask`]; `left` runs once it is left unanswered or
    /// dismissed.
    pub fn ask_or_leave(
        self,
        shell: &Rc<Shell>,
        answered: impl FnOnce() + 'static,
        left: impl FnOnce() + 'static,
    ) -> Asked {
        let (shell, asked) = (Rc::clone(shell), Asked::default());
        asked.0.left.replace(Some(Box::new(left)));
        let shown = asked.clone();
        glib::spawn_future_local(async move {
            let connector = session::pointer_output().await.ok();
            self.show(&shell, connector.as_deref(), &shown, answered);
        });
        asked
    }

    fn show(
        self,
        shell: &Rc<Shell>,
        connector: Option<&str>,
        asked: &Asked,
        answered: impl FnOnce() + 'static,
    ) {
        let monitor = gdk::Display::default().and_then(|display| {
            display
                .monitors()
                .iter::<gdk::Monitor>()
                .flatten()
                .find(|monitor| monitor.connector().as_deref() == connector)
        });
        let layer = gtk::Window::builder()
            .title(&self.heading)
            .css_classes(["shell-question"])
            .build();
        if let Some(application) = gio::Application::default().and_downcast::<gtk::Application>() {
            layer.set_application(Some(&application));
        }
        layer.init_layer_shell();
        layer.set_namespace(Some("question"));
        layer.set_layer(Layer::Overlay);
        layer.set_monitor(monitor.as_ref());
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            layer.set_anchor(edge, true);
        }
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_mode(KeyboardMode::Exclusive);

        let (card, inside, cancel, answer) = self.card();
        layer.set_child(Some(&card));
        let unfold = Rc::new(motion::Unfold::new(&layer, &inside));
        unfold.set(false);
        let leave: Rc<dyn Fn()> = {
            let (layer, card, unfold) = (layer.downgrade(), card.downgrade(), Rc::clone(&unfold));
            let taken = Rc::downgrade(&asked.0);
            Rc::new(move || {
                let left = taken.upgrade().and_then(|taken| taken.left.take());
                if let Some(left) = left {
                    left();
                }
                let (Some(layer), Some(card)) = (layer.upgrade(), card.upgrade()) else {
                    return;
                };
                card.set_sensitive(false);
                unfold.to(false, move || layer.destroy());
            })
        };
        layer.set_default_widget(Some(if self.answer_by_default {
            &answer
        } else {
            &cancel
        }));

        let answered = Cell::new(Some(answered));
        let taken = Rc::downgrade(&asked.0);
        answer.connect_clicked(glib::clone!(
            #[strong]
            leave,
            move |_| {
                if let Some(taken) = taken.upgrade() {
                    taken.left.take();
                }
                leave();
                if let Some(answered) = answered.take() {
                    answered();
                }
            }
        ));
        cancel.connect_clicked(glib::clone!(
            #[strong]
            leave,
            move |_| leave()
        ));
        leave_by_escape_or_beside(&layer, &card, &leave);

        self.glaze(shell, &card, &cancel, &answer);
        if asked.0.away.get() {
            leave();
            return;
        }
        asked.0.leave.replace(Some(Rc::clone(&leave)));
        layer.present();
        unfold.set(true);
        match &self.extra {
            Some(extra) => extra.grab_focus(),
            None if self.answer_by_default => answer.grab_focus(),
            None => cancel.grab_focus(),
        };
    }

    fn glaze(&self, shell: &Shell, card: &gtk::Box, cancel: &gtk::Button, answer: &gtk::Button) {
        shell
            .glass
            .make(card, Corners::Radius(RADIUS), Tier::Dialog);
        let entry = self
            .extra
            .iter()
            .filter(|extra| extra.is::<gtk::PasswordEntry>() || extra.is::<gtk::Entry>());
        for part in entry.chain([cancel.upcast_ref(), answer.upcast_ref()]) {
            shell.glass.make(part, Corners::Pill, Tier::Inset);
        }
    }

    fn card(&self) -> (gtk::Box, gtk::Box, gtk::Button, gtk::Button) {
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["shell-menu-card", "question-card"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let inside = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.append(&inside);
        inside.append(
            &gtk::Label::builder()
                .label(&self.heading)
                .css_classes(["question-heading"])
                .wrap(true)
                .justify(gtk::Justification::Center)
                .build(),
        );
        inside.append(
            &gtk::Label::builder()
                .label(&self.body)
                .css_classes(["question-body"])
                .wrap(true)
                .max_width_chars(36)
                .justify(gtk::Justification::Center)
                .build(),
        );
        if let Some(extra) = &self.extra {
            inside.append(extra);
        }
        let cancel = gtk::Button::with_mnemonic("_Cancel");
        let answer = gtk::Button::with_mnemonic(&self.answer);
        answer.add_css_class(match self.kind {
            Answer::Suggested => "suggested-action",
            Answer::Destructive => "destructive-action",
        });
        let buttons = gtk::Box::builder()
            .css_classes(["question-buttons"])
            .homogeneous(true)
            .spacing(12)
            .build();
        buttons.append(&cancel);
        buttons.append(&answer);
        inside.append(&buttons);
        (card, inside, cancel, answer)
    }
}

fn leave_by_escape_or_beside(layer: &gtk::Window, card: &gtk::Box, leave: &Rc<dyn Fn()>) {
    let leave = Rc::clone(leave);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[strong]
        leave,
        move |_, key, _, _| {
            if key == gdk::Key::Escape {
                leave();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    ));
    layer.add_controller(keys);
    let beside = gtk::GestureClick::builder().button(0).build();
    beside.connect_released(glib::clone!(
        #[weak]
        layer,
        #[weak]
        card,
        #[strong]
        leave,
        move |_, _, x, y| {
            let on_card = card.compute_bounds(&layer).is_some_and(|bounds| {
                bounds.contains_point(&gtk::graphene::Point::new(x as f32, y as f32))
            });
            if !on_card {
                leave();
            }
        }
    ));
    layer.add_controller(beside);
}

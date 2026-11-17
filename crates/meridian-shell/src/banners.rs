//! The banners notifications come as, at the top right of the display, or
//! across the top of one in the Mobile layout, the newest on top: past
//! three the oldest give way, but for one being answered. Each slides in from the edge, stays its while unless the
//! pointer is on it, and slides back out; dragged aside it is thrown out,
//! and stays listed. None show while the Control Center lists them.

use std::{rc::Rc, time::Duration};

use meridian_toolkit::{
    Anchor, Component, Context, DragPhase, Insets, KeyboardInteractivity, Layer, LayerOptions,
    Running, Sender, Spring, Surface, Timer, Widget, WidgetInput, WidgetLayout, WidgetMotion,
    column, layer,
};

use crate::{
    Shell, apps, motion,
    notice::{self, Shown},
    notifications::{Banner, Notice, Notifications, Stay},
};

const STAYS_MSEC: u32 = 5000;
const MOST: usize = 3;
const WIDTH: f32 = 360.0;
const SPACING: f32 = 8.0;
const ROOM: Insets = Insets {
    top: 16.0,
    right: 24.0,
    bottom: 16.0,
    left: 24.0,
};
const EDGE: f32 = 32.0;
const SLIDE: Spring = Spring::SWIFT;

pub struct Banners {
    _app: Running<Showing>,
}

impl Banners {
    pub fn install(shell: &Rc<Shell>) -> Self {
        let app = Running::new(&shell.display, |sender| Showing {
            sender,
            shell: Rc::clone(shell),
            shown: Vec::new(),
            hidden: false,
            dragged: None,
        });
        let sender = app.sender();
        shell
            .notifications
            .follow_banners(move |banner| sender.send(Message::Told(banner)));
        Self { _app: app }
    }
}

#[derive(Clone)]
pub enum Message {
    Told(Banner),
    Row(notice::Heard),
    /// The banner of a notification stayed its while.
    Stayed(u32),
    /// One slid out.
    Gone(u32),
    Pointed(u32, bool),
}

struct Showing {
    sender: Sender<Message>,
    shell: Rc<Shell>,
    shown: Vec<Card>,
    hidden: bool,
    dragged: Option<(u32, f32)>,
}

struct Card {
    notice: Notice,
    stays: Option<Duration>,
    staying: Option<Timer>,
    going: Option<(f32, Timer)>,
    copied: bool,
    answer: Option<String>,
}

impl Showing {
    fn notifications(&self) -> &Rc<Notifications> {
        &self.shell.notifications
    }

    fn find(&mut self, id: u32) -> Option<&mut Card> {
        self.shown.iter_mut().find(|shown| shown.notice.id == id)
    }

    fn came(&mut self, id: u32) {
        let Some(notice) = self.notifications().notice(id) else {
            return;
        };
        let stays = match notice.stays {
            Stay::Usual => Some(Duration::from_millis(motion::at_speed(STAYS_MSEC).into())),
            Stay::For(stays) => Some(stays),
            Stay::UntilDismissed => None,
        };
        let staying = stays.map(|stays| self.sender.after(stays, Message::Stayed(id)));
        if let Some(shown) = self.find(id) {
            shown.notice = notice;
            shown.stays = stays;
            shown.staying = staying;
            shown.going = None;
        } else {
            self.shown.insert(
                0,
                Card {
                    notice,
                    stays,
                    staying,
                    going: None,
                    copied: false,
                    answer: None,
                },
            );
        }
        let staying: Vec<u32> = self
            .shown
            .iter()
            .filter(|shown| shown.going.is_none())
            .map(|shown| shown.notice.id)
            .collect();
        for oldest in staying.iter().skip(MOST).rev() {
            if self
                .find(*oldest)
                .is_some_and(|shown| shown.answer.is_none())
            {
                self.slide_out(*oldest, 1.0);
            }
        }
    }

    fn slide_out(&mut self, id: u32, toward: f32) {
        let gone = self.sender.after(motion::lingers(SLIDE), Message::Gone(id));
        if let Some(shown) = self.find(id) {
            shown.staying = None;
            shown.going = Some((toward, gone));
        }
    }

    fn row_heard(&mut self, heard: notice::Heard) {
        let notifications = Rc::clone(self.notifications());
        match heard {
            notice::Heard::Dismiss(id) => notifications.dismiss(id),
            notice::Heard::Activate(id, action) => notice::activate(&self.shell, id, &action),
            notice::Heard::OpenLink(id, link) => {
                apps::open_uri(&link);
                self.slide_out(id, 1.0);
            }
            notice::Heard::Copy(id, code) => {
                self.shell.wayland.copy(&code);
                if let Some(shown) = self.find(id) {
                    shown.copied = true;
                }
            }
            notice::Heard::Dragged(id, drag) => match drag.phase {
                DragPhase::Began | DragPhase::Moved => self.dragged = Some((id, drag.dx)),
                DragPhase::Ended | DragPhase::Refused => {
                    self.dragged = None;
                    if drag.phase == DragPhase::Ended && notice::thrown(drag.dx, WIDTH) {
                        self.slide_out(id, drag.dx.signum());
                    }
                }
            },
            notice::Heard::Reply(id) => {
                if let Some(shown) = self.find(id) {
                    shown.answer = Some(String::new());
                    shown.staying = None;
                }
            }
            notice::Heard::Answered(id, answer) => {
                if let Some(shown) = self.find(id) {
                    shown.answer = Some(answer);
                }
            }
            notice::Heard::Send(id) => {
                let answer = self
                    .find(id)
                    .and_then(|shown| shown.answer.clone())
                    .unwrap_or_default();
                notifications.reply(id, &answer);
            }
        }
    }

    fn pointed(&mut self, id: u32, on: bool) {
        let sender = self.sender.clone();
        let Some(shown) = self.find(id) else {
            return;
        };
        if shown.going.is_some() || shown.answer.is_some() {
            return;
        }
        shown.staying = if on {
            None
        } else {
            shown
                .stays
                .map(|stays| sender.after(stays, Message::Stayed(id)))
        };
    }
}

impl Component for Showing {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::Told(Banner::Came(id)) => self.came(id),
            Message::Told(Banner::Went(id)) => self.slide_out(id, 1.0),
            Message::Told(Banner::Hidden(hidden)) => self.hidden = hidden,
            Message::Row(heard) => self.row_heard(heard),
            Message::Stayed(id) => {
                self.notifications().expire(id);
                self.slide_out(id, 1.0);
            }
            Message::Gone(id) => self.shown.retain(|shown| shown.notice.id != id),
            Message::Pointed(id, on) => self.pointed(id, on),
        }
    }

    fn view(&self, cx: &Context) -> Vec<Surface<Message>> {
        let style = cx.style();
        if self.hidden || self.shown.is_empty() {
            return Vec::new();
        }
        let heard: Rc<dyn Fn(notice::Heard) -> Message> = Rc::new(Message::Row);
        let outputs = self.shell.display.outputs();
        let mobile = crate::mobile::display(&outputs);
        #[expect(clippy::cast_precision_loss, reason = "displays are well within f32")]
        let width = mobile.map_or(WIDTH, |mobile| {
            WIDTH.min(mobile.width as f32 - ROOM.left - ROOM.right)
        });
        let banners = self.shown.iter().map(|shown| {
            let id = shown.notice.id;
            let drawn = Shown {
                copied: shown.copied,
                dragged: self
                    .dragged
                    .filter(|(dragged, _)| *dragged == id)
                    .map(|(_, dx)| dx),
                going: shown.going.as_ref().map(|(toward, _)| *toward),
                banner: true,
                answer: shown.answer.as_deref(),
                ..Shown::default()
            };
            notice::view(style, &shown.notice, drawn, width, &heard)
                .min_size(width, 0.0)
                .max_width(width)
                .on_pointer(move |at| Message::Pointed(id, at.is_some()))
                .input_region()
                .key(id)
                .animate(SLIDE)
                .enter_from(width + EDGE, 0.0, id)
        });
        // The keyboard only while one can be answered, for its field.
        let keyboard = if self.shown.iter().any(|shown| shown.notice.reply.is_some()) {
            KeyboardInteractivity::OnDemand
        } else {
            KeyboardInteractivity::None
        };
        // Held by its top edge alone, the column is centered across it.
        let (anchor, output) = match mobile {
            Some(mobile) => (Anchor::Top, Some(mobile.name.clone())),
            None => (Anchor::Top | Anchor::Right, None),
        };
        vec![layer(
            "banners",
            LayerOptions {
                layer: Layer::Top,
                anchor,
                keyboard,
                output,
                namespace: "notifications".to_owned(),
                // The room round the banners, for their shadows, is the
                // windows' under it.
                passive: true,
                ..LayerOptions::default()
            },
            column(banners).spacing(SPACING).margin(ROOM),
        )]
    }
}

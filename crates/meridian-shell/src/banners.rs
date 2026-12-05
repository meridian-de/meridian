//! The banners notifications come as, at the top right of the display, the
//! newest on top: past three the oldest give way, but for one being
//! answered. Each slides in from the edge, stays its while unless the
//! pointer is on it, and slides back out; dragged aside it is thrown out,
//! and stays listed. None show while the Control Center lists them.

use std::{rc::Rc, time::Duration};

use meridian_toolkit::{
    Anchor, Component, Context, DragPhase, Insets, KeyboardInteractivity, Layer, LayerOptions,
    Running, Sender, Spring, Surface, Timer, Widget, WidgetInput, WidgetLayout, WidgetLook,
    WidgetMotion, column, layer,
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
            .follow_banners(move |banner| sender.send(Message::Banner(banner)));
        Self { _app: app }
    }
}

#[derive(Clone)]
pub enum Message {
    Banner(Banner),
    Row(notice::Event),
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
    going: Option<(f32, f32)>,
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
                self.slide_out(*oldest, 1.0, 0.0);
            }
        }
    }

    fn slide_out(&mut self, id: u32, toward: f32, vx: f32) {
        if self.hidden {
            self.shown.retain(|shown| shown.notice.id != id);
            return;
        }
        if let Some(shown) = self.find(id) {
            shown.staying = None;
            shown.going = Some((toward, vx));
        }
    }

    fn row_heard(&mut self, heard: notice::Event) {
        let notifications = Rc::clone(self.notifications());
        match heard {
            notice::Event::Dismiss(id) => notifications.dismiss(id),
            notice::Event::Activate(id, action) => notice::activate(&self.shell, id, &action),
            notice::Event::OpenLink(id, link) => {
                apps::open_uri(&link);
                self.slide_out(id, 1.0, 0.0);
            }
            notice::Event::Copy(id, code) => {
                self.shell.wayland.copy(&code);
                if let Some(shown) = self.find(id) {
                    shown.copied = true;
                }
            }
            notice::Event::Dragged(id, drag) => match drag.phase {
                DragPhase::Began | DragPhase::Moved => self.dragged = Some((id, drag.dx)),
                DragPhase::Ended | DragPhase::Refused => {
                    self.dragged = None;
                    if drag.phase == DragPhase::Ended && notice::thrown(drag.dx, drag.vx, WIDTH) {
                        let toward = if drag.dx == 0.0 {
                            drag.vx.signum()
                        } else {
                            drag.dx.signum()
                        };
                        if drag.dx.abs() >= WIDTH + EDGE {
                            self.shown.retain(|shown| shown.notice.id != id);
                        } else {
                            self.slide_out(id, toward, drag.vx);
                        }
                    }
                }
            },
            notice::Event::Reply(id) => {
                if let Some(shown) = self.find(id) {
                    shown.answer = Some(String::new());
                    shown.staying = None;
                }
            }
            notice::Event::Answered(id, answer) => {
                if let Some(shown) = self.find(id) {
                    shown.answer = Some(answer);
                }
            }
            notice::Event::Send(id) => {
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
            Message::Banner(Banner::Came(id)) => self.came(id),
            Message::Banner(Banner::Updated(id)) => {
                if let Some(notice) = self.notifications().notice(id)
                    && let Some(shown) = self.find(id)
                {
                    shown.notice = notice;
                }
            }
            Message::Banner(Banner::Went(id)) => self.slide_out(id, 1.0, 0.0),
            Message::Banner(Banner::Hidden(hidden)) => {
                self.hidden = hidden;
                if hidden {
                    self.shown.retain(|shown| shown.going.is_none());
                }
            }
            Message::Row(heard) => self.row_heard(heard),
            Message::Stayed(id) => {
                self.notifications().expire(id);
                self.slide_out(id, 1.0, 0.0);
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
        let heard: Rc<dyn Fn(notice::Event) -> Message> = Rc::new(Message::Row);
        let banners = self.shown.iter().map(|shown| {
            let id = shown.notice.id;
            let drawn = Shown {
                copied: shown.copied,
                dragged: self
                    .dragged
                    .filter(|(dragged, _)| *dragged == id)
                    .map(|(_, dx)| dx),
                going: shown.going.map(|(toward, _)| toward),
                going_velocity: shown.going.map(|(_, vx)| vx),
                banner: true,
                answer: shown.answer.as_deref(),
                ..Shown::default()
            };
            let mut view = notice::view(style, &shown.notice, drawn, WIDTH, &heard)
                .min_size(WIDTH, 0.0)
                .max_width(WIDTH)
                .on_pointer(move |at| Message::Pointed(id, at.is_some()))
                .input_region()
                .key(id)
                .animate(SLIDE);
            if let Some((toward, _)) = shown.going {
                view = view
                    .offset(toward * (WIDTH + EDGE), 0.0)
                    .on_settled(Message::Gone(id));
            } else {
                view = view.enter_from(WIDTH + EDGE, 0.0, id);
            }
            view
        });
        // The keyboard only while one can be answered, for its field.
        let keyboard = if self.shown.iter().any(|shown| shown.notice.reply.is_some()) {
            KeyboardInteractivity::OnDemand
        } else {
            KeyboardInteractivity::None
        };
        vec![layer(
            "banners",
            LayerOptions {
                layer: Layer::Top,
                anchor: Anchor::Top | Anchor::Right,
                keyboard,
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

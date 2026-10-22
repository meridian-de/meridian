//! The notifications listed at the bottom of the card, by app, the app
//! with the newest first: the newest of each, and the rest of an app's
//! under it once asked for. A click on one does what it offers and closes
//! the card; dragged aside far enough, or dismissed, it is gone, and Clear
//! All takes them all. On the shelf they go along a row under it instead,
//! an app's more than one stacked, and are thrown out upward.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use meridian_i18n::{gettext, ngettext_f};
use meridian_toolkit::{
    Align, Axis, DragPhase, Paint, Sides, Spring, Timer, View, column, empty, label, overlay, row,
    scroll, style::Style,
};

use super::{
    Event,
    parts::{self, circle},
};
use crate::{
    apps,
    bar::{Bars, Message},
    motion,
    notice::{self, PILL, Shown, pill},
};

/// The list: the most it grows to before it scrolls, and between its
/// rows.
const LIST_HEIGHT: f32 = 320.0;
const ROW_SPACING: f32 = 8.0;
const HEADING_FONT: &str = "Adwaita Sans Bold 11";
const GLIDE: Spring = Spring::SWIFT;
const NOTE_WIDTH: f32 = 282.0;
const NOTE_SPACING: f32 = 10.0;
const LIP: f32 = 10.0;
const LIPS: [(f32, f32, f32); 2] = [(22.0, 9.0, 0.6), (12.0, 5.0, 1.0)];
const UNDER: f32 = 9.0;
const COUNT_INSET: f32 = 12.0;
const COUNT_PADDING: Sides = Sides {
    top: 1.0,
    right: 7.0,
    bottom: 1.0,
    left: 7.0,
};
const COUNT_FONT: &str = "Adwaita Sans Bold 8.5";

#[derive(Clone)]
pub(in crate::bar) enum Heard {
    Row(notice::Heard),
    Gone(u32),
    Clear,
    More(String),
    Spread(Option<String>),
}

#[derive(Default)]
pub(super) struct Notices {
    expanded: HashSet<String>,
    dragged: Option<(u32, f32)>,
    going: HashMap<u32, (f32, Timer)>,
    copied: Option<u32>,
    spread: Option<String>,
}

impl Notices {
    pub(super) fn fold(&mut self) {
        self.spread = None;
    }
}

fn heard(heard: Heard) -> Message {
    Message::Center(Event::Notices(heard))
}

impl Bars {
    pub(super) fn notices_heard(&mut self, event: Heard) {
        let notifications = Rc::clone(&self.shell.notifications);
        match event {
            Heard::Row(row) => self.row_heard(row),
            Heard::Gone(id) => {
                self.center.notices.going.remove(&id);
                notifications.dismiss(id);
            }
            Heard::Clear => notifications.clear(),
            Heard::More(app) => {
                let expanded = &mut self.center.notices.expanded;
                if !expanded.remove(&app) {
                    expanded.insert(app);
                }
            }
            Heard::Spread(app) => self.center.notices.spread = app,
        }
    }

    fn row_heard(&mut self, heard: notice::Heard) {
        let notifications = Rc::clone(&self.shell.notifications);
        match heard {
            notice::Heard::Dismiss(id) => self.slide_aside(id, 1.0),
            notice::Heard::Activate(id, action) => {
                notifications.activate(id, &action);
                self.menu_closed();
            }
            notice::Heard::OpenLink(_, link) => {
                apps::open_uri(&link);
                self.menu_closed();
            }
            notice::Heard::Copy(id, code) => {
                self.shell.wayland.copy(&code);
                self.center.notices.copied = Some(id);
            }
            // Answered in place only on a banner.
            notice::Heard::Reply(_) | notice::Heard::Answered(..) | notice::Heard::Send(_) => {}
            notice::Heard::Dragged(id, drag) => {
                // Along the shelf's row they are only thrown upward.
                let (moved, width) = if self.center.shelf() {
                    (drag.dy.min(0.0), NOTE_WIDTH)
                } else {
                    (drag.dx, super::CARD_WIDTH)
                };
                match drag.phase {
                    DragPhase::Began | DragPhase::Moved => {
                        self.center.notices.dragged = Some((id, moved));
                    }
                    DragPhase::Ended | DragPhase::Refused => {
                        self.center.notices.dragged = None;
                        if drag.phase == DragPhase::Ended && notice::thrown(moved, width) {
                            self.slide_aside(id, moved.signum());
                        }
                    }
                }
            }
        }
    }

    fn slide_aside(&mut self, id: u32, toward: f32) {
        let gone = self
            .sender
            .after(motion::lingers(GLIDE), heard(Heard::Gone(id)));
        self.center.notices.going.insert(id, (toward, gone));
    }

    pub(super) fn notices_view(&self, style: &Style) -> Option<View<Message>> {
        let groups = self.shell.notifications.notices();
        if groups.is_empty() {
            return None;
        }
        let notices = &self.center.notices;
        let row_heard: Rc<dyn Fn(notice::Heard) -> Message> = Rc::new(|row| heard(Heard::Row(row)));
        let mut rows = Vec::new();
        for (app, group) in &groups {
            let expanded = notices.expanded.contains(app);
            let shown = if expanded { group.len() } else { 1 };
            rows.extend(group[..shown].iter().map(|notice| {
                let shown = Shown {
                    copied: notices.copied == Some(notice.id),
                    dragged: notices
                        .dragged
                        .filter(|(dragged, _)| *dragged == notice.id)
                        .map(|(_, dx)| dx),
                    going: notices.going.get(&notice.id).map(|(toward, _)| *toward),
                    ..Shown::default()
                };
                notice::view(style, notice, shown, super::CARD_WIDTH, &row_heard)
                    .key(notice.id)
                    .animate(GLIDE)
            }));
            if group.len() > 1 {
                let text = if expanded {
                    gettext("Show Less")
                } else {
                    let more = group.len() - 1;
                    ngettext_f(
                        "{count} More from {app}",
                        "{count} More from {app}",
                        u32::try_from(more).unwrap_or(u32::MAX),
                        &[("count", &more.to_string()), ("app", app)],
                    )
                };
                rows.push(
                    pill(style, &text, PILL, heard(Heard::More(app.clone())))
                        .align(Align::Center, Align::Start)
                        .key(format!("more {app}"))
                        .animate(GLIDE),
                );
            }
        }
        let heading = row([
            label(gettext("Notifications"))
                .font(HEADING_FONT)
                .expand(true, false)
                .align(Align::Start, Align::Center),
            pill(style, &gettext("Clear All"), PILL, heard(Heard::Clear)),
        ])
        .spacing(ROW_SPACING);
        let list =
            overlay([scroll(Axis::Down, column(rows).spacing(ROW_SPACING)).grows_to(LIST_HEIGHT)])
                .radius(notice::RADIUS)
                .clip();
        Some(
            column([heading, list])
                .spacing(ROW_SPACING)
                .key("notices")
                .animate(GLIDE),
        )
    }
}

impl Bars {
    pub(super) fn shelf_notices(&self, style: &Style) -> Option<View<Message>> {
        let groups = self.shell.notifications.notices();
        if groups.is_empty() {
            return None;
        }
        let notices = &self.center.notices;
        let row_heard: Rc<dyn Fn(notice::Heard) -> Message> = Rc::new(|row| heard(Heard::Row(row)));
        let card = |notice: &crate::notifications::Notice, stacked: bool| {
            let shown = Shown {
                copied: notices.copied == Some(notice.id),
                dragged: notices
                    .dragged
                    .filter(|(dragged, _)| *dragged == notice.id)
                    .map(|(_, by)| by),
                going: notices.going.get(&notice.id).map(|(toward, _)| *toward),
                upward: true,
                stacked,
                ..Shown::default()
            };
            notice::view(style, notice, shown, NOTE_WIDTH, &row_heard)
                .least(NOTE_WIDTH, 0.0)
                .most_across(NOTE_WIDTH)
        };
        let spread = notices
            .spread
            .as_ref()
            .and_then(|spread| groups.iter().find(|(app, _)| app == spread));
        let mut cards = Vec::new();
        if let Some((app, group)) = spread {
            cards.push(
                row([
                    circle(
                        style,
                        "go-previous-symbolic",
                        gettext("Back"),
                        heard(Heard::Spread(None)),
                    ),
                    label(app.as_str())
                        .font(HEADING_FONT)
                        .align(Align::Start, Align::Center),
                ])
                .spacing(ROW_SPACING)
                .align(Align::Start, Align::Center)
                .key("back"),
            );
            cards.extend(group.iter().map(|notice| {
                card(notice, false)
                    .margin(Sides {
                        bottom: UNDER,
                        ..Sides::default()
                    })
                    .key(notice.id)
                    .animate(GLIDE)
            }));
        } else {
            cards.extend(groups.iter().map(|(app, group)| {
                let newest = &group[0];
                let shown = if group.len() > 1 {
                    stack(
                        style,
                        card(newest, true).on_press(heard(Heard::Spread(Some(app.clone())))),
                        group.len(),
                    )
                } else {
                    card(newest, false).margin(Sides {
                        bottom: UNDER,
                        ..Sides::default()
                    })
                };
                shown.key(newest.id).animate(GLIDE)
            }));
        }
        let heading = row([
            label(gettext("Notifications"))
                .font(HEADING_FONT)
                .expand(true, false)
                .align(Align::Start, Align::Center),
            pill(style, &gettext("Clear All"), PILL, heard(Heard::Clear)),
        ])
        .spacing(ROW_SPACING);
        let list = scroll(
            Axis::Across,
            row(cards)
                .spacing(NOTE_SPACING)
                .align(Align::Start, Align::Start),
        );
        Some(
            column([heading, list])
                .spacing(ROW_SPACING)
                .key("notices")
                .animate(GLIDE),
        )
    }
}

fn stack(style: &Style, card: View<Message>, count: usize) -> View<Message> {
    let under = |below: f32| Sides {
        bottom: UNDER - below,
        ..Sides::default()
    };
    let mut layers: Vec<View<Message>> = LIPS
        .iter()
        .map(|&(inset, below, opacity)| {
            empty()
                .least(0.0, LIP)
                .radius(LIP / 2.0)
                .fill(Paint::Current(style.controls(style.glass).fill))
                .inset(style)
                .opacity(opacity)
                .margin(Sides {
                    left: inset,
                    right: inset,
                    ..under(below)
                })
                .align(Align::Fill, Align::End)
        })
        .collect();
    layers.push(card.margin(under(0.0)));
    layers.push(
        parts::pill(
            style,
            label(count.to_string())
                .font(COUNT_FONT)
                .margin(COUNT_PADDING),
        )
        .margin(Sides {
            bottom: UNDER + COUNT_INSET,
            ..Sides::all(COUNT_INSET)
        })
        .align(Align::End, Align::End),
    );
    overlay(layers)
}

//! The notifications listed at the bottom of the card, by app, the app
//! with the newest first: the newest of each, and the rest of an app's
//! under it once asked for. A click on one does what it offers and closes
//! the card; dragged aside far enough, or dismissed, it is gone, and Clear
//! All takes them all.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use meridian_i18n::{gettext, ngettext_f};
use meridian_toolkit::{
    Align, Axis, DragPhase, Sides, Spring, Timer, View, column, label, overlay, row, scroll,
    style::Style,
};

use super::Event;
use crate::{
    apps,
    bar::{Bars, Message},
    motion,
    notice::{self, PILL, Shown, pill},
};

const ROW_SPACING: f32 = 7.0;
const HEADING_FONT: &str = "Adwaita Sans Bold 11";
const HEADING_ABOVE: f32 = 7.0;
const GLIDE: Spring = Spring::SWIFT;

#[derive(Clone)]
pub(in crate::bar) enum Heard {
    Row(notice::Heard),
    Gone(u32),
    Clear,
    More(String),
}

#[derive(Default)]
pub(super) struct Notices {
    expanded: HashSet<String>,
    dragged: Option<(u32, f32)>,
    going: HashMap<u32, (f32, Timer)>,
    copied: Option<u32>,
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
        }
    }

    fn row_heard(&mut self, heard: notice::Heard) {
        let notifications = Rc::clone(&self.shell.notifications);
        match heard {
            notice::Heard::Dismiss(id) => self.slide_aside(id, 1.0),
            notice::Heard::Activate(id, action) => {
                notifications.activate(id, &action, self.shell.display.activation_token(None));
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
                let moved = drag.dx;
                match drag.phase {
                    DragPhase::Began | DragPhase::Moved => {
                        self.center.notices.dragged = Some((id, moved));
                    }
                    DragPhase::Ended | DragPhase::Refused => {
                        self.center.notices.dragged = None;
                        if drag.phase == DragPhase::Ended
                            && notice::thrown(moved, self.card_inside())
                        {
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
        let width = self.card_inside();
        let row_heard: Rc<dyn Fn(notice::Heard) -> Message> = Rc::new(|row| heard(Heard::Row(row)));
        let mut rows = Vec::new();
        for (app, group) in groups.iter() {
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
                    sideways: true,
                    ..Shown::default()
                };
                notice::view(style, notice, shown, width, &row_heard)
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
            overlay(
                [scroll(Axis::Down, column(rows).spacing(ROW_SPACING)).grows_to(f32::INFINITY)],
            )
            .radius(notice::RADIUS)
            .clip();
        Some(
            column([heading, list])
                .spacing(ROW_SPACING)
                .margin(Sides {
                    top: HEADING_ABOVE,
                    ..Sides::default()
                })
                .key("notices")
                .animate(GLIDE),
        )
    }
}

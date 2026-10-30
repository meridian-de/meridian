//! The notifications listed at the bottom of the card, by app, the app
//! with the newest first: the newest of each, and the rest of an app's
//! under it once asked for. A click on one does what it offers and closes
//! the card; dragged aside far enough, or dismissed, it is gone, and Clear
//! All takes them all. On the shelf each app's are a box of lines instead,
//! the boxes in two columns: a line opens whole when pressed.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use meridian_i18n::{gettext, gettext_f, ngettext_f};
use meridian_toolkit::{
    Align, Axis, DragPhase, Paint, Sides, Spring, Timer, View, column, columns, kept, label,
    overlay, row, scroll, style::Style,
};

use super::Event;
use crate::{
    apps,
    bar::{Bars, Message},
    motion,
    notice::{self, PILL, Shown, pill},
    notifications::{Notice, ago},
};

/// The list: the most it grows to before it scrolls, and between its
/// rows.
const LIST_HEIGHT: f32 = 320.0;
const ROW_SPACING: f32 = 8.0;
const HEADING_FONT: &str = "Adwaita Sans Bold 11";
const GLIDE: Spring = Spring::SWIFT;
pub(super) const BOXES_SPACING: f32 = 10.0;
const BOX_PADDING: Sides = Sides {
    top: 6.0,
    right: 6.0,
    bottom: 6.0,
    left: 6.0,
};
const BOX_RADIUS: f32 = 20.0;
const LINES_SPACING: f32 = 2.0;
const HEADER_PADDING: Sides = Sides {
    top: 4.0,
    right: 4.0,
    bottom: 4.0,
    left: 8.0,
};
const APP_ICON: f32 = 22.0;
const APP_FONT: &str = "Adwaita Sans Bold 10";
/// How many of an app's newest show as lines before the rest are asked
/// for.
const LINES: usize = 3;
const LINE_HEIGHT: f32 = 34.0;
const LINE_PADDING: Sides = Sides {
    top: 4.0,
    right: 8.0,
    bottom: 4.0,
    left: 8.0,
};
const LINE_RADIUS: f32 = 14.0;
const TITLE_SHARE: f32 = 0.5;
const LINE_TITLE_FONT: &str = "Adwaita Sans Bold 10.5";
const LINE_BODY_FONT: &str = "Adwaita Sans 10";
const TIME_FONT: &str = "Adwaita Sans 8.5";
const MORE_FONT: &str = "Adwaita Sans Bold 10";
const DIM: f32 = 0.7;

#[derive(Clone)]
pub(in crate::bar) enum Heard {
    Row(notice::Heard),
    Gone(u32),
    Clear,
    More(String),
    Open(Option<u32>),
    Pointed(u32, bool),
    ClearApp(String),
}

#[derive(Default)]
pub(super) struct Notices {
    expanded: HashSet<String>,
    dragged: Option<(u32, f32)>,
    going: HashMap<u32, (f32, Timer)>,
    copied: Option<u32>,
    opened: Option<u32>,
    pointed: Option<u32>,
}

impl Notices {
    pub(super) fn fold(&mut self) {
        self.opened = None;
        self.pointed = None;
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
            Heard::Open(id) => self.center.notices.opened = id,
            Heard::Pointed(id, true) => self.center.notices.pointed = Some(id),
            Heard::Pointed(id, false) => {
                if self.center.notices.pointed == Some(id) {
                    self.center.notices.pointed = None;
                }
            }
            Heard::ClearApp(app) => {
                self.center.notices.expanded.remove(&app);
                notifications.clear_app(&app);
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
                let width = match &self.open {
                    Some(spot) if self.center.shelf() => self.shelf_box_width(&spot.output),
                    _ => super::CARD_WIDTH,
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
    pub(super) fn shelf_notices(&self, style: &Style, width: f32) -> Option<View<Message>> {
        let groups = self.shell.notifications.notices();
        if groups.is_empty() {
            return None;
        }
        let boxes = groups.iter().map(|(app, group)| {
            kept(self.app_box(style, app, group, width), app_box)
                .key(app.as_str())
                .animate(GLIDE)
        });
        let heading = row([
            label(gettext("Notifications"))
                .font(HEADING_FONT)
                .expand(true, false)
                .align(Align::Start, Align::Center),
            pill(style, &gettext("Clear All"), PILL, heard(Heard::Clear)),
        ])
        .spacing(ROW_SPACING);
        let list = scroll(
            Axis::Down,
            columns(2, boxes).grid_spacing(BOXES_SPACING, BOXES_SPACING),
        )
        .grows_to(f32::INFINITY);
        Some(
            column([heading, list])
                .spacing(ROW_SPACING)
                .key("notices")
                .animate(GLIDE),
        )
    }

    fn app_box(&self, style: &Style, app: &str, group: &Rc<[Notice]>, width: f32) -> AppBox {
        let notices = &self.center.notices;
        let expanded = notices.expanded.contains(app);
        let shown = if expanded {
            group.len()
        } else {
            group.len().min(LINES)
        };
        let ours = |id: &u32| group.iter().any(|notice| notice.id == *id);
        AppBox {
            style: *style,
            app: app.to_owned(),
            group: Rc::clone(group),
            width,
            shown,
            expanded,
            opened: notices.opened.filter(ours),
            pointed: notices.pointed.filter(ours),
            copied: notices.copied.filter(ours),
            dragged: notices.dragged.filter(|(id, _)| ours(id)),
            going: group
                .iter()
                .filter_map(|notice| Some((notice.id, notices.going.get(&notice.id)?.0)))
                .collect(),
            ago: group[..shown]
                .iter()
                .map(|notice| ago(notice.time))
                .collect(),
        }
    }
}

#[derive(PartialEq)]
struct AppBox {
    style: Style,
    app: String,
    group: Rc<[Notice]>,
    width: f32,
    shown: usize,
    expanded: bool,
    opened: Option<u32>,
    pointed: Option<u32>,
    copied: Option<u32>,
    dragged: Option<(u32, f32)>,
    going: Vec<(u32, f32)>,
    ago: Vec<String>,
}

impl AppBox {
    fn moving(&self, id: u32) -> Shown<'static> {
        Shown {
            dragged: self
                .dragged
                .filter(|(dragged, _)| *dragged == id)
                .map(|(_, by)| by),
            going: self
                .going
                .iter()
                .find(|(going, _)| *going == id)
                .map(|(_, toward)| *toward),
            ..Shown::default()
        }
    }
}

fn app_box(of: &AppBox) -> View<Message> {
    let (style, app, group) = (&of.style, of.app.as_str(), &of.group);
    let inside = of.width - BOX_PADDING.left - BOX_PADDING.right;
    let header = row([
        notice::app_icon(&group[0], APP_ICON).align(Align::Start, Align::Center),
        label(app)
            .font(APP_FONT)
            .ellipsize()
            .expand(true, false)
            .align(Align::Start, Align::Center),
        notice::close(
            style,
            gettext_f("Clear {app}", &[("app", app)]),
            heard(Heard::ClearApp(app.to_owned())),
        )
        .align(Align::End, Align::Center),
    ])
    .spacing(ROW_SPACING)
    .margin(HEADER_PADDING)
    .on_press(heard(Heard::Open(None)));
    let mut parts = vec![header];
    parts.extend(group[..of.shown].iter().zip(&of.ago).map(|(notice, ago)| {
        if of.opened == Some(notice.id) {
            opened(of, notice, inside)
        } else {
            line(of, notice, ago, inside)
        }
    }));
    if group.len() > LINES {
        let text = if of.expanded {
            gettext("Show Less")
        } else {
            let more = group.len() - LINES;
            ngettext_f(
                "{count} More",
                "{count} More",
                u32::try_from(more).unwrap_or(u32::MAX),
                &[("count", &more.to_string())],
            )
        };
        parts.push(
            overlay([label(text)
                .font(MORE_FONT)
                .opacity(DIM)
                .margin(LINE_PADDING)
                .align(Align::Start, Align::Center)])
            .least(0.0, LINE_HEIGHT)
            .radius(LINE_RADIUS)
            .item_control(style, false)
            .on_press(heard(Heard::More(app.to_owned())))
            .key(format!("more {app}")),
        );
    }
    overlay([column(parts).spacing(LINES_SPACING).margin(BOX_PADDING)])
        .radius(BOX_RADIUS)
        .fill(Paint::Current(style.controls(style.glass).fill))
        .inset(style)
}

fn line(of: &AppBox, notice: &Notice, ago: &str, width: f32) -> View<Message> {
    let id = notice.id;
    let mut parts = vec![
        label(notice.summary.as_str())
            .font(LINE_TITLE_FONT)
            .ellipsize()
            .most_across(width * TITLE_SHARE)
            .align(Align::Start, Align::Center),
        label(notice.body.replace('\n', " "))
            .font(LINE_BODY_FONT)
            .opacity(DIM)
            .ellipsize()
            .expand(true, false)
            .align(Align::Start, Align::Center),
        label(ago)
            .font(TIME_FONT)
            .opacity(DIM)
            .align(Align::End, Align::Center),
    ];
    if of.pointed == Some(id) {
        parts.push(
            notice::close(
                &of.style,
                gettext("Dismiss"),
                heard(Heard::Row(notice::Heard::Dismiss(id))),
            )
            .align(Align::End, Align::Center),
        );
    }
    let line = overlay([row(parts).spacing(ROW_SPACING).margin(LINE_PADDING)])
        .least(0.0, LINE_HEIGHT)
        .radius(LINE_RADIUS)
        .item_control(&of.style, false)
        .on_press(heard(Heard::Open(Some(id))))
        .on_drag_along(Axis::Across, move |drag| {
            heard(Heard::Row(notice::Heard::Dragged(id, drag)))
        })
        .on_pointer(move |at| heard(Heard::Pointed(id, at.is_some())));
    notice::moved(line, of.moving(id), width)
        .key(id)
        .animate(GLIDE)
}

fn opened(of: &AppBox, notice: &Notice, width: f32) -> View<Message> {
    let row_heard: Rc<dyn Fn(notice::Heard) -> Message> = Rc::new(|row| heard(Heard::Row(row)));
    let shown = Shown {
        copied: of.copied == Some(notice.id),
        sideways: true,
        ..of.moving(notice.id)
    };
    notice::view(&of.style, notice, shown, width, &row_heard)
        .key(notice.id)
        .animate(GLIDE)
}

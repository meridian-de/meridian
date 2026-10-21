//! The notifications listed at the bottom of the card, by app, the app
//! with the newest first: the newest of each, and the rest of an app's
//! under it once asked for. A click on one does what it offers and closes
//! the card; dragged aside far enough, or dismissed, it is gone, and Clear
//! All takes them all.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use meridian_i18n::{gettext, gettext_f, ngettext_f};
use meridian_toolkit::{
    Align, Axis, Drag, DragPhase, Paint, Sides, Spring, Timer, View, column, icon, label, overlay,
    picture, row, scroll, style::Style,
};

use super::{Event, parts::SYMBOL};
use crate::{
    apps,
    bar::{Bars, Message},
    control_center::notifications::{Notice, ago},
    motion,
};

/// The list: the most it grows to before it scrolls, between its rows,
/// how round they are, and how far in their content is.
const LIST_HEIGHT: f32 = 320.0;
const ROW_SPACING: f32 = 8.0;
const RADIUS: f32 = 24.0;
const PADDING: Sides = Sides {
    top: 12.0,
    right: 10.0,
    bottom: 12.0,
    left: 14.0,
};
const ICON: f32 = 32.0;
const SPACING: f32 = 12.0;
const LINE_SPACING: f32 = 2.0;
const BUTTON_SPACING: f32 = 6.0;
const DISMISS: f32 = 24.0;
const PILL: f32 = 28.0;
const ACTION: f32 = 32.0;
const PILL_SIDES: f32 = 12.0;
const HEADING_FONT: &str = "Adwaita Sans Bold 11";
const SUMMARY_FONT: &str = "Adwaita Sans Bold 11";
const BODY_FONT: &str = "Adwaita Sans 11";
const SMALL_FONT: &str = "Adwaita Sans 9.17";
const PILL_FONT: &str = "Adwaita Sans 10";
const SMALL_OPACITY: f32 = 0.7;
const THROWN: f32 = 1.0 / 3.0;
const GLIDE: Spring = Spring::SWIFT;

#[derive(Clone)]
pub(in crate::bar) enum Heard {
    Dismiss(u32),
    Gone(u32),
    Activate(u32, String),
    OpenLink(String),
    Copy(u32, String),
    Clear,
    More(String),
    Dragged(u32, Drag),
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
            Heard::Dismiss(id) => self.slide_aside(id, 1.0),
            Heard::Gone(id) => {
                self.center.notices.going.remove(&id);
                notifications.dismiss(id);
            }
            Heard::Activate(id, action) => {
                notifications.activate(id, &action);
                self.menu_closed();
            }
            Heard::OpenLink(link) => {
                apps::open_uri_on_display(&link);
                self.menu_closed();
            }
            Heard::Copy(id, code) => {
                self.shell.wayland.copy(&code);
                self.center.notices.copied = Some(id);
            }
            Heard::Clear => notifications.clear(),
            Heard::More(app) => {
                let expanded = &mut self.center.notices.expanded;
                if !expanded.remove(&app) {
                    expanded.insert(app);
                }
            }
            Heard::Dragged(id, drag) => match drag.phase {
                DragPhase::Began | DragPhase::Moved => {
                    self.center.notices.dragged = Some((id, drag.dx));
                }
                DragPhase::Ended | DragPhase::Refused => {
                    self.center.notices.dragged = None;
                    let width = super::CARD_WIDTH;
                    if drag.phase == DragPhase::Ended && drag.dx.abs() > width * THROWN {
                        self.slide_aside(id, drag.dx.signum());
                    }
                }
            },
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
        let mut rows = Vec::new();
        for (app, group) in &groups {
            let expanded = notices.expanded.contains(app);
            let shown = if expanded { group.len() } else { 1 };
            rows.extend(group[..shown].iter().map(|notice| {
                self.notice_view(style, notice)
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
                .radius(RADIUS)
                .clip();
        Some(
            column([heading, list])
                .spacing(ROW_SPACING)
                .key("notices")
                .animate(GLIDE),
        )
    }

    fn notice_view(&self, style: &Style, notice: &Notice) -> View<Message> {
        let notices = &self.center.notices;
        let shown_icon = match &notice.image {
            Some(path) => picture(path.clone()),
            None => match notice.icon.strip_prefix("file://") {
                Some(path) => picture(path),
                None if notice.icon.starts_with('/') => picture(notice.icon.as_str()),
                None => icon(icon_name(&notice.icon), ICON),
            },
        };
        let small = |text: String| label(text).font(SMALL_FONT).opacity(SMALL_OPACITY);
        let mut lines = vec![
            row([
                small(notice.app.clone())
                    .ellipsize()
                    .expand(true, false)
                    .align(Align::Start, Align::Center),
                small(ago(notice.time)).align(Align::End, Align::Center),
            ])
            .spacing(BUTTON_SPACING),
            label(notice.summary.as_str())
                .font(SUMMARY_FONT)
                .wrap()
                .lines(2)
                .align(Align::Start, Align::Start),
        ];
        if !notice.body.is_empty() {
            lines.push(
                label(notice.body.as_str())
                    .font(BODY_FONT)
                    .wrap()
                    .lines(3)
                    .align(Align::Start, Align::Start),
            );
        }
        let buttons = self.notice_buttons(style, notice);
        if !buttons.is_empty() {
            lines.push(
                row(buttons)
                    .spacing(BUTTON_SPACING)
                    .margin(Sides {
                        top: BUTTON_SPACING,
                        ..Sides::default()
                    })
                    .align(Align::Start, Align::Start),
            );
        }
        let dismiss =
            overlay([icon("window-close-symbolic", SYMBOL).align(Align::Center, Align::Center)])
                .least(DISMISS, DISMISS)
                .radius(DISMISS / 2.0)
                .item_control(style, false)
                .tooltip(gettext("Dismiss"))
                .on_press(heard(Heard::Dismiss(notice.id)))
                .align(Align::End, Align::Start);
        let id = notice.id;
        let mut card = overlay([row([
            overlay([shown_icon])
                .least(ICON, ICON)
                .most_across(ICON)
                .align(Align::Start, Align::Start),
            column(lines)
                .spacing(LINE_SPACING)
                .expand(true, false)
                .align(Align::Fill, Align::Start),
            dismiss,
        ])
        .spacing(SPACING)
        .margin(PADDING)])
        .radius(RADIUS)
        .fill(Paint::Current(style.controls(style.glass).fill))
        .inset(style)
        .on_drag(move |drag| heard(Heard::Dragged(id, drag)));
        if notice.default {
            card = card.on_press(heard(Heard::Activate(id, "default".to_owned())));
        }
        if let Some((toward, _)) = notices.going.get(&id) {
            return card.offset(toward * super::CARD_WIDTH, 0.0).opacity(0.0);
        }
        match notices.dragged {
            Some((dragged, dx)) if dragged == id => {
                let thrown = super::CARD_WIDTH * THROWN;
                card.offset(dx, 0.0)
                    .opacity((1.0 - dx.abs() / thrown / 2.0).clamp(0.0, 1.0))
            }
            _ => card,
        }
    }

    fn notice_buttons(&self, style: &Style, notice: &Notice) -> Vec<View<Message>> {
        let mut buttons = Vec::new();
        if let Some(code) = &notice.code {
            let text = if self.center.notices.copied == Some(notice.id) {
                gettext("Copied")
            } else {
                gettext_f("Copy {code}", &[("code", code)])
            };
            buttons.push(pill(
                style,
                &text,
                ACTION,
                heard(Heard::Copy(notice.id, code.clone())),
            ));
        }
        for (link, place) in &notice.links {
            let text = if notice.links.len() == 1 {
                gettext("Open Link")
            } else {
                gettext_f("Open {place}", &[("place", place)])
            };
            buttons.push(
                pill(style, &text, ACTION, heard(Heard::OpenLink(link.clone())))
                    .tooltip(link.clone()),
            );
        }
        buttons.extend(notice.actions.iter().map(|(key, text)| {
            pill(
                style,
                text,
                ACTION,
                heard(Heard::Activate(notice.id, key.clone())),
            )
        }));
        buttons
    }
}

fn pill(style: &Style, text: &str, height: f32, pressed: Message) -> View<Message> {
    overlay([label(text)
        .font(PILL_FONT)
        .ellipsize()
        .margin(Sides {
            top: 0.0,
            right: PILL_SIDES,
            bottom: 0.0,
            left: PILL_SIDES,
        })
        .align(Align::Center, Align::Center)])
    .least(0.0, height)
    .radius(height / 2.0)
    .control(style, true)
    .on_press(pressed)
}

fn icon_name(name: &str) -> &str {
    if name.is_empty() {
        "dialog-information-symbolic"
    } else {
        name
    }
}

//! Keyboard shortcuts as they are shown: keys in caps, and an app's
//! shortcuts listed in a dialog.

use meridian_canvas::Point;
use meridian_text::Font;

use crate::{
    WidgetLayout, WidgetLook, accelerator,
    dialog::dialog_sink,
    i18n::tr,
    preferences::section,
    rows::list_row,
    style::DIM,
    view::{Align, Axis, BoxShadow, Insets, Paint, Sink, View, Widget, column, label, row, scroll},
};

const KEYCAP: f32 = 28.0;
const KEYCAP_SIDES: f32 = 6.0;
const KEYCAP_FONT: Font = Font::BODY.size(10.0);
const KEYCAP_RADIUS: f32 = 6.0;
const SHORTCUTS_WIDTH: f32 = 520.0;
const SECTION_SPACING: f32 = 24.0;
/// How tall the dialog grows before its shortcuts scroll.
const SHORTCUTS_MOST: f32 = 560.0;

/// Shortcuts that go together under a title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutSection {
    pub title: String,
    /// What each does, and its accelerators, as `<Control>q`.
    pub shortcuts: Vec<(String, Vec<String>)>,
}

/// The keys of `accelerators` that `accelerator::listed` picks, each in a
/// cap, the accelerators apart by a slash; nothing for none.
#[track_caller]
pub fn keycaps<M>(accelerators: &[String]) -> View<M> {
    let mut parts: Vec<View<M>> = Vec::new();
    for (at, keys) in accelerator::listed(accelerators).into_iter().enumerate() {
        if at > 0 {
            parts.push(
                label("/")
                    .opacity(DIM)
                    .align(Align::Center, Align::Center)
                    .into(),
            );
        }
        for key in keys {
            parts.push(keycap(key));
        }
    }
    row(parts).spacing(6.0).into()
}

#[track_caller]
fn keycap<M>(key: String) -> View<M> {
    crate::overlay![
        label(key)
            .font(KEYCAP_FONT)
            .align(Align::Center, Align::Center)
            .margin(Insets {
                left: KEYCAP_SIDES,
                right: KEYCAP_SIDES,
                ..Insets::default()
            })
    ]
    .min_size(KEYCAP, KEYCAP)
    .radius(KEYCAP_RADIUS)
    .background(Paint::Foreground(0.1))
    .box_shadow(BoxShadow {
        offset: Point { x: 0.0, y: -2.0 },
        blur: 0.0,
        spread: 0.0,
        color: [0.0, 0.0, 0.0, 0.12],
        inset: true,
    })
    .align(Align::Center, Align::Center)
    .into()
}

/// A dialog listing an app's keyboard shortcuts by section, a button
/// closing it telling `close`.
#[track_caller]
pub fn shortcuts_dialog<M: Clone + 'static>(sections: &[ShortcutSection], close: M) -> View<M> {
    shortcuts_dialog_sink(sections, Sink::Tell(close))
}

#[track_caller]
pub(crate) fn shortcuts_dialog_sink<M: Clone + 'static>(
    sections: &[ShortcutSection],
    close: Sink<M>,
) -> View<M> {
    let groups = sections.iter().enumerate().map(|(at, shortcuts)| {
        let rows = shortcuts.shortcuts.iter().map(|(what, accelerators)| {
            list_row(what.clone())
                .suffix(keycaps(accelerators))
                .key(what.clone())
        });
        section(shortcuts.title.clone())
            .unboxed()
            .rows(rows)
            .key(at)
    });
    let content = scroll(
        Axis::Down,
        column(groups)
            .spacing(SECTION_SPACING)
            .margin(Insets::all(SECTION_SPACING)),
    )
    .max_content_size(SHORTCUTS_MOST);
    dialog_sink(tr!("keyboard-shortcuts"), close, content)
        .width(SHORTCUTS_WIDTH)
        .into()
}

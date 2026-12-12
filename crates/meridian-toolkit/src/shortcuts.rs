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
    /// What each does, and its accelerators, as `<Control>q` or key ranges
    /// such as `<Alt>1..9`.
    pub shortcuts: Vec<(String, Vec<String>)>,
}

impl ShortcutSection {
    /// A section titled `title` listing `(description, accelerator)` pairs.
    #[must_use]
    pub fn new(
        title: impl Into<String>,
        shortcuts: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
    ) -> Self {
        Self {
            title: title.into(),
            shortcuts: shortcuts
                .into_iter()
                .map(|(description, accelerator)| (description.into(), vec![accelerator.into()]))
                .collect(),
        }
    }
}

enum CapEntry {
    Single(Vec<String>),
    Range(Vec<String>, Vec<String>),
}

fn parse_cap_entry(text: &str) -> Option<CapEntry> {
    if let Some((start, end)) = text.split_once("..") {
        let from = accelerator::parts(start);
        let to = accelerator::parts(end);
        if !from.is_empty() && !to.is_empty() {
            return Some(CapEntry::Range(from, to));
        }
        return None;
    }
    let parts = accelerator::parts(text);
    (!parts.is_empty()).then_some(CapEntry::Single(parts))
}

fn listed_caps(accelerators: &[String]) -> Vec<CapEntry> {
    let parsed: Vec<(bool, CapEntry)> = accelerators
        .iter()
        .filter_map(|text| {
            let entry = parse_cap_entry(text)?;
            let is_keypad = match &entry {
                CapEntry::Single(parts) => parts.iter().any(|part| part.starts_with("KP ")),
                CapEntry::Range(from, to) => from
                    .iter()
                    .chain(to.iter())
                    .any(|part| part.starts_with("KP ")),
            };
            Some((is_keypad, entry))
        })
        .collect();
    let has_non_keypad = parsed.iter().any(|(keypad, _)| !keypad);
    parsed
        .into_iter()
        .filter(|(keypad, _)| !(has_non_keypad && *keypad))
        .map(|(_, entry)| entry)
        .collect()
}

/// The keys of `accelerators`, each in a cap, alternatives apart by a slash
/// and ranges (`<Alt>1..9`) joined by an en-dash; nothing for none.
#[track_caller]
pub fn keycaps<M>(accelerators: &[String]) -> View<M> {
    let entries = listed_caps(accelerators);
    let last = entries.len().saturating_sub(1);
    let groups: Vec<View<M>> = entries
        .into_iter()
        .enumerate()
        .map(|(at, entry)| {
            let mut parts: Vec<View<M>> = Vec::new();
            match entry {
                CapEntry::Single(keys) => {
                    for key in keys {
                        parts.push(keycap(key));
                    }
                }
                CapEntry::Range(from, to) => {
                    for key in from {
                        parts.push(keycap(key));
                    }
                    parts.push(
                        label("–")
                            .opacity(DIM)
                            .align(Align::Center, Align::Center)
                            .into(),
                    );
                    for key in to {
                        parts.push(keycap(key));
                    }
                }
            }
            if at < last {
                parts.push(
                    label("/")
                        .opacity(DIM)
                        .align(Align::Center, Align::Center)
                        .into(),
                );
            }
            row(parts).spacing(6.0).into()
        })
        .collect();
    crate::wrap_box(groups).spacing(6.0).into()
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
                .in_form()
                .suffix(keycaps(accelerators))
                .key(what.clone())
        });
        section(shortcuts.title.clone()).rows(rows).key(at)
    });
    let content = scroll(
        Axis::Down,
        crate::view::form(
            SHORTCUTS_WIDTH - 2.0 * SECTION_SPACING,
            column(groups).spacing(SECTION_SPACING),
        )
        .margin(Insets::all(SECTION_SPACING)),
    )
    .bar_ends_with_corners(
        (0.0, crate::view::CornerClearance::None),
        (
            0.0,
            crate::view::CornerClearance::Scaled(crate::dialog::SHEET_RADIUS),
        ),
    )
    .max_content_size(SHORTCUTS_MOST);
    dialog_sink(tr!("keyboard-shortcuts"), close, content)
        .width(SHORTCUTS_WIDTH)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{self, Role};
    use crate::tree::{Node, Place};
    use meridian_text::Typesetter;

    #[test]
    fn keycaps_renders_key_ranges_with_en_dash() {
        let view = keycaps::<()>(&["<Alt>1..9".to_owned()]);
        let mut node = Node::new(view);
        let mut typesetter = Typesetter::default();
        node.allocate_root(
            Place {
                x: 0.0,
                y: 0.0,
                width: 240.0,
                height: 40.0,
            },
            &mut typesetter,
        );
        crate::draw::unseen(&mut node, &mut typesetter, &mut crate::draw::Ids::default());
        let update = access::tree(&node, (Role::Window, ""), None, &[]);
        let texts: Vec<_> = update.nodes.iter().filter_map(|(_, n)| n.value()).collect();
        assert_eq!(texts, ["Alt", "1", "–", "9"]);
    }

    #[test]
    fn keycaps_renders_all_four_accelerators_without_truncation() {
        let accels: Vec<String> = ["Left", "Right", "Up", "Down"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let view = keycaps::<()>(&accels);
        let mut node = Node::new(view);
        let mut typesetter = Typesetter::default();
        node.allocate_root(
            Place {
                x: 0.0,
                y: 0.0,
                width: 400.0,
                height: 80.0,
            },
            &mut typesetter,
        );
        crate::draw::unseen(&mut node, &mut typesetter, &mut crate::draw::Ids::default());
        let update = access::tree(&node, (Role::Window, ""), None, &[]);
        let texts: Vec<_> = update.nodes.iter().filter_map(|(_, n)| n.value()).collect();
        let caps: Vec<&str> = texts.into_iter().filter(|t| *t != "/").collect();
        assert_eq!(
            caps.len(),
            4,
            "all four directional keycaps must render: {caps:?}"
        );
    }

    #[test]
    fn shortcuts_dialog_wraps_multi_keycap_rows_without_clipping_at_360px() {
        fn collect_label_bounds<M>(node: &Node<M>, left: f32, out: &mut Vec<(String, f32, f32)>) {
            let x = left + node.place.x;
            if let crate::tree::Shown::Label(text) = &node.shown {
                out.push((text.label.text.clone(), x, x + node.place.width));
            }
            for child in &node.children {
                collect_label_bounds(child, x, out);
            }
        }

        let sections = [ShortcutSection {
            title: "Navigation".to_owned(),
            shortcuts: vec![
                (
                    "Move Selection".to_owned(),
                    ["Left", "Right", "Up", "Down"]
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                ),
                (
                    "Redo Last Action".to_owned(),
                    ["<Control><Shift>z", "<Control>y", "<Alt>BackSpace"]
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                ),
            ],
        }];
        let mut node = Node::new(shortcuts_dialog(&sections, ()));
        let mut typesetter = Typesetter::default();
        node.allocate_root(
            Place {
                x: 0.0,
                y: 0.0,
                width: 360.0,
                height: 600.0,
            },
            &mut typesetter,
        );
        let mut labels = Vec::new();
        collect_label_bounds(&node, 0.0, &mut labels);
        for expected in ["←", "→", "↑", "↓", "Y", "Z"] {
            assert!(
                labels.iter().any(|(text, _, _)| text == expected),
                "expected keycap {expected:?} in dialog: {labels:?}"
            );
        }
        let clipped: Vec<_> = labels
            .iter()
            .filter(|(_, left, right)| *left < -0.5 || *right > 360.5)
            .collect();
        assert_eq!(
            clipped,
            Vec::<&(String, f32, f32)>::new(),
            "no keycap label may clip past 360 px width: {labels:?}"
        );
    }
}

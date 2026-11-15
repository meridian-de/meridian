//! A dot for each workspace of the bar's display, the shown one's long,
//! and those with a window wanting attention in the accent color. The
//! long one passes from dot to dot on a spring; a scroll over them goes
//! through the workspaces, a click opens the overview, and something
//! dragged from elsewhere held on a dot goes to its workspace.

use meridian_toolkit::{
    Align, DragData, Insets, Paint, Spring, View, Widget, WidgetInput, WidgetLayout, WidgetLook,
    WidgetMotion, empty, overlay, paint, row,
};

use crate::wayland::{Wayland, Workspace};

const SIZE: f32 = 6.0;
const GAP: f32 = 2.0;
const LONG_HEIGHT: f32 = 8.0;
pub(crate) const FAINT: f32 = 0.5;

pub(crate) fn long_length(dots: usize) -> f32 {
    match dots {
        ..=3 => 29.0,
        4..=6 => 26.0,
        _ => 22.0,
    }
}

pub(super) fn view<M: Clone + 'static>(
    workspaces: &[Workspace],
    tall: f32,
    rested: impl Fn(&str) -> M,
) -> View<M> {
    let length = long_length(workspaces.len());
    row(workspaces.iter().map(|workspace| {
        let fill = if workspace.urgent {
            paint::ACCENT_TEXT
        } else if workspace.active {
            Paint::Foreground(1.0)
        } else {
            Paint::Foreground(FAINT)
        };
        overlay![dot(workspace.active, length, fill)]
            .min_size(0.0, tall)
            .animate(Spring::SWIFT)
            .spring_loaded({
                let rested = rested(&workspace.name);
                move |carried| (!matches!(carried, DragData::Text(Some(_)))).then(|| rested.clone())
            })
            .key(&workspace.name)
    }))
    .align(Align::Center, Align::Center)
    .into()
}

pub(crate) fn dot<M>(shown: bool, length: f32, fill: Paint) -> View<M> {
    let (width, height) = if shown {
        (length, LONG_HEIGHT)
    } else {
        (SIZE, SIZE)
    };
    empty()
        .min_size(width, height)
        .radius(height / 2.0)
        .background(fill)
        .animate(Spring::SWIFT)
        .align(Align::Center, Align::Center)
        .margin(Insets {
            top: 0.0,
            right: GAP,
            bottom: 0.0,
            left: GAP,
        })
}

/// Goes to the workspace called `name` on the display named `connector`.
pub fn go_to(wayland: &Wayland, connector: &str, name: &str) {
    let workspaces = wayland.workspaces_on(Some(connector));
    if let Some(workspace) = workspaces.iter().find(|workspace| workspace.name == name) {
        wayland.activate_workspace(workspace);
    }
}

/// Goes to the workspace after the one shown on the display named
/// `connector`, or before it, as `by` is more than nothing or less.
pub fn step_on(wayland: &Wayland, connector: Option<&str>, by: f32) {
    let workspaces = wayland.workspaces_on(connector);
    let Some(active) = workspaces.iter().position(|workspace| workspace.active) else {
        return;
    };
    let next = if by > 0.0 {
        workspaces.get(active + 1)
    } else if by < 0.0 {
        active
            .checked_sub(1)
            .and_then(|index| workspaces.get(index))
    } else {
        None
    };
    if let Some(next) = next {
        wayland.activate_workspace(next);
    }
}

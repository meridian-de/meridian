//! Surfaces described by a component, matched with those shown, and their sizes and places.

use meridian_text::Typesetter;

use super::{Drawn, Shell, Shown, Surface};
use crate::{
    access,
    access::Request,
    display::Display,
    surface::{Anchor, Bounds, KeyboardInteractivity, LayerOptions, Placement, WindowOptions},
    tree::{Node, Popover},
    view::{Axis, Key, Side},
};

pub(super) fn describe<M: 'static>(
    display: &Display,
    asked: &async_channel::Sender<(Key, Request)>,
    shown: &mut Vec<Shown<M>>,
    surfaces: Vec<Surface<M>>,
    typesetter: &mut Typesetter,
    told: &mut Vec<M>,
) {
    for shown in shown.iter_mut() {
        shown.access_stale = true;
    }
    let (mut leaving, staying): (Vec<_>, Vec<_>) = std::mem::take(shown)
        .into_iter()
        .partition(|shown| shown.leaving.is_some() && !shown.hidden);
    let mut kept: Vec<Option<Shown<M>>> = staying.into_iter().map(Some).collect();
    let mut made = false;
    for described in surfaces {
        // One the compositor closed, as its output went, is made again.
        let found = kept.iter_mut().find(|kept| {
            kept.as_ref().is_some_and(|kept| {
                kept.key == described.key && kept.surface.keeps(&described.role)
            })
        });
        if let Some(mut kept) = found.and_then(Option::take) {
            let hidden = described.hidden;
            kept.update(described);
            kept.hide(hidden, told);
            shown.push(kept);
            continue;
        }
        // One fading out under its key comes back as it fades in, or gives
        // way at once to one there at once.
        if let Some(at) = leaving
            .iter()
            .position(|going| going.key == described.key && going.surface.keeps(&described.role))
        {
            let mut going = leaving.swap_remove(at);
            if described.fading.is_some_and(|fading| fading.coming) {
                going.come_back();
                going.update(described);
                shown.push(going);
                continue;
            }
            told.extend(going.told_gone.take());
        }
        if let Some(built) = make_shown(display, asked, described, shown, &kept, typesetter, told) {
            made = true;
            shown.push(built);
        }
    }
    retire_removed(kept, shown, told);
    shown.extend(leaving);
    // Configured before this draw, as a layer shell client does, a surface
    // shows with its first frame, not a turn of the main loop after the
    // compositor arranged it.
    if made {
        display.roundtrip();
    }
}

fn make_shown<M: 'static>(
    display: &Display,
    asked: &async_channel::Sender<(Key, Request)>,
    described: Surface<M>,
    shown: &[Shown<M>],
    kept: &[Option<Shown<M>>],
    typesetter: &mut Typesetter,
    told: &mut Vec<M>,
) -> Option<Shown<M>> {
    let parent_toplevel = match &described.role {
        crate::app::Role::Window(options) => options.parent_window.and_then(|parent_key| {
            shown
                .iter()
                .chain(kept.iter().flatten())
                .find(|candidate| candidate.key == parent_key)
                .and_then(|candidate| match &candidate.surface {
                    Shell::Window { surface, .. } => Some(surface.toplevel()),
                    _ => None,
                })
        }),
        _ => None,
    };
    let mut root = Node::new(described.root);
    let surface = Shell::make(
        display,
        described.role,
        described.copied,
        &mut root,
        typesetter,
        described.hidden,
        parent_toplevel,
    )?;
    if let Some(made) = &described.made {
        told.push(made(surface.showing().wl_surface().clone()));
    }
    if let Some(made) = &described.runs.made {
        made(surface.showing().wl_surface().clone());
    }
    let access =
        (!matches!(surface, Shell::Copy { .. })).then(|| access::Window::new(described.key, asked));
    Some(Shown {
        key: described.key,
        surface,
        root,
        gone: Vec::new(),
        fading: described.fading,
        told_shown: described.shown,
        drawn_once: false,
        told_gone: described.gone,
        told_output: described.output,
        output: None,
        told_output_info: described.output_info,
        active_output: None,
        told_scale: described.scale,
        scale: None,
        told_covered: described.covered,
        covered: false,
        told_behind: described.behind,
        behind: None,
        told_tint: described.tint,
        tint: None,
        tinting: None,
        gauged: None,
        told_close: described.close,
        told_state: described.state,
        state: None,
        told_shortcuts: described.shortcuts,
        runs: described.runs,
        access,
        access_keyboard: None,
        access_stale: true,
        access_pushed: std::rc::Rc::new(std::cell::Cell::new(false)),
        handle_pushed: std::rc::Rc::new(std::cell::Cell::new(false)),
        access_told: None,
        leaving: None,
        fading_out: false,
        left: false,
        hidden: described.hidden,
        drawn: Drawn::default(),
    })
}

fn retire_removed<M: 'static>(
    kept: Vec<Option<Shown<M>>>,
    shown: &mut Vec<Shown<M>>,
    told: &mut Vec<M>,
) {
    for mut going in kept.into_iter().flatten() {
        let drawn = going.drawn.root.is_some() && !going.surface.closed();
        // Hidden, it was told gone as it hid, or never showed.
        let hidden = std::mem::take(&mut going.hidden);
        if going.fading.is_some()
            && drawn
            && let Shell::Layer {
                options, surface, ..
            } = &mut going.surface
        {
            options.keyboard = KeyboardInteractivity::None;
            surface.let_go();
            going.leaving = Some(going.drawn.ids.cookie());
            shown.push(going);
        } else if !hidden {
            told.extend(going.told_gone);
        }
    }
}

pub(super) fn leave<M: 'static>(shown: &mut Vec<Shown<M>>, told: &mut Vec<M>) -> bool {
    if !shown.iter().any(|shown| shown.left) {
        return false;
    }
    let mut hid = false;
    for hiding in shown.iter_mut().filter(|shown| shown.left && shown.hidden) {
        hiding.leaving = None;
        hiding.fading_out = false;
        hiding.left = false;
        told.extend(hiding.told_gone.take());
        hid = true;
    }
    let (left, staying) = std::mem::take(shown)
        .into_iter()
        .partition(|shown| shown.left);
    *shown = staying;
    told.extend(
        left.into_iter()
            .filter_map(|shown: Shown<M>| shown.told_gone),
    );
    hid
}

pub(super) fn sized<M>(
    options: &LayerOptions,
    root: &mut Node<M>,
    typesetter: &mut Typesetter,
) -> LayerOptions {
    let stretched = |edges: Anchor| options.anchor.contains(edges);
    let mut sized = options.clone();
    if sized.size.0 == 0 && !stretched(Anchor::Left | Anchor::Right) {
        sized.size.0 = whole(root.measure(Axis::Across, None, typesetter).1);
    }
    if sized.size.1 == 0 && !stretched(Anchor::Top | Anchor::Bottom) {
        let width = (sized.size.0 > 0).then_some(sized.size.0 as f32);
        sized.size.1 = whole(root.measure(Axis::Down, width, typesetter).1);
    }
    sized
}

pub(super) fn least<M>(
    options: &WindowOptions,
    root: &mut Node<M>,
    typesetter: &mut Typesetter,
) -> (u32, u32) {
    let (mut width, mut height) = options.min_size;
    if width == 0 {
        width = whole(root.measure(Axis::Across, None, typesetter).0);
    }
    if height == 0 {
        height = whole(root.measure(Axis::Down, Some(width as f32), typesetter).0);
    }
    (width, height)
}

pub(super) fn chosen<M>(
    options: &WindowOptions,
    least: (u32, u32),
    root: &mut Node<M>,
    typesetter: &mut Typesetter,
) -> (u32, u32) {
    let (mut width, mut height) = options.size;
    if width == 0 {
        width = whole(root.measure(Axis::Across, None, typesetter).1);
    }
    width = width.max(least.0);
    if height == 0 {
        height = whole(root.measure(Axis::Down, Some(width as f32), typesetter).1);
    }
    (width, height.max(least.1))
}

pub(super) fn placement<M>(
    popover: &mut Popover<M>,
    anchor: Bounds,
    parent_size: (i32, i32),
    typesetter: &mut Typesetter,
    touch: bool,
) -> Placement {
    let width = whole(popover.root.measure(Axis::Across, None, typesetter).1);
    let height = whole(
        popover
            .root
            .measure(Axis::Down, Some(width as f32), typesetter)
            .1,
    );
    let (dx, dy) = popover.options.offset;
    let (offset, gap) = (
        (dx.round() as i32, dy.round() as i32),
        popover.options.gap.round() as i32,
    );
    let (x, y, w, h) = anchor;
    if popover.options.pointer {
        // Expand the anchor symmetrically by the cursor clearance so flipping
        // across either axis keeps the same gap away from the pointer.
        let (mut dx, mut dy) = (offset.0.abs(), offset.1.abs());
        if touch {
            let (tdx, tdy) = crate::menu::FROM_POINT_TOUCH;
            dx = dx.max(tdx.round() as i32);
            dy = dy.max(tdy.round() as i32);
        }
        let (align, side) = flip_pointer_placement(
            anchor,
            (dx, dy),
            (width, height),
            parent_size,
            popover.options.align,
            popover.side,
        );
        return Placement {
            anchor: (x - dx, y - dy, (w + 2 * dx).max(1), (h + 2 * dy).max(1)),
            size: (width, height),
            side,
            align,
            offset: (0, 0),
            pointer: true,
        };
    }
    // Kept off on both sides, as the compositor flips it to the other
    // where it would not fit, but not its offset.
    let anchor = match popover.side {
        Side::Top | Side::Bottom => (x, y - gap, w, h + 2 * gap),
        Side::Left | Side::Right => (x - gap, y, w + 2 * gap, h),
    };
    Placement {
        anchor,
        size: (width, height),
        side: popover.side,
        align: popover.options.align,
        offset,
        pointer: false,
    }
}

fn flip_pointer_placement(
    (x, y, w, h): Bounds,
    (dx, dy): (i32, i32),
    (width, height): (u32, u32),
    (parent_w, parent_h): (i32, i32),
    mut align: crate::view::Align,
    mut side: Side,
) -> (crate::view::Align, Side) {
    let width_i = i32::try_from(width).unwrap_or(i32::MAX);
    let height_i = i32::try_from(height).unwrap_or(i32::MAX);
    if parent_w > 0 {
        let right_edge = x
            .saturating_add(w)
            .saturating_add(dx)
            .saturating_add(width_i);
        let left_room = x.saturating_sub(dx);
        match align {
            crate::view::Align::Start if right_edge > parent_w && left_room >= width_i => {
                align = crate::view::Align::End;
            }
            crate::view::Align::End if left_room < width_i && right_edge <= parent_w => {
                align = crate::view::Align::Start;
            }
            _ => {}
        }
    }
    if parent_h > 0 {
        let bottom_edge = y
            .saturating_add(h)
            .saturating_add(dy)
            .saturating_add(height_i);
        let top_room = y.saturating_sub(dy);
        match side {
            Side::Bottom if bottom_edge > parent_h && top_room >= height_i => {
                side = Side::Top;
            }
            Side::Top if top_room < height_i && bottom_edge <= parent_h => {
                side = Side::Bottom;
            }
            _ => {}
        }
    }
    (align, side)
}
pub(super) fn whole(size: f32) -> u32 {
    // Never 0, which asks to be stretched between edges it is not
    // anchored to.
    (size.ceil() as u32).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leave_preserves_shown_allocation_when_no_surface_left() {
        let mut shown: Vec<Shown<()>> = Vec::with_capacity(4);
        let ptr = shown.as_ptr();
        let cap = shown.capacity();
        let mut told = Vec::new();

        assert!(!leave(&mut shown, &mut told));
        assert!(told.is_empty());
        assert_eq!(shown.as_ptr(), ptr);
        assert_eq!(shown.capacity(), cap);
    }
}

use std::time::Instant;

use super::{Fingers, LONG_PRESS, TOOLTIP_WAIT};
use crate::{
    WidgetInput, WidgetLayout,
    draw::drawn,
    seat::Input,
    tree::{BAR_REST, Node, Shown},
    view::{
        Axis, Band, Drag, Finger, Modifiers, Pinch, Placed, ScrollDelta, Touch, View, empty,
        lazy_grid, scroll,
    },
};

mod band;
mod pages;
mod press;
mod scroll;

#[derive(Debug, Clone, PartialEq)]
enum Told {
    Pressed(u8),
    Held,
    Dragged(Drag),
    Touched(Touch),
    Pointed(Option<(f32, f32)>),
    Turned(f32, f32),
    Pulled,
    Banded(Band),
    Zoomed(f32),
    Carried(crate::view::DropAction),
    CarriedOver(Placed),
    Menu(f32, f32),
    FingerMenu(f32, f32),
    Hovered(bool),
    DoubleClicked,
    Pinched(Pinch),
    Scrolled(ScrollDelta),
}

const FINGER: Finger = Finger::Touch(3);
const UP: Input = Input::Up { by: FINGER };

fn down(x: f32, y: f32) -> Input {
    Input::Down {
        by: FINGER,
        x,
        y,
        keys: Modifiers::default(),
    }
}

fn moved(x: f32, y: f32) -> Input {
    Input::Moved { by: FINGER, x, y }
}

fn down_pointer(x: f32, y: f32) -> Input {
    Input::Down {
        by: Finger::Pointer,
        x,
        y,
        keys: Modifiers::default(),
    }
}

fn pointer_to(x: f32, y: f32) -> Input {
    Input::Moved {
        by: Finger::Pointer,
        x,
        y,
    }
}

fn clicked(surface: &mut Surface, x: f32, y: f32) -> Vec<Told> {
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x,
        y,
    });
    surface.take(&Input::Down {
        by: Finger::Pointer,
        x,
        y,
        keys: Modifiers::default(),
    });
    surface.take(&Input::Up {
        by: Finger::Pointer,
    })
}

struct Surface {
    root: Node<Told>,
    fingers: Fingers,
    now: Instant,
}

impl Surface {
    fn new(view: View<Told>) -> Self {
        Self {
            root: drawn(view, 200.0, 100.0),
            fingers: Fingers::default(),
            now: Instant::now(),
        }
    }

    fn take(&mut self, input: &Input) -> Vec<Told> {
        self.lifting(input).0
    }

    fn lifting(&mut self, input: &Input) -> (Vec<Told>, Vec<String>) {
        let (mut told, mut lifts) = (Vec::new(), Vec::new());
        self.fingers.take(
            &mut self.root,
            input,
            self.now,
            self.now,
            &mut told,
            &mut lifts,
        );
        let texts = lifts.into_iter().filter_map(|lift| match lift.carried {
            crate::view::DropData::Text(text) => Some(text),
            crate::view::DropData::Files(_) | crate::view::DropData::Internal(_) => None,
        });
        (told, texts.collect())
    }

    fn wait(&mut self, long: std::time::Duration) -> Vec<Told> {
        self.now += long;
        let mut told = Vec::new();
        self.fingers.tick(&mut self.root, self.now, &mut told);
        told
    }

    fn tick(&mut self) -> (Vec<Told>, Option<Instant>) {
        let mut told = Vec::new();
        let next = self.fingers.tick(&mut self.root, self.now, &mut told);
        (told, next)
    }
}

fn two() -> View<Told> {
    crate::row![
        empty().min_size(100.0, 100.0).on_press(Told::Pressed(1)),
        empty().min_size(100.0, 100.0).on_press(Told::Pressed(2)),
    ]
    .into()
}

fn list() -> View<Told> {
    scroll(
        Axis::Down,
        lazy_grid(1, 100, (200.0, 20.0), |at| {
            empty().on_press(Told::Pressed(u8::try_from(at).unwrap_or(u8::MAX)))
        }),
    )
    .into()
}

fn offset(surface: &Surface) -> (f32, bool) {
    let gliding =
        |glide: crate::tree::Glide| !matches!(glide.curve, meridian_canvas::Curve::Follow { .. });
    match &surface.root.shown {
        Shown::Scroll(scrolled) => (scrolled.offset, scrolled.glide.is_some_and(gliding)),
        _ => unreachable!("a scroll view"),
    }
}

fn bar(surface: &Surface) -> crate::tree::Bar {
    match &surface.root.shown {
        Shown::Scroll(scrolled) if scrolled.bar_shows() => scrolled.bar,
        Shown::Scroll(_) => crate::tree::Bar::default(),
        _ => unreachable!("a scroll view"),
    }
}

fn knobs_held(node: &Node<Told>, held: &mut Vec<bool>) {
    if node.look.held_scale.is_some() {
        held.push(node.touched.held);
    }
    for child in &node.children {
        knobs_held(child, held);
    }
}

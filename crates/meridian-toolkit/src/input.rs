//! The pointer and fingers on a surface's views: what they hover and
//! press, held long or dragged, and fingers read whole by the views that
//! ask for them.

use std::time::{Duration, Instant};

use meridian_canvas::NodeId;

use crate::{
    seat::Input,
    tree::{Node, Place},
    view::{Drag, DragPhase, Finger, Phase, Touch},
};

pub(crate) const LONG_PRESS: Duration = Duration::from_millis(500);

pub(crate) const NEAR: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Held {
    Touch,
    Gesture {
        dragging: bool,
        done: bool,
        long: Option<Instant>,
    },
}

#[derive(Debug)]
struct Press {
    by: Finger,
    target: NodeId,
    from: (f32, f32),
    at: (f32, f32),
    held: Held,
}

#[derive(Debug, Default)]
pub(crate) struct Fingers {
    pointer: Option<(f32, f32)>,
    presses: Vec<Press>,
}

impl Fingers {
    pub(crate) fn take<M: Clone>(
        &mut self,
        root: &Node<M>,
        input: Input,
        now: Instant,
        told: &mut Vec<M>,
    ) -> Option<Instant> {
        match input {
            Input::Moved { by, x, y } => {
                if by == Finger::Pointer {
                    self.pointer = Some((x, y));
                }
                for press in self.presses.iter_mut().filter(|press| press.by == by) {
                    press.at = (x, y);
                    moved(root, press, told);
                }
            }
            Input::Left => self.pointer = None,
            Input::Down { by, x, y } => {
                if by == Finger::Pointer {
                    self.pointer = Some((x, y));
                }
                self.presses.retain(|press| press.by != by);
                let (target, held) = if let Some(target) = touchable(root, x, y) {
                    (target, Held::Touch)
                } else {
                    let target = pressable(root, x, y)?;
                    let (node, _) = find(root, target, (0.0, 0.0))?;
                    let long = node.handlers.long_press.as_ref().map(|_| now + LONG_PRESS);
                    let held = Held::Gesture {
                        dragging: false,
                        done: false,
                        long,
                    };
                    (target, held)
                };
                let press = Press {
                    by,
                    target,
                    from: (x, y),
                    at: (x, y),
                    held,
                };
                if held == Held::Touch {
                    touched(root, &press, Phase::Down, told);
                }
                self.presses.push(press);
                if let Held::Gesture { long, .. } = held {
                    return long;
                }
            }
            Input::Up { by } => {
                if let Some(at) = self.presses.iter().position(|press| press.by == by) {
                    let press = self.presses.remove(at);
                    ended(root, &press, false, told);
                }
            }
            Input::Cancelled => {
                let (cancelled, kept) = std::mem::take(&mut self.presses)
                    .into_iter()
                    .partition(|press| press.by != Finger::Pointer);
                self.presses = kept;
                for press in cancelled {
                    ended(root, &press, true, told);
                }
            }
        }
        None
    }

    pub(crate) fn tick<M: Clone>(&mut self, root: &Node<M>, now: Instant, told: &mut Vec<M>) {
        for press in &mut self.presses {
            let Held::Gesture { done, long, .. } = &mut press.held else {
                continue;
            };
            if long.is_some_and(|long| long <= now) {
                *long = None;
                *done = true;
                if let Some((node, _)) = find(root, press.target, (0.0, 0.0)) {
                    told.extend(node.handlers.long_press.clone());
                }
            }
        }
    }

    pub(crate) fn mark<M>(&self, root: &mut Node<M>) {
        mark(root, (0.0, 0.0), self.pointer, &self.presses);
    }
}

fn drawn_at<M>(node: &Node<M>) -> Place {
    Place {
        x: node.place.x + node.look.offset.x,
        y: node.place.y + node.look.offset.y,
        ..node.place
    }
}

fn find<M>(node: &Node<M>, id: NodeId, origin: (f32, f32)) -> Option<(&Node<M>, (f32, f32))> {
    let place = drawn_at(node);
    let corner = (origin.0 + place.x, origin.1 + place.y);
    if node
        .sent
        .group
        .as_ref()
        .is_some_and(|(drawn, _)| *drawn == id)
    {
        return Some((node, corner));
    }
    node.children
        .iter()
        .find_map(|child| find(child, id, corner))
}

fn touchable<M>(node: &Node<M>, x: f32, y: f32) -> Option<NodeId> {
    let place = drawn_at(node);
    if !place.contains(x, y) {
        return None;
    }
    if node.handlers.touch.is_some() {
        return node.sent.group.as_ref().map(|(id, _)| *id);
    }
    let (x, y) = (x - place.x, y - place.y);
    node.children
        .iter()
        .filter(|child| node.shown.shows(child))
        .rev()
        .find_map(|child| touchable(child, x, y))
}

fn pressable<M>(node: &Node<M>, x: f32, y: f32) -> Option<NodeId> {
    let place = drawn_at(node);
    if !place.contains(x, y) {
        return None;
    }
    let (x, y) = (x - place.x, y - place.y);
    node.children
        .iter()
        .filter(|child| node.shown.shows(child))
        .rev()
        .find_map(|child| pressable(child, x, y))
        .or_else(|| {
            node.sent
                .group
                .as_ref()
                .filter(|_| node.handlers.gestures())
                .map(|(id, _)| *id)
        })
}

fn over<M>(node: &Node<M>, corner: (f32, f32), (x, y): (f32, f32)) -> bool {
    let (x, y) = (x - corner.0, y - corner.1);
    x >= 0.0 && y >= 0.0 && x < node.place.width && y < node.place.height
}

fn touched<M>(root: &Node<M>, press: &Press, phase: Phase, told: &mut Vec<M>) {
    let Some((node, corner)) = find(root, press.target, (0.0, 0.0)) else {
        return;
    };
    if let Some(touch) = &node.handlers.touch {
        told.extend(touch(Touch {
            finger: press.by,
            phase,
            x: press.at.0 - corner.0,
            y: press.at.1 - corner.1,
        }));
    }
}

fn dragged<M>(node: &Node<M>, press: &Press, phase: DragPhase, told: &mut Vec<M>) {
    if let Some(drag) = &node.handlers.drag {
        told.push(drag(Drag {
            phase,
            dx: press.at.0 - press.from.0,
            dy: press.at.1 - press.from.1,
        }));
    }
}

fn moved<M>(root: &Node<M>, press: &mut Press, told: &mut Vec<M>) {
    if press.held == Held::Touch {
        touched(root, press, Phase::Moved, told);
        return;
    }
    let Some((node, _)) = find(root, press.target, (0.0, 0.0)) else {
        return;
    };
    let far = f32::hypot(press.at.0 - press.from.0, press.at.1 - press.from.1) > NEAR;
    let Held::Gesture { dragging, long, .. } = &mut press.held else {
        return;
    };
    if *dragging {
        dragged(node, press, DragPhase::Moved, told);
    } else if far {
        *long = None;
        if node.handlers.drag.is_some() {
            *dragging = true;
            dragged(node, press, DragPhase::Began, told);
        }
    }
}

fn ended<M: Clone>(root: &Node<M>, press: &Press, cancelled: bool, told: &mut Vec<M>) {
    let Some((node, corner)) = find(root, press.target, (0.0, 0.0)) else {
        return;
    };
    match press.held {
        Held::Touch => {
            let phase = if cancelled {
                Phase::Cancelled
            } else {
                Phase::Up
            };
            touched(root, press, phase, told);
        }
        Held::Gesture { dragging: true, .. } => dragged(node, press, DragPhase::Ended, told),
        Held::Gesture { done: false, .. } if !cancelled && over(node, corner, press.at) => {
            told.extend(node.handlers.press.clone());
        }
        Held::Gesture { .. } => {}
    }
}

fn mark<M>(node: &mut Node<M>, origin: (f32, f32), pointer: Option<(f32, f32)>, presses: &[Press]) {
    let place = drawn_at(node);
    let corner = (origin.0 + place.x, origin.1 + place.y);
    node.touched.hovered = pointer.is_some_and(|at| over(node, corner, at));
    node.touched.pressed = node.sent.group.as_ref().is_some_and(|(id, _)| {
        presses.iter().any(|press| {
            press.target == *id
                && matches!(
                    press.held,
                    Held::Gesture {
                        dragging: false,
                        ..
                    }
                )
                && over(node, corner, press.at)
        })
    });
    for child in &mut node.children {
        mark(child, corner, pointer, presses);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::{Fingers, LONG_PRESS};
    use crate::{
        draw::drawn,
        seat::Input,
        tree::Node,
        view::{Drag, DragPhase, Finger, Phase, Touch, View, empty, overlay, row},
    };

    #[derive(Debug, Clone, PartialEq)]
    enum Told {
        Pressed(u8),
        Held,
        Dragged(Drag),
        Touched(Touch),
    }

    const FINGER: Finger = Finger::Touch(3);

    fn down(x: f32, y: f32) -> Input {
        Input::Down { by: FINGER, x, y }
    }

    fn moved(x: f32, y: f32) -> Input {
        Input::Moved { by: FINGER, x, y }
    }

    const UP: Input = Input::Up { by: FINGER };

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

        fn take(&mut self, input: Input) -> Vec<Told> {
            let mut told = Vec::new();
            self.fingers.take(&self.root, input, self.now, &mut told);
            told
        }

        fn wait(&mut self, long: std::time::Duration) -> Vec<Told> {
            self.now += long;
            let mut told = Vec::new();
            self.fingers.tick(&self.root, self.now, &mut told);
            told
        }
    }

    fn two() -> View<Told> {
        row([
            empty().least(100.0, 100.0).on_press(Told::Pressed(1)),
            empty().least(100.0, 100.0).on_press(Told::Pressed(2)),
        ])
    }

    #[test]
    fn a_view_is_pressed_when_let_go_of_over_it() {
        let mut surface = Surface::new(two());
        assert_eq!(surface.take(down(150.0, 50.0)), []);
        assert_eq!(surface.take(moved(160.0, 60.0)), []);
        assert_eq!(surface.take(UP), [Told::Pressed(2)]);
        surface.take(down(150.0, 50.0));
        surface.take(moved(50.0, 50.0));
        assert_eq!(surface.take(UP), []);
    }

    #[test]
    fn a_view_held_still_is_held_long_and_not_pressed() {
        let held = || empty().on_press(Told::Pressed(1)).on_long_press(Told::Held);
        let mut surface = Surface::new(held());
        let long = {
            let mut told = Vec::new();
            surface
                .fingers
                .take(&surface.root, down(10.0, 10.0), surface.now, &mut told)
        };
        assert_eq!(long, Some(surface.now + LONG_PRESS));
        assert_eq!(surface.wait(LONG_PRESS / 2), []);
        assert_eq!(surface.wait(LONG_PRESS / 2), [Told::Held]);
        assert_eq!(surface.wait(LONG_PRESS), []);
        assert_eq!(surface.take(UP), []);
    }

    #[test]
    fn a_finger_moving_away_is_not_held_long() {
        let mut surface =
            Surface::new(empty().on_press(Told::Pressed(1)).on_long_press(Told::Held));
        surface.take(down(10.0, 10.0));
        surface.take(moved(30.0, 10.0));
        assert_eq!(surface.wait(LONG_PRESS), []);
        assert_eq!(surface.take(UP), [Told::Pressed(1)]);
    }

    #[test]
    fn a_view_dragged_far_enough_is_dragged_and_not_pressed() {
        let mut surface = Surface::new(empty().on_press(Told::Pressed(1)).on_drag(Told::Dragged));
        surface.take(down(10.0, 10.0));
        assert_eq!(surface.take(moved(14.0, 10.0)), []);
        let drag = |phase, dx, dy| Told::Dragged(Drag { phase, dx, dy });
        assert_eq!(
            surface.take(moved(30.0, 10.0)),
            [drag(DragPhase::Began, 20.0, 0.0)]
        );
        assert_eq!(
            surface.take(moved(30.0, 40.0)),
            [drag(DragPhase::Moved, 20.0, 30.0)]
        );
        assert_eq!(surface.take(UP), [drag(DragPhase::Ended, 20.0, 30.0)]);
    }

    #[test]
    fn a_view_reading_fingers_takes_them_ahead_of_what_is_in_it() {
        let read = overlay([empty().least(50.0, 50.0).on_press(Told::Pressed(1))])
            .least(100.0, 100.0)
            .offset(50.0, 0.0)
            .on_touch(|touch| Some(Told::Touched(touch)));
        let mut surface = Surface::new(row([read, empty()]));
        let touch = |phase, x, y| {
            Told::Touched(Touch {
                finger: FINGER,
                phase,
                x,
                y,
            })
        };
        assert_eq!(surface.take(down(20.0, 20.0)), []);
        surface.take(Input::Cancelled);
        assert_eq!(
            surface.take(down(60.0, 20.0)),
            [touch(Phase::Down, 10.0, 20.0)]
        );
        assert_eq!(
            surface.take(moved(190.0, 120.0)),
            [touch(Phase::Moved, 140.0, 120.0)]
        );
        assert_eq!(surface.take(UP), [touch(Phase::Up, 140.0, 120.0)]);
        surface.take(down(60.0, 20.0));
        assert_eq!(
            surface.take(Input::Cancelled),
            [touch(Phase::Cancelled, 10.0, 20.0)]
        );
    }
}

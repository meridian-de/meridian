//! The fingers and the pointer on a surface, followed from press to release.

use std::time::Instant;

use meridian_canvas::NodeId;
use meridian_motion::SPRING_LOADING;

use super::{
    Away, ContextMenuOpen, DOUBLE_CLICK, DOUBLE_TAP_REACH, EDGE_TICK, Edging, Fingers, Frame, Held,
    LONG_PRESS, Lift, NEAR, NOTCH, PINCH_STEP, Pinching, Press, RECENT, Resting, Springing,
    TOOLTIP_BROWSING, TOOLTIP_WAIT, WindowAsk, band_at_edge, drag_at_edge, ended, felt_touch,
    hit::{
        band_under, bar_at, cursor, deepest, drawn_over, edge_in, find, finger_menu, gesture,
        holder, pinch_taker, reading_fingers, scroll_at_edge, scroll_taker, scrolled, take_thumb,
        turned, zoomed,
    },
    left_tooltips, mark, moved, pointed, pointed_with, rested, rested_long, resting_in,
    scroll::{rest, rest_bars, speed, stop_glides, wheel},
    scroll_on, set_share, touched,
};
use crate::{
    haptics::Haptic,
    seat::Input,
    tree::Node,
    view::{
        Carry, Cursor, DropAction, DropEvent, DropPhase, Finger, Modifiers, Phase, Pinch, Placed,
        PointerButton, PointerEvent, ScrollDelta, ScrollSource, WindowControl,
    },
};

impl Fingers {
    pub(crate) fn set_pace(&mut self, pace: f64) {
        self.pace = pace;
    }

    fn motion_pace(&self) -> f64 {
        if self.pace > 0.0 { self.pace } else { 1.0 }
    }

    pub(crate) fn cursor<M>(&self, root: &Node<M>) -> Option<Cursor> {
        let active = self
            .presses
            .iter()
            .find(|press| press.by == Finger::Pointer);
        if let Some(press) = active
            && matches!(press.held, Held::Gesture { dragging: true, .. })
            && find(root, press.target, Frame::SURFACE)
                .is_some_and(|(node, _)| node.handlers.get().is_some_and(|h| h.dragged_by_handle))
        {
            return Some(Cursor::Grabbing);
        }
        let pressed = active.map(|press| press.from);
        Some(cursor(root, pressed.or(self.pointer)?))
    }

    pub(crate) fn take<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        input: &Input,
        at: Instant,
        now: Instant,
        told: &mut Vec<M>,
        lifts: &mut Vec<Lift<M>>,
    ) -> Option<Instant> {
        let mut path = None;
        let long = self.respond(root, input, at, now, told, lifts, &mut path);
        long.into_iter()
            .chain(self.rest_with(root, input, now, path.as_deref()))
            .min()
    }

    pub(crate) fn rest<M>(
        &mut self,
        root: &mut Node<M>,
        input: &Input,
        now: Instant,
    ) -> Option<Instant> {
        self.rest_with(root, input, now, None)
    }

    fn rest_with<M>(
        &mut self,
        root: &mut Node<M>,
        input: &Input,
        now: Instant,
        path: Option<&[usize]>,
    ) -> Option<Instant> {
        let pressed = match *input {
            // Moved while held, as what is dragged goes over others.
            Input::Moved {
                by: Finger::Pointer,
                ..
            } => self.presses.iter().any(|press| press.by == Finger::Pointer),
            // What it rests on can have moved out from under it.
            Input::Left
            | Input::Scroll { .. }
            | Input::ScrollEnded
            | Input::Up {
                by: Finger::Pointer,
            } => false,
            Input::Down {
                by: Finger::Pointer,
                ..
            } => true,
            _ => return None,
        };
        let scrolled = matches!(input, Input::Scroll { .. } | Input::ScrollEnded);
        if self.rests {
            let (showed, rests) = left_tooltips(root, Frame::SURFACE, self.pointer);
            self.rests = rests;
            if showed && !scrolled {
                self.browsing = Some(now + TOOLTIP_BROWSING);
            }
        } else {
            debug_assert!(!resting_in(root), "a view rests unknown to its surface");
        }
        let browsing = self.browsing.is_some_and(|until| now < until);
        let resting = Resting {
            at: self.pointer?,
            pressed,
            now,
            since: if browsing {
                now.checked_sub(TOOLTIP_WAIT).unwrap_or(now)
            } else {
                now
            },
        };
        rested(root, Frame::SURFACE, &resting, path, &mut self.rests)
    }

    pub(crate) fn rests(&self) -> bool {
        self.rests
    }

    pub(crate) fn has_active_presses(&self) -> bool {
        self.presses
            .iter()
            .any(|press| !matches!(press.held, Held::Lifted(_)))
            || self.pinching.is_some()
    }

    pub(crate) fn long_press_touch(&self) -> Option<Finger> {
        self.long_press_touch
            .filter(|&finger| self.is_pressed(finger) && !self.moved_away(finger))
    }

    pub(crate) fn clear_long_press_touch(&mut self) {
        self.long_press_touch = None;
    }

    pub(crate) fn is_pressed(&self, finger: Finger) -> bool {
        self.presses.iter().any(|press| press.by == finger)
    }

    pub(crate) fn moved_away(&self, finger: Finger) -> bool {
        self.presses.iter().any(|press| {
            press.by == finger
                && matches!(
                    press.held,
                    Held::Lifted(_) | Held::Scroll { .. } | Held::Gesture { dragging: true, .. }
                )
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "routes pointer, touch, and direct input events"
    )]
    #[expect(
        clippy::too_many_arguments,
        reason = "input dispatch state plus shared hit path"
    )]
    fn respond<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        input: &Input,
        at: Instant,
        now: Instant,
        told: &mut Vec<M>,
        lifts: &mut Vec<Lift<M>>,
        path: &mut Option<Vec<usize>>,
    ) -> Option<Instant> {
        self.direct_consumed = false;
        match *input {
            Input::Modifiers(keys) => {
                self.modifiers = keys;
            }
            Input::Moved { by, x, y } => {
                if self.pinch_moved(root, by, (x, y), told) {
                    return None;
                }
                if by == Finger::Pointer {
                    self.pointer = Some((x, y));
                    let keys = self.modifiers;
                    if self.direct_pointer_move(root, (x, y), keys) {
                        self.direct_consumed = true;
                        return None;
                    }
                    pointed_with(root, Frame::SURFACE, self.pointer, path, told);
                }
                for press in self.presses.iter_mut().filter(|press| press.by == by) {
                    press.at = (x, y);
                    match moved(root, press, at, now, told, &mut self.felt) {
                        Some(Away::Lift(lift)) => lifts.push(lift),
                        Some(Away::Window) => self.asks.push(WindowAsk::Move),
                        None => {}
                    }
                }
            }
            Input::Left => {
                self.direct_pointer_leave(root);
                // Held, the pointer leaves only as something else takes it,
                // as the compositor does for its drag, and the button will not
                // be heard letting go.
                let (lost, kept) = std::mem::take(&mut self.presses)
                    .into_iter()
                    .partition(|press| press.by == Finger::Pointer);
                self.presses = kept;
                let pace = self.motion_pace();
                for press in lost {
                    ended(root, &press, true, (at, now), pace, told, &mut self.felt);
                }
                self.pointer = None;
                self.notched = (0.0, 0.0);
                pointed(root, Frame::SURFACE, None, told);
                self.let_go_of_pages(root, at, now);
            }
            Input::ScrollEnded => {
                if let Some(pointer) = self.pointer {
                    self.direct_scroll_end(root, pointer);
                }
                self.let_go_of_pages(root, at, now);
            }
            Input::Down { by, x, y, keys } => {
                self.modifiers = keys;
                if by == Finger::Pointer
                    && self.direct_pointer_button(
                        root,
                        (x, y),
                        PointerButton::Primary,
                        true,
                        keys,
                        at,
                    )
                {
                    self.direct_consumed = true;
                    return None;
                }
                return self.put_down(root, by, (x, y), keys, (at, now), told);
            }
            Input::Up { by } => {
                let keys = self.modifiers;
                if by == Finger::Pointer
                    && self.direct_pointer_button(
                        root,
                        self.pointer.unwrap_or((0.0, 0.0)),
                        PointerButton::Primary,
                        false,
                        keys,
                        at,
                    )
                {
                    self.direct_consumed = true;
                    return None;
                }
                self.let_go(root, by, at, now, told);
            }
            Input::Secondary { x, y } => {
                let keys = self.modifiers;
                if self.direct_pointer_button(
                    root,
                    (x, y),
                    PointerButton::Secondary,
                    true,
                    keys,
                    at,
                ) {
                    self.direct_consumed = true;
                }
            }
            Input::SecondaryUp { x, y } => {
                let keys = self.modifiers;
                if self.direct_pointer_button(
                    root,
                    (x, y),
                    PointerButton::Secondary,
                    false,
                    keys,
                    at,
                ) {
                    self.direct_consumed = true;
                }
            }
            Input::Middle { x, y } => {
                let keys = self.modifiers;
                if self.direct_pointer_button(root, (x, y), PointerButton::Middle, true, keys, at) {
                    self.direct_consumed = true;
                }
            }
            Input::MiddleUp { x, y } => {
                let keys = self.modifiers;
                if self.direct_pointer_button(root, (x, y), PointerButton::Middle, false, keys, at)
                {
                    self.direct_consumed = true;
                }
            }
            Input::ExtraButton {
                button,
                pressed,
                x,
                y,
            } => {
                let keys = self.modifiers;
                if self.direct_pointer_button(root, (x, y), button, pressed, keys, at) {
                    self.direct_consumed = true;
                }
            }
            Input::Cancelled => {
                self.pinching = None;
                self.taking = None;
                self.carried_at = None;
                self.end_pinch(root, Phase::Cancelled, told);
                let (cancelled, kept) = std::mem::take(&mut self.presses)
                    .into_iter()
                    .partition(|press| press.by != Finger::Pointer);
                self.presses = kept;
                let pace = self.motion_pace();
                for press in cancelled {
                    ended(root, &press, true, (at, now), pace, told, &mut self.felt);
                }
            }
            Input::Pinched { scale } => {
                if let Some(pointer) = self.pointer {
                    self.pinched(root, scale, pointer, told);
                }
            }
            Input::PinchEnded => self.end_pinch(root, Phase::Up, told),
            Input::Scroll {
                dx,
                dy,
                notches,
                keys,
                source,
            } => {
                self.modifiers = keys;
                self.scroll(root, (dx, dy), notches, keys, source, (at, now), told);
            }
            Input::Key(ref keystroke) => {
                self.modifiers = keystroke.modifiers;
            }
            // The focus takes the keyboard, what input methods compose and
            // what is pasted; the views taking it, what is carried.
            Input::DragData(_)
            | Input::Focused(_)
            | Input::Typing(_)
            | Input::Composed { .. }
            | Input::Pasted(_) => {}
        }
        None
    }

    fn pinch_with<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        by: Finger,
        at: (f32, f32),
        (happened, now): (Instant, Instant),
        told: &mut Vec<M>,
    ) -> bool {
        if self.pinching.is_some() {
            return true;
        }
        let mut fingers = self
            .presses
            .iter()
            .filter(|press| press.by != Finger::Pointer);
        let (Some(other), None) = (fingers.next(), fingers.next()) else {
            return false;
        };
        let pinching = Pinching {
            fingers: [(other.by, other.at), (by, at)],
            apart: 0.0,
        };
        let apart = pinching.apart();
        let middle = pinching.middle();
        if apart < NEAR || (zoomed(root, middle).is_none() && pinch_taker(root, middle).is_none()) {
            return false;
        }
        let other = other.by;
        let (cancelled, kept) = std::mem::take(&mut self.presses)
            .into_iter()
            .partition(|press| press.by == other);
        self.presses = kept;
        let pace = self.motion_pace();
        for press in cancelled {
            ended(
                root,
                &press,
                true,
                (happened, now),
                pace,
                told,
                &mut self.felt,
            );
        }
        self.pinching = Some(Pinching { apart, ..pinching });
        self.pinch_steps = 0;
        true
    }

    fn pinch_moved<M>(
        &mut self,
        root: &Node<M>,
        by: Finger,
        at: (f32, f32),
        told: &mut Vec<M>,
    ) -> bool {
        let Some(pinching) = &mut self.pinching else {
            return false;
        };
        let Some(finger) = pinching.fingers.iter_mut().find(|(f, _)| *f == by) else {
            return false;
        };
        finger.1 = at;
        let (scale, middle) = (pinching.apart() / pinching.apart, pinching.middle());
        self.pinched(root, scale, middle, told);
        true
    }

    fn pinched<M>(&mut self, root: &Node<M>, scale: f32, at: (f32, f32), told: &mut Vec<M>) {
        if let Some(pinched) = pinch_taker(root, at) {
            let phase = if self.followed_pinch.is_some() {
                Phase::Moved
            } else {
                Phase::Down
            };
            let pinch = Pinch {
                phase,
                scale,
                x: at.0,
                y: at.1,
            };
            self.followed_pinch = Some(pinch);
            told.push(pinched(pinch));
            return;
        }
        let Some(zoomed) = zoomed(root, at) else {
            return;
        };
        let steps = (scale.max(f32::EPSILON).ln() / PINCH_STEP.ln()).trunc() as i32;
        if steps != self.pinch_steps {
            told.push(zoomed((steps - self.pinch_steps) as f32));
            self.pinch_steps = steps;
        }
    }

    fn put_down<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        by: Finger,
        (x, y): (f32, f32),
        keys: Modifiers,
        (at, now): (Instant, Instant),
        told: &mut Vec<M>,
    ) -> Option<Instant> {
        if by == Finger::Pointer {
            self.pointer = Some((x, y));
        }
        self.presses.retain(|press| press.by != by);
        if by != Finger::Pointer && self.pinch_with(root, by, (x, y), (at, now), told) {
            return None;
        }
        stop_glides(root, Frame::SURFACE, (x, y), now);
        let (target, held) = (by == Finger::Pointer)
            .then(|| take_thumb(root, (x, y)).or_else(|| band_under(root, (x, y))))
            .flatten()
            .or_else(|| reading_fingers(root, (x, y)).map(|target| (target, Held::Touch)))
            .or_else(|| gesture(root, by, (x, y), (at, now)))?;
        let mut press = Press {
            by,
            target,
            from: (x, y),
            at: (x, y),
            set_from: set_share(root, target),
            held,
            since: at,
            felt: None,
            keys,
        };
        if press.held == Held::Touch {
            touched(root, &press, Phase::Down, told);
            felt_touch(root, &mut press, Phase::Down, &mut self.felt);
        }
        let long = match press.held {
            Held::Gesture { long, .. } => long,
            _ => None,
        };
        self.presses.push(press);
        long
    }

    fn let_go<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        by: Finger,
        at: Instant,
        now: Instant,
        told: &mut Vec<M>,
    ) {
        if self
            .pinching
            .as_ref()
            .is_some_and(|pinching| pinching.has(by))
        {
            self.pinching = None;
            self.end_pinch(root, Phase::Up, told);
            return;
        }
        let Some(index) = self.presses.iter().position(|press| press.by == by) else {
            return;
        };
        let press = self.presses.remove(index);
        if let Held::Lifted(turned_down) = &press.held {
            turned_down.set(true);
        }
        self.ask_of_window(root, &press, now);
        self.double_tap(root, &press, at, told);
        self.double_click(root, &press, at, told);
        let pace = self.motion_pace();
        let pressed = ended(root, &press, false, (at, now), pace, told, &mut self.felt);
        self.pressed.add(pressed);
    }

    fn ask_of_window<M>(&mut self, root: &Node<M>, press: &Press, now: Instant) {
        let Held::Gesture {
            dragging: false,
            done: false,
            ..
        } = press.held
        else {
            return;
        };
        let Some((node, frame)) = find(root, press.target, Frame::SURFACE) else {
            return;
        };
        if !frame.covers(node, press.at) {
            return;
        }
        let Some(handlers) = node.handlers.get() else {
            return;
        };
        if let Some(control) = handlers.window {
            self.asks.push(WindowAsk::Control(control));
        } else if handlers.moves_window && !handlers.pressable() {
            let again = self.clicked.take().is_some_and(|(when, (x, y))| {
                now.saturating_duration_since(when) <= DOUBLE_CLICK
                    && f32::hypot(press.at.0 - x, press.at.1 - y) <= NEAR
            });
            if again {
                self.asks.push(WindowAsk::Control(WindowControl::Maximize));
            } else {
                self.clicked = Some((now, press.at));
            }
        }
    }

    fn double_tap<M: Clone>(
        &mut self,
        root: &Node<M>,
        press: &Press,
        at: Instant,
        told: &mut Vec<M>,
    ) {
        let last = self.tapped.take();
        let alone = self.presses.iter().all(|other| other.by == Finger::Pointer);
        let tap = matches!(press.by, Finger::Touch(_))
            && alone
            && matches!(
                press.held,
                Held::Gesture {
                    dragging: false,
                    done: false,
                    ..
                }
            )
            && f32::hypot(press.at.0 - press.from.0, press.at.1 - press.from.1) <= NEAR
            && at.saturating_duration_since(press.since) < LONG_PRESS;
        let Some(tapped) = find(root, press.target, Frame::SURFACE)
            .filter(|(node, frame)| tap && frame.covers(node, press.at))
            .and_then(|(node, _)| node.handlers.get()?.double_tap.as_ref())
        else {
            return;
        };
        let again = last.is_some_and(|(target, lifted, (x, y))| {
            target == press.target
                && press
                    .since
                    .checked_duration_since(lifted)
                    .is_some_and(|between| between <= DOUBLE_CLICK)
                && f32::hypot(press.at.0 - x, press.at.1 - y) <= DOUBLE_TAP_REACH
        });
        if again {
            told.push(tapped.clone());
        } else {
            self.tapped = Some((press.target, at, press.at));
        }
    }

    fn double_click<M: Clone>(
        &mut self,
        root: &Node<M>,
        press: &Press,
        at: Instant,
        told: &mut Vec<M>,
    ) {
        if press.by != Finger::Pointer {
            return;
        }
        let last = self.double_clicked.take();
        let click = matches!(
            press.held,
            Held::Gesture {
                dragging: false,
                done: false,
                ..
            }
        ) && f32::hypot(press.at.0 - press.from.0, press.at.1 - press.from.1) <= NEAR;
        let Some(clicked) = find(root, press.target, Frame::SURFACE)
            .filter(|(node, frame)| click && frame.covers(node, press.at))
            .and_then(|(node, _)| node.handlers.get()?.double_click.as_ref())
        else {
            return;
        };
        let again = last.is_some_and(|(target, lifted, (x, y))| {
            target == press.target
                && press
                    .since
                    .checked_duration_since(lifted)
                    .is_some_and(|between| between <= DOUBLE_CLICK)
                && f32::hypot(press.at.0 - x, press.at.1 - y) <= NEAR
        });
        if again {
            told.push(clicked.clone());
        } else {
            self.double_clicked = Some((press.target, at, press.at));
        }
    }

    pub(crate) fn secondary_on_window<M>(&mut self, root: &Node<M>, at: (f32, f32)) {
        let handle = deepest(root, Frame::SURFACE, at, &|node| {
            node.handlers.get().is_some_and(|h| {
                h.moves_window || h.secondary.is_some() || h.context_menu.is_some()
            })
        })
        .and_then(|id| find(root, id, Frame::SURFACE));
        if handle.is_some_and(|(node, _)| {
            node.handlers
                .get()
                .is_none_or(|h| h.secondary.is_none() && h.context_menu.is_none())
        }) {
            self.asks.push(WindowAsk::Menu(at.0, at.1));
        }
    }

    pub(crate) fn carried<M>(
        &mut self,
        root: &Node<M>,
        carry: &Carry,
        now: Instant,
        told: &mut Vec<M>,
    ) -> Taken {
        let resting = match carry.phase {
            DropPhase::Over => deepest(root, Frame::SURFACE, (carry.x, carry.y), &|node| {
                node.handlers
                    .get()
                    .is_some_and(|h| h.spring_loaded.is_some())
            }),
            DropPhase::Left | DropPhase::Dropped(_) => None,
        };
        let edged = match carry.phase {
            DropPhase::Over => scroll_at_edge(root, Frame::SURFACE, (carry.x, carry.y)),
            DropPhase::Left | DropPhase::Dropped(_) => None,
        };
        let since = self
            .edging
            .take()
            .filter(|edging| edged.is_some_and(|(scroll, _)| scroll == edging.scroll))
            .and_then(|edging| edging.since);
        self.edging = edged.map(|(scroll, _)| Edging {
            scroll,
            carry: carry.clone(),
            since,
        });
        self.springing = resting.map(|view| match self.springing.take() {
            Some(springing) if springing.view == view => Springing {
                carried: carry.carried.clone(),
                ..springing
            },
            _ => Springing {
                view,
                opens: Some(now + SPRING_LOADING),
                carried: carry.carried.clone(),
            },
        });
        let under = deepest(root, Frame::SURFACE, (carry.x, carry.y), &|node| {
            node.handlers.get().is_some_and(|h| h.carried.is_some())
        });
        let tell = |id: NodeId, phase: DropPhase| {
            let (node, frame) = find(root, id, Frame::SURFACE)?;
            let [x, y, width, height] = drawn_over(node, frame);
            node.handlers
                .get()
                .and_then(|h| h.carried.as_ref())
                .and_then(|carried| {
                    carried(DropEvent {
                        carried: carry.carried.clone(),
                        phase,
                        action: carry.action,
                        x: carry.x,
                        y: carry.y,
                        place: Placed {
                            x,
                            y,
                            width,
                            height,
                        },
                    })
                })
        };
        let taking = self.taking.take();
        let stays = taking.filter(|&taking| Some(taking) == under);
        let left = match carry.phase {
            DropPhase::Over | DropPhase::Dropped(_) => taking.filter(|_| stays.is_none()),
            DropPhase::Left => taking,
        };
        if let Some(left) = left {
            told.extend(tell(left, DropPhase::Left));
        }
        match &carry.phase {
            DropPhase::Over => {
                let taken = under.and_then(|id| tell(id, DropPhase::Over).map(|told| (id, told)));
                self.taking = taken.as_ref().map(|(id, _)| *id);
                self.carried_at = self.taking.map(|_| (carry.x, carry.y));
                told.extend(taken.map(|(_, taken)| taken));
            }
            // Only where it was taken.
            DropPhase::Dropped(text) => {
                self.carried_at = None;
                told.extend(stays.and_then(|id| tell(id, DropPhase::Dropped(text.clone()))));
            }
            DropPhase::Left => {
                self.carried_at = None;
            }
        }
        Taken {
            taken: self.taking.is_some(),
            prefers: self
                .taking
                .and_then(|id| find(root, id, Frame::SURFACE))
                .and_then(|(node, _)| node.handlers.get()?.drop_action),
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "scroll event dispatch takes coordinates, source, modifiers, and timestamps"
    )]
    fn scroll<M>(
        &mut self,
        root: &mut Node<M>,
        (dx, dy): (f32, f32),
        notches: bool,
        keys: Modifiers,
        source: ScrollSource,
        (at, now): (Instant, Instant),
        told: &mut Vec<M>,
    ) {
        let Some(pointer) = self.pointer else {
            return;
        };
        if let Some(target) = deepest(root, Frame::SURFACE, pointer, &|node| {
            node.handlers
                .get()
                .and_then(|h| h.direct.as_deref())
                .and_then(|d| d.scroll.as_ref())
                .is_some()
        }) && let Some((node, frame)) = find(root, target, Frame::SURFACE)
            && let Some(direct) = node
                .handlers
                .get()
                .and_then(|h| h.direct.as_deref())
                .and_then(|d| d.scroll.as_ref())
        {
            let (lx, ly) = frame.local(pointer).unwrap_or(pointer);
            if direct(ScrollDelta {
                dx,
                dy,
                notches,
                keys,
                x: lx,
                y: ly,
                source,
            }) {
                return;
            }
        }
        if let Some(scrolled) = scroll_taker(root, pointer) {
            told.push(scrolled(ScrollDelta {
                dx,
                dy,
                notches,
                keys,
                x: pointer.0,
                y: pointer.1,
                source,
            }));
            return;
        }
        if keys.control
            && let Some(zoomed) = zoomed(root, pointer)
        {
            let (_, dy) = self.whole_notches((dx, dy), notches);
            if dy != 0.0 {
                told.push(zoomed(-dy));
            }
            return;
        }
        if let Some(turned) = turned(root, pointer) {
            let (dx, dy) = self.whole_notches((dx, dy), notches);
            if dx != 0.0 || dy != 0.0 {
                told.push(turned(dx, dy));
            }
            return;
        }
        // Shift turns a wheel turning up and down into one turning across.
        let (dx, dy, across) = if keys.shift && dx == 0.0 {
            (dy, 0.0, true)
        } else {
            (dx, dy, false)
        };
        if notches {
            self.let_go_of_pages(root, at, now);
        }
        let paged = wheel(
            root,
            pointer,
            (dx, dy),
            notches,
            across,
            now,
            self.motion_pace(),
        );
        self.track_wheeled_pages(root, paged, at, now);
    }

    fn track_wheeled_pages<M>(
        &mut self,
        root: &mut Node<M>,
        paged: Option<(NodeId, f32)>,
        at: Instant,
        now: Instant,
    ) {
        let Some((id, offset)) = paged else {
            self.let_go_of_pages(root, at, now);
            return;
        };
        if self
            .wheeled
            .as_ref()
            .is_some_and(|(previous, _)| *previous != id)
        {
            self.let_go_of_pages(root, at, now);
        }
        let (_, recent) = self.wheeled.get_or_insert_with(|| (id, Vec::new()));
        recent.retain(|(when, _)| at.saturating_duration_since(*when) <= RECENT);
        // As a finger moving the other way.
        recent.push((at, -offset));
    }

    fn end_pinch<M>(&mut self, root: &Node<M>, phase: Phase, told: &mut Vec<M>) {
        self.pinch_steps = 0;
        if let Some(last) = self.followed_pinch.take()
            && let Some(pinched) = pinch_taker(root, (last.x, last.y))
        {
            told.push(pinched(Pinch { phase, ..last }));
        }
    }

    fn whole_notches(&mut self, (dx, dy): (f32, f32), notches: bool) -> (f32, f32) {
        if notches {
            return (dx, dy);
        }
        self.notched.0 += dx / NOTCH;
        self.notched.1 += dy / NOTCH;
        let whole = (self.notched.0.trunc(), self.notched.1.trunc());
        self.notched = (self.notched.0 - whole.0, self.notched.1 - whole.1);
        whole
    }

    fn let_go_of_pages<M>(&mut self, root: &mut Node<M>, at: Instant, now: Instant) {
        if let Some((id, recent)) = self.wheeled.take() {
            rest(root, id, speed(&recent, at), now, self.motion_pace());
        }
    }

    fn direct_pointer_target<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
        deepest(root, Frame::SURFACE, at, &|node| {
            node.handlers
                .get()
                .and_then(|h| h.direct.as_deref())
                .and_then(|d| d.pointer.as_ref())
                .is_some()
        })
    }

    fn send_direct_pointer<M>(
        root: &Node<M>,
        target: NodeId,
        at: (f32, f32),
        make: impl FnOnce(f32, f32) -> PointerEvent,
    ) -> bool {
        let Some((node, frame)) = find(root, target, Frame::SURFACE) else {
            return false;
        };
        let Some(handler) = node
            .handlers
            .get()
            .and_then(|h| h.direct.as_deref())
            .and_then(|d| d.pointer.as_ref())
        else {
            return false;
        };
        let (lx, ly) = frame.local(at).unwrap_or(at);
        handler(make(lx, ly))
    }

    fn direct_pointer_move<M>(
        &mut self,
        root: &Node<M>,
        at: (f32, f32),
        modifiers: Modifiers,
    ) -> bool {
        if !root.holds.direct_pointer
            && self.direct_capture.is_none()
            && self.direct_hover.is_none()
        {
            return false;
        }
        if let Some((cap, _)) = self.direct_capture {
            return Self::send_direct_pointer(root, cap, at, |x, y| PointerEvent::Motion {
                x,
                y,
                modifiers,
            });
        }
        let hit = Self::direct_pointer_target(root, at);
        if hit != self.direct_hover {
            if let Some(old) = self.direct_hover.take() {
                let _ = Self::send_direct_pointer(root, old, at, |_, _| PointerEvent::Leave);
            }
            if let Some(new) = hit {
                self.direct_hover = Some(new);
                return Self::send_direct_pointer(root, new, at, |x, y| PointerEvent::Enter {
                    x,
                    y,
                    modifiers,
                });
            }
            return false;
        }
        if let Some(cur) = self.direct_hover {
            return Self::send_direct_pointer(root, cur, at, |x, y| PointerEvent::Motion {
                x,
                y,
                modifiers,
            });
        }
        false
    }

    fn direct_pointer_leave<M>(&mut self, root: &Node<M>) {
        if let Some((cap, _)) = self.direct_capture.take() {
            let _ = Self::send_direct_pointer(root, cap, (0.0, 0.0), |_, _| PointerEvent::Leave);
        }
        if let Some(old) = self.direct_hover.take() {
            let _ = Self::send_direct_pointer(root, old, (0.0, 0.0), |_, _| PointerEvent::Leave);
        }
    }

    fn direct_pointer_button<M>(
        &mut self,
        root: &Node<M>,
        at: (f32, f32),
        button: PointerButton,
        pressed: bool,
        modifiers: Modifiers,
        now: Instant,
    ) -> bool {
        let bit: u8 = match button {
            PointerButton::Primary => 1 << 0,
            PointerButton::Secondary => 1 << 1,
            PointerButton::Middle => 1 << 2,
            PointerButton::Back => 1 << 3,
            PointerButton::Forward => 1 << 4,
            PointerButton::Extra(_) => 1 << 5,
        };
        if pressed {
            self.pointer = Some(at);
            let target = self
                .direct_capture
                .map(|(id, _)| id)
                .or_else(|| Self::direct_pointer_target(root, at));
            let Some(target) = target else {
                return false;
            };
            let clicks = match self.direct_click {
                Some((prev_id, prev_btn, prev_clicks, prev_at, prev_pos))
                    if prev_id == target
                        && prev_btn == button
                        && now.saturating_duration_since(prev_at) <= DOUBLE_CLICK
                        && f32::hypot(at.0 - prev_pos.0, at.1 - prev_pos.1) <= NEAR =>
                {
                    (prev_clicks % 3) + 1
                }
                _ => 1,
            };
            self.direct_click = Some((target, button, clicks, now, at));
            let consumed = Self::send_direct_pointer(root, target, at, |x, y| PointerEvent::Down {
                x,
                y,
                button,
                clicks,
                modifiers,
            });
            if consumed {
                let mask = self.direct_capture.map_or(0, |(_, m)| m) | bit;
                self.direct_capture = Some((target, mask));
            }
            consumed
        } else if let Some((cap, mask)) = self.direct_capture {
            let consumed = Self::send_direct_pointer(root, cap, at, |x, y| PointerEvent::Up {
                x,
                y,
                button,
                modifiers,
            });
            let next = mask & !bit;
            self.direct_capture = (next != 0).then_some((cap, next));
            consumed
        } else {
            false
        }
    }

    fn direct_scroll_end<M>(&self, root: &Node<M>, pointer: (f32, f32)) {
        let Some(target) = deepest(root, Frame::SURFACE, pointer, &|node| {
            node.handlers
                .get()
                .and_then(|h| h.direct.as_deref())
                .and_then(|d| d.scroll_end.as_ref())
                .is_some()
        }) else {
            return;
        };
        let _ = self;
        if let Some((node, _)) = find(root, target, Frame::SURFACE)
            && let Some(ended) = node
                .handlers
                .get()
                .and_then(|h| h.direct.as_deref())
                .and_then(|d| d.scroll_end.as_ref())
        {
            ended();
        }
    }

    pub(crate) fn tick<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        now: Instant,
        told: &mut Vec<M>,
    ) -> Option<Instant> {
        for press in &mut self.presses {
            let Held::Gesture {
                done,
                long,
                held_long,
                ..
            } = &mut press.held
            else {
                continue;
            };
            if long.is_some_and(|long| long <= now) {
                *long = None;
                *held_long = true;
                let held = holder(root, press.target)
                    .and_then(|holder| find(root, holder, Frame::SURFACE))
                    .and_then(|(node, _)| {
                        let pointer = press.by == Finger::Pointer;
                        let handlers = node.handlers.get()?;
                        let long_press = handlers.long_press.as_ref()?;
                        (!pointer || !handlers.held_by_fingers)
                            .then(|| super::Secondary::Tell(long_press.clone()))
                    })
                    .or_else(|| {
                        let (x, y) = press.at;
                        (press.by != Finger::Pointer)
                            .then(|| finger_menu(root, x, y))
                            .flatten()
                    });
                if let Some(held) = held {
                    *done = true;
                    if matches!(press.by, Finger::Touch(_)) {
                        self.long_press_touch = Some(press.by);
                    }
                    match held {
                        super::Secondary::Tell(message) => told.push(message),
                        super::Secondary::Menu(id, local) => {
                            self.pressed.context_menus.push(ContextMenuOpen {
                                id,
                                local,
                                keyed: false,
                                touch: matches!(press.by, Finger::Touch(_)).then_some(press.by),
                            });
                        }
                    }
                    self.felt.push(Haptic::Press);
                }
            }
        }
        let banding: Vec<Instant> = self
            .presses
            .iter_mut()
            .filter_map(|press| {
                band_at_edge(root, press, now, told)
                    .or_else(|| drag_at_edge(root, press, now, told))
            })
            .collect();
        let edging = self.carried_at_edge(root, now, told);
        if let Some(springing) = &mut self.springing
            && springing.opens.is_some_and(|opens| opens <= now)
        {
            springing.opens = None;
            if let Some((node, _)) = find(root, springing.view, Frame::SURFACE)
                && let Some(rested) = node.handlers.get().and_then(|h| h.spring_loaded.as_ref())
            {
                told.extend(rested(&springing.carried));
            }
        }
        self.presses
            .iter()
            .filter_map(|press| match press.held {
                Held::Gesture { long, .. } => long,
                _ => None,
            })
            .chain(self.rests.then(|| rested_long(root, now)).flatten())
            .chain(
                self.springing
                    .as_ref()
                    .and_then(|springing| springing.opens),
            )
            .chain(self.bars(root, now))
            .chain(banding)
            .chain(edging)
            .min()
    }

    /// Scrolls the view what a drag carries rests near an end of on, as
    /// far as the time since it last did at `now` takes it, and tells the
    /// views under it again, as what is under it moved: when to again,
    /// none once nothing is left to scroll that way.
    fn carried_at_edge<M>(
        &mut self,
        root: &mut Node<M>,
        now: Instant,
        told: &mut Vec<M>,
    ) -> Option<Instant> {
        let edging = self.edging.as_mut()?;
        let at = (edging.carry.x, edging.carry.y);
        let depth = find(root, edging.scroll, Frame::SURFACE)
            .and_then(|(node, frame)| edge_in(node, frame, at));
        let Some(depth) = depth else {
            self.edging = None;
            return None;
        };
        let since = edging.since.replace(now).unwrap_or(now);
        let carry = edging.carry.clone();
        if let Some(scrolled) = scrolled(root, edging.scroll) {
            scroll_on(scrolled, depth, since, now);
        }
        self.carried(root, &carry, now, told);
        Some(now + EDGE_TICK)
    }

    fn bars<M>(&self, root: &mut Node<M>, now: Instant) -> Option<Instant> {
        let over = self
            .pointer
            .and_then(|pointer| bar_at(root, pointer, false));
        rest_bars(root, over, now)
    }

    pub(crate) fn mark<M>(&self, root: &mut Node<M>) {
        let taking = self.taking.zip(self.carried_at);
        mark(
            root,
            Frame::SURFACE,
            self.pointer,
            &self.presses,
            false,
            taking,
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Taken {
    pub(crate) taken: bool,
    pub(crate) prefers: Option<DropAction>,
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::{
        WidgetLayout,
        draw::drawn,
        tree::{Paged, Shown},
        view::{Axis, View, carousel, empty},
    };

    fn page_state(node: &Node<()>) -> Paged {
        let Shown::Scroll(scrolled) = &node.shown else {
            panic!("expected paged scroll node");
        };
        scrolled.paged.expect("expected paged scroll state")
    }

    fn send(fingers: &mut Fingers, root: &mut Node<()>, input: &Input, at: Instant) {
        let mut told = Vec::new();
        let mut lifts = Vec::new();
        let _ = fingers.take(root, input, at, at, &mut told, &mut lifts);
    }

    #[test]
    fn switching_smooth_wheel_between_paged_containers_settles_previous_and_tracks_next() {
        let view: View<()> = crate::column![
            carousel(Axis::Across, (0..3).map(|_| empty())).min_size(200.0, 100.0),
            carousel(Axis::Across, (0..3).map(|_| empty())).min_size(200.0, 100.0),
        ]
        .into();
        let mut root = drawn(view, 200.0, 200.0);
        let mut fingers = Fingers::default();
        let mut now = Instant::now();

        let smooth = |dx: f32| Input::Scroll {
            dx,
            dy: 0.0,
            notches: false,
            keys: Modifiers::default(),
            source: ScrollSource::Finger,
        };

        // Slowly nudge container A without ending the scroll.
        send(
            &mut fingers,
            &mut root,
            &Input::Moved {
                by: Finger::Pointer,
                x: 100.0,
                y: 50.0,
            },
            now,
        );
        send(&mut fingers, &mut root, &smooth(20.0), now);
        now += Duration::from_millis(50);
        send(&mut fingers, &mut root, &smooth(1.0), now);
        assert!(page_state(&root.children[0]).held);

        // Move directly onto container B without ScrollEnded and fling B forward.
        now += Duration::from_millis(10);
        send(
            &mut fingers,
            &mut root,
            &Input::Moved {
                by: Finger::Pointer,
                x: 100.0,
                y: 150.0,
            },
            now,
        );
        send(&mut fingers, &mut root, &smooth(40.0), now);
        now += Duration::from_millis(10);
        send(&mut fingers, &mut root, &smooth(50.0), now);

        let first_mid = page_state(&root.children[0]);
        assert!(
            !first_mid.held,
            "switching wheel target must settle previous paged container"
        );
        assert_eq!(first_mid.page, 0);

        send(&mut fingers, &mut root, &Input::ScrollEnded, now);

        let first = page_state(&root.children[0]);
        let second = page_state(&root.children[1]);
        assert!(!first.held);
        assert_eq!(
            first.page, 0,
            "container A must not snap forward using container B's velocity"
        );
        assert!(
            !second.held,
            "ScrollEnded must release container B instead of leaving it held"
        );
        assert_eq!(
            second.page, 1,
            "container B must snap to page 1 from its own velocity"
        );
    }
}

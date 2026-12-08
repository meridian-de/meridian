//! Direct pointer and scroll-end handlers that consume input without emitting component messages.

use std::time::Instant;

use meridian_canvas::NodeId;

use super::{
    DOUBLE_CLICK, Fingers, Frame, NEAR,
    hit::{deepest, find},
};
use crate::{
    tree::Node,
    view::{Modifiers, PointerButton, PointerEvent},
};

impl Fingers {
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

    pub(super) fn direct_pointer_move<M>(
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

    pub(super) fn direct_pointer_leave<M>(&mut self, root: &Node<M>) {
        if let Some((cap, _)) = self.direct_capture.take() {
            let _ = Self::send_direct_pointer(root, cap, (0.0, 0.0), |_, _| PointerEvent::Leave);
        }
        if let Some(old) = self.direct_hover.take() {
            let _ = Self::send_direct_pointer(root, old, (0.0, 0.0), |_, _| PointerEvent::Leave);
        }
    }

    pub(super) fn direct_pointer_button<M>(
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

    pub(super) fn respond_direct_button<M>(
        &mut self,
        root: &Node<M>,
        at: (f32, f32),
        button: PointerButton,
        pressed: bool,
        happened: Instant,
    ) {
        let keys = self.modifiers;
        if self.direct_pointer_button(root, at, button, pressed, keys, happened) {
            self.direct_consumed = true;
        }
    }

    pub(super) fn direct_scroll_end<M>(&self, root: &Node<M>, pointer: (f32, f32)) {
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
}

//! What a surface last drew, its laid-out views and what they take.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// Delay before hovering a submenu trigger row opens its cascading popup.
const SUBMENU_OPEN_DELAY: Duration = Duration::from_millis(120);
/// Grace window keeping a submenu open while the pointer moves diagonally
/// toward it across adjacent parent rows.
const SUBMENU_CLOSE_DELAY: Duration = Duration::from_millis(260);
/// Vertical forgiveness margin around a child submenu's facing edge for the
/// safe-triangle hover corridor.
const SAFE_TRIANGLE_PAD: f32 = 8.0;

use meridian_canvas::{Animation, Channel, Curve, Edit, NodeId};
use meridian_motion::Spring;
use meridian_style::Style;
use meridian_text::Typesetter;
use wayland_client::Proxy;

use super::{ClosingPopup, Drawn, Heard, KeysHeld, On, Popup, describe::placement};
use crate::{
    controls,
    display::Display,
    draw::{Drawing, Fade},
    focus,
    focus::Clip,
    input,
    input::Frame,
    picture,
    seat::Input,
    surface::{Bounds, Parent, Placement, PopupSurface, Room, Showing},
    tree::{Node, Place, Popover, Rest},
    view::{Finger, Keysym, Placed},
};

impl Drawn {
    pub(super) fn set_pace(&mut self, pace: f64) {
        self.fingers.set_pace(pace);
        for popup in &mut self.popups {
            popup.drawn.set_pace(pace);
        }
    }

    pub(super) fn has_active_presses(&self) -> bool {
        self.fingers.has_active_presses()
            || self
                .popups
                .iter()
                .any(|popup| popup.drawn.has_active_presses())
    }

    fn dismiss_matching<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        told: &mut Vec<M>,
        matches: impl Fn(&Popup) -> bool,
    ) -> Vec<NodeId> {
        let mut anchors = Vec::new();
        let mut owned = Vec::new();
        for popup in self
            .popups
            .iter_mut()
            .filter(|popup| !popup.dismissed && matches(popup))
        {
            let Some(popover) = popover(root, popup.anchor) else {
                continue;
            };
            if popover.options.owned {
                owned.push(popup.anchor);
            } else if let Some(dismissed) = popover.options.dismissed.clone() {
                popup.dismissed = true;
                told.push(dismissed);
                anchors.push(popup.anchor);
            }
        }
        for anchor in owned {
            if self.close(root, anchor, told) {
                anchors.push(anchor);
            }
        }
        anchors
    }

    fn dismiss_ungrabbed<M: Clone>(&mut self, root: &mut Node<M>, told: &mut Vec<M>) {
        self.dismiss_matching(root, told, |popup| !popup.grabs && popup.interactive);
    }

    fn sync_deferred_popups<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        input: &Input,
        starting_drag: bool,
        told: &mut Vec<M>,
    ) {
        let cancelled = matches!(input, Input::Cancelled);
        let mut teardown = Vec::new();
        for popup in &self.popups {
            let Some(finger) = popup.deferred_touch else {
                continue;
            };
            if starting_drag || cancelled || self.fingers.moved_away(finger) {
                teardown.push(popup.anchor);
            }
        }
        for anchor in teardown {
            if let Some(popover) = popover(root, anchor) {
                if popover.options.owned {
                    root.close_popover_at(anchor, told);
                } else if let Some(dismissed) = popover.options.dismissed.clone() {
                    told.push(dismissed);
                }
            }
            if let Some(at) = self.popups.iter().position(|popup| popup.anchor == anchor) {
                drop(self.popups.remove(at));
            }
        }
        if let Input::Up { by } = *input {
            for popup in &mut self.popups {
                if popup.deferred_touch == Some(by) && !self.fingers.is_pressed(by) {
                    popup.deferred_touch = None;
                    popup.interactive = true;
                    popup.surface.register_menu();
                }
            }
        }
    }

    fn dismiss<M: Clone>(&mut self, root: &mut Node<M>, told: &mut Vec<M>) -> Vec<NodeId> {
        self.dismiss_matching(root, told, |_| true)
    }

    fn retire_popup(&mut self, mut popup: Popup) {
        popup.surface.unregister_menu();
        // Grabbing xdg_popups hold a Wayland seat grab until destroyed; keeping
        // one alive while fading swallows parent input and breaks grab stacking
        // when another menu opens. Only passive popups fade out client-side.
        if popup.own_drawn
            && !popup.grabs
            && !popup.surface.closed()
            && let Some(root) = popup.drawn.root
        {
            let mut children = std::mem::take(&mut popup.drawn.closing_popups);
            for child in std::mem::take(&mut popup.drawn.popups) {
                popup.drawn.retire_popup(child);
            }
            children.append(&mut popup.drawn.closing_popups);
            let cookie = popup.drawn.ids.cookie();
            if let Some((around, size, false)) = popup.shaped {
                popup.surface.shape(around, size, true);
            }
            let response = Spring::QUICK.response as f32;
            popup.surface.edit(&[Edit::Animate(Animation {
                node: root,
                channel: Channel::Opacity,
                target: [0.0; 4],
                velocity: None,
                curve: Curve::Spring { response },
                cookie,
            })]);
            self.closing_popups.push(ClosingPopup {
                cookie,
                _children: children,
                surface: popup.surface,
            });
        }
    }

    pub(super) fn close<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        anchor: NodeId,
        told: &mut Vec<M>,
    ) -> bool {
        if !root.close_popover_at(anchor, told) {
            return false;
        }
        if let Some(at) = self.popups.iter().position(|popup| popup.anchor == anchor) {
            let popup = self.popups.remove(at);
            self.retire_popup(popup);
        }
        true
    }

    fn open_pressed<M: Clone>(&mut self, root: &mut Node<M>, touch: bool) -> bool {
        let mut any = false;
        crate::density::with_touch(touch, || {
            for id in std::mem::take(&mut self.fingers.pressed.opened) {
                any |= root.open_popover(id, false);
            }
            for id in std::mem::take(&mut self.focus.pressed.opened) {
                any |= root.open_popover(id, true);
            }
        });
        for (id, page) in std::mem::take(&mut self.fingers.pressed.switches)
            .into_iter()
            .chain(std::mem::take(&mut self.focus.pressed.switches))
        {
            any |= root.switch_stack(id, page);
        }
        for id in std::mem::take(&mut self.fingers.pressed.toggles_reveal)
            .into_iter()
            .chain(std::mem::take(&mut self.focus.pressed.toggles_reveal))
        {
            any |= root.toggle_reveal(id);
        }
        for id in std::mem::take(&mut self.fingers.pressed.toggles_expand)
            .into_iter()
            .chain(std::mem::take(&mut self.focus.pressed.toggles_expand))
        {
            any |= root.toggle_expand(id);
        }
        for menu in std::mem::take(&mut self.fingers.pressed.context_menus)
            .into_iter()
            .chain(std::mem::take(&mut self.focus.pressed.context_menus))
        {
            any |= root.open_context_menu(menu, touch);
        }
        any
    }

    fn route<M: Clone>(
        &mut self,
        (input, at): (&Input, Instant),
        root: &mut Node<M>,
        heard: &mut Heard<'_, M>,
    ) {
        if let Some(touch) = crate::density::used_by_touch(input) {
            *heard.used_by_touch = Some(touch);
        }
        let typesetter = &mut *heard.typesetter;
        match input {
            Input::Focused(on) => {
                self.focus.keyboard(*on);
                if !*on {
                    self.dismiss_ungrabbed(root, heard.told);
                }
            }
            Input::Key(keystroke) => {
                let clip = self.focus.key(root, keystroke, typesetter, heard.told);
                if let Some(Clip::Paste(id)) = clip {
                    self.pasting = Some(id);
                }
                heard.clips.extend(clip);
            }
            Input::Pasted(pasted) => {
                if let Some(id) = self.pasting.take() {
                    self.focus.paste(root, id, pasted, heard.told);
                }
            }
            Input::Typing(object) => {
                self.text_input.entered(root, object.clone(), typesetter);
            }
            Input::Composed { composed, current } => {
                if !self
                    .text_input
                    .deliver_custom(root, &self.focus, composed.clone(), *current)
                {
                    self.text_input.composed(*current);
                    self.focus.compose(root, composed.clone(), heard.told);
                }
            }
            &Input::Down { by, x, y, keys } => {
                if self.focus.pressed(
                    root,
                    (x, y),
                    by == Finger::Pointer,
                    keys.shift,
                    at,
                    typesetter,
                ) {
                    self.text_input.pressed();
                }
            }
            &Input::Moved {
                by: Finger::Pointer,
                x,
                y,
            } => self.focus.pointed(root, (x, y), typesetter),
            Input::Up { by } => {
                self.closed_by_press = false;
                if *by == Finger::Pointer {
                    self.focus.let_go();
                }
            }
            Input::Cancelled => {
                self.closed_by_press = false;
            }
            Input::Left => self.focus.let_go(),
            Input::DragData(carry) => {
                *heard.taking = Some(self.fingers.carried(root, carry, heard.now, heard.told));
            }
            _ => {}
        }
    }

    fn open_secondary<M: Clone>(&mut self, root: &Node<M>, (x, y): (f32, f32), told: &mut Vec<M>) {
        match input::secondary(root, x, y) {
            Some(input::Secondary::Tell(message)) => told.push(message),
            Some(input::Secondary::Menu(id, local)) => {
                self.fingers
                    .pressed
                    .context_menus
                    .push(input::ContextMenuOpen {
                        id,
                        local,
                        keyed: false,
                        touch: None,
                    });
            }
            None => {}
        }
    }

    fn route_pointer_buttons<M: Clone>(
        &mut self,
        input: &Input,
        root: &mut Node<M>,
        heard: &mut Heard<'_, M>,
    ) {
        if self.fingers.direct_consumed {
            return;
        }
        match *input {
            Input::Secondary { x, y } => {
                self.open_secondary(root, (x, y), heard.told);
                self.fingers.secondary_on_window(root, (x, y));
            }
            // The secondary button closing a menu opens the one under
            // it, as it would have with none open.
            Input::SecondaryUp { x, y } => {
                if std::mem::take(&mut self.closed_by_press) {
                    self.open_secondary(root, (x, y), heard.told);
                }
            }
            Input::Middle { x, y } => {
                heard.told.extend(input::middle(root, (x, y)));
            }
            _ => {}
        }
    }

    fn menu_bar<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        input: &Input,
        told: &mut Vec<M>,
    ) -> Option<Vec<NodeId>> {
        if self.popups.is_empty() {
            return Some(Vec::new());
        }
        // A press beside a menu open from the surface closes it, and
        // does nothing else.
        let pressed = matches!(
            input,
            Input::Down { .. } | Input::Secondary { .. } | Input::Middle { .. }
        );
        let open: Vec<NodeId> = self
            .popups
            .iter()
            .filter(|popup| !popup.dismissed)
            .map(|popup| popup.anchor)
            .collect();
        let all_submenus = !open.is_empty()
            && open
                .iter()
                .all(|&anchor| popover(root, anchor).is_some_and(|p| p.options.submenu));
        // The press that follows the pointer onto a view whose menu it
        // opened, as a click there, leaves that menu open.
        let hovered = if pressed {
            self.hovered_open.take()
        } else {
            None
        };
        if let Input::Down { x, y, .. } = input
            && let Some(hit) = input::drawn_as(root, (*x, *y))
            && open.contains(&hit)
            && (hovered == Some(hit) || all_submenus)
        {
            return None;
        }
        let closed = if pressed {
            self.dismiss(root, told)
        } else {
            Vec::new()
        };
        // Clicking another item on a parent menu while a cascading submenu is
        // open closes the submenu and immediately activates that item.
        if pressed && all_submenus {
            return Some(Vec::new());
        }
        // As on a menu bar, the pointer coming onto another view that
        // opens a menu while one is open goes on to that one's.
        if let Input::Moved {
            by: Finger::Pointer,
            x,
            y,
        } = *input
            && !open.is_empty()
            && let Some((drawn_as, next)) = input::other_menu(root, (x, y), &open)
        {
            self.dismiss(root, told);
            told.push(next);
            self.hovered_open = drawn_as;
        }
        Some(closed)
    }

    fn keys_to_menu(&self, inputs: Vec<(Input, Instant)>) -> Vec<(Input, Instant)> {
        let Some(menu) = self
            .popups
            .iter()
            .rev()
            .find(|popup| popup.interactive && !popup.dismissed && !popup.surface.closed())
        else {
            return inputs;
        };
        let (keys, rest): (Vec<_>, Vec<_>) = inputs
            .into_iter()
            .partition(|(input, _)| matches!(input, Input::Key(_)));
        let mut handed = Vec::new();
        if self.focus.has_keyboard() && !menu.drawn.focus.has_keyboard() {
            handed.push((Input::Focused(true), Instant::now()));
        }
        handed.extend(keys);
        if !handed.is_empty() {
            menu.surface.put_back(handed);
        }
        rest
    }

    pub(super) fn take<M: Clone>(
        &mut self,
        surface: &dyn Showing,
        (root, gone): (&mut Node<M>, &mut Vec<Node<M>>),
        escaped: Option<&M>,
        is_submenu: bool,
        heard: &mut Heard<'_, M>,
    ) -> Vec<u32> {
        let settled = surface.take_settled();
        for &cookie in &settled {
            root.settle(cookie, gone, heard.told);
        }
        self.closing_popups.retain(|closing| {
            !closing.surface.closed() && !closing.surface.take_settled().contains(&closing.cookie)
        });
        self.picked = false;
        self.escaped = false;
        // Told before the input that follows, which may open another.
        let mut owned = Vec::new();
        for popup in &mut self.popups {
            if popup.surface.closed() && !popup.dismissed {
                popup.dismissed = true;
                match popover(root, popup.anchor) {
                    Some(popover) if popover.options.owned => owned.push(popup.anchor),
                    Some(popover) => heard.told.extend(popover.options.dismissed.clone()),
                    None => {}
                }
            }
        }
        for anchor in owned {
            self.close(root, anchor, heard.told);
        }
        let mut inputs = self.keys_to_menu(surface.take_input()).into_iter();
        let drawn_for_keys = std::mem::take(&mut self.keys) == KeysHeld::Drawn;
        while let Some((input, at)) = inputs.next() {
            if matches!(input, Input::Key(_) | Input::Composed { .. })
                && !drawn_for_keys
                && focus::awaits_drawing(root)
            {
                surface.put_back(std::iter::once((input, at)).chain(inputs).collect());
                self.keys = KeysHeld::ForDrawing;
                break;
            }
            let telling = heard.told.len();
            let Some(closed) = self.menu_bar(root, &input, heard.told) else {
                continue;
            };
            if closed.is_empty() {
                if let Input::Down { x, y, .. }
                | Input::Secondary { x, y }
                | Input::Middle { x, y } = input
                {
                    input::pressed_within(root, input::Frame::SURFACE, (x, y), heard.told);
                }
                self.route((&input, at), root, heard);
                if let Input::Key(keystroke) = &input
                    && heard.told.len() == telling
                    && closes_menu_key(
                        keystroke,
                        is_submenu,
                        !self.focus.pressed.switches.is_empty(),
                    )
                {
                    self.escaped = true;
                    heard.told.extend(escaped.cloned());
                }
                self.submenu_hover_input(root, &input, heard.now, heard.told);
                let mut lifts = Vec::new();
                let _ = self
                    .fingers
                    .take(root, &input, at, heard.now, heard.told, &mut lifts);
                self.sync_deferred_popups(root, &input, !lifts.is_empty(), heard.told);
                self.route_pointer_buttons(&input, root, heard);
                let origin = surface.wl_surface();
                heard
                    .lifts
                    .extend(lifts.into_iter().map(|lift| (lift, origin.clone())));
                self.picked |= std::mem::take(&mut self.fingers.pressed.picked)
                    | std::mem::take(&mut self.focus.pressed.picked);
            } else {
                self.closed_by_press = matches!(input, Input::Secondary { .. });
                let _ = self.fingers.rest(root, &input, heard.now);
                // A press on another view that opens a menu goes on to that
                // one's at once, as on a menu bar; one on the view whose
                // menu it closed only closes it.
                if let Input::Down {
                    by: Finger::Pointer,
                    x,
                    y,
                    ..
                } = input
                {
                    heard.told.extend(
                        input::other_menu(root, (x, y), &closed).map(|(_, pressed)| pressed),
                    );
                }
            }
            // What comes after input the component is told of, or that
            // opened a popover, goes to its views as they are once it has
            // changed them, as a key typed after Enter moved the focus.
            let opened = self.open_pressed(root, heard.used_by_touch.unwrap_or(heard.touch));
            if (heard.told.len() > telling || opened) && inputs.len() > 0 {
                surface.put_back(inputs.collect());
                *heard.more = true;
                break;
            }
        }
        let held = self.fingers.tick(root, heard.now, heard.told);
        self.submenu_hover_tick(root, heard.now, heard.told, heard.wakes);
        let _ = self.open_pressed(root, heard.used_by_touch.unwrap_or(heard.touch));
        heard.wakes.extend(held);
        heard.felt.append(&mut self.fingers.felt);
        self.take_popups(root, heard);
        settled
    }

    fn submenu_hover_input<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        input: &Input,
        now: Instant,
        told: &mut Vec<M>,
    ) {
        match *input {
            Input::Left => {
                // Pointer may have entered the open child submenu; keep it open.
                self.submenu_hover.pending_open = None;
                self.submenu_hover.pending_close = None;
            }
            Input::Moved {
                by: Finger::Pointer,
                x,
                y,
            } => {
                if !root.holds.submenu
                    && self.popups.is_empty()
                    && self.submenu_hover.pending_open.is_none()
                    && self.submenu_hover.pending_close.is_none()
                {
                    return;
                }
                let open_sub = self.popups.iter().find_map(|popup| {
                    if popup.dismissed {
                        return None;
                    }
                    let is_sub = popover(root, popup.anchor).is_some_and(|p| p.options.submenu);
                    is_sub.then_some((popup.anchor, popup.surface.placed()))
                });
                let hit = input::submenu_anchor(root, (x, y));
                let in_triangle = open_sub.and_then(|(_, placed)| {
                    let prev = self.submenu_hover.last_pointer?;
                    let (px, py, pw, ph) = placed?;
                    let rect = (
                        px as f32 + self.content_origin.0,
                        py as f32 + self.content_origin.1,
                        pw as f32,
                        ph as f32,
                    );
                    Some(in_safe_triangle(prev, (x, y), rect))
                }) == Some(true);
                match (hit, open_sub) {
                    (Some(anchor), Some((open_anchor, _))) if anchor == open_anchor => {
                        self.submenu_hover.pending_open = None;
                        self.submenu_hover.pending_close = None;
                    }
                    (Some(next_anchor), Some((open_anchor, _))) => {
                        if in_triangle {
                            if self.submenu_hover.pending_open.map(|(id, _)| id)
                                != Some(next_anchor)
                            {
                                let until = now + SUBMENU_CLOSE_DELAY;
                                self.submenu_hover.pending_open = Some((next_anchor, until));
                                self.submenu_hover.pending_close = Some((open_anchor, until));
                            }
                        } else {
                            self.submenu_hover.pending_open = None;
                            self.submenu_hover.pending_close = None;
                            self.close(root, open_anchor, told);
                            root.open_popover(next_anchor, false);
                        }
                    }
                    (Some(next_anchor), None) => {
                        self.submenu_hover.pending_close = None;
                        if self.submenu_hover.pending_open.map(|(id, _)| id) != Some(next_anchor) {
                            let until = now + SUBMENU_OPEN_DELAY;
                            self.submenu_hover.pending_open = Some((next_anchor, until));
                        }
                    }
                    (None, Some((open_anchor, _))) => {
                        self.submenu_hover.pending_open = None;
                        if in_triangle {
                            if self.submenu_hover.pending_close.is_none() {
                                let until = now + SUBMENU_CLOSE_DELAY;
                                self.submenu_hover.pending_close = Some((open_anchor, until));
                            }
                        } else {
                            self.submenu_hover.pending_close = None;
                            self.close(root, open_anchor, told);
                        }
                    }
                    (None, None) => {
                        self.submenu_hover.pending_open = None;
                        self.submenu_hover.pending_close = None;
                    }
                }
                self.submenu_hover.last_pointer = Some((x, y));
            }
            _ => {}
        }
    }

    fn submenu_hover_tick<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        now: Instant,
        told: &mut Vec<M>,
        wakes: &mut Vec<Instant>,
    ) {
        if let Some((anchor, until)) = self.submenu_hover.pending_close {
            if now >= until {
                self.submenu_hover.pending_close = None;
                self.close(root, anchor, told);
            } else {
                wakes.push(until);
            }
        }
        if let Some((anchor, until)) = self.submenu_hover.pending_open {
            if now >= until {
                self.submenu_hover.pending_open = None;
                let others: Vec<NodeId> = self
                    .popups
                    .iter()
                    .filter(|p| {
                        p.anchor != anchor
                            && popover(root, p.anchor).is_some_and(|pop| pop.options.submenu)
                    })
                    .map(|p| p.anchor)
                    .collect();
                for other in others {
                    self.close(root, other, told);
                }
                root.open_popover(anchor, false);
            } else {
                wakes.push(until);
            }
        }
    }

    fn take_popups<M: Clone>(&mut self, root: &mut Node<M>, heard: &mut Heard<'_, M>) {
        let mut closing = Vec::new();
        for popup in &mut self.popups {
            if let Some(popover) = popover(root, popup.anchor) {
                // Escape closes a menu, as a press beside it does.
                let owned = popover.options.owned;
                let submenu = popover.options.submenu;
                let escaped = popover.options.dismissed.clone().filter(|_| !owned);
                popup.drawn.take(
                    &popup.surface,
                    (&mut popover.root, &mut popover.gone),
                    escaped.as_ref(),
                    submenu,
                    heard,
                );
                if owned && (popup.drawn.picked || popup.drawn.escaped) {
                    closing.push(popup.anchor);
                    if popup.drawn.picked && submenu {
                        self.picked = true;
                    }
                }
                let placed = popup.surface.placed();
                if placed.is_some() && placed != popup.told {
                    popup.told = placed;
                    if let (Some((x, y, width, height)), Some(tell)) =
                        (placed, &popover.options.placed)
                    {
                        let (left, top, _, _) = popup.placement.anchor;
                        heard.told.push(tell(Placed {
                            x: (x - left) as f32,
                            y: (y - top) as f32,
                            width: width as f32,
                            height: height as f32,
                        }));
                    }
                }
            }
        }
        for anchor in closing {
            self.close(root, anchor, heard.told);
        }
    }

    pub(super) fn keys_held(&self) -> bool {
        self.keys == KeysHeld::ForDrawing || self.popups.iter().any(|popup| popup.drawn.keys_held())
    }

    pub(super) fn take_sent(&mut self) -> bool {
        let mut sent = std::mem::take(&mut self.sent);
        for popup in &mut self.popups {
            sent |= popup.drawn.take_sent();
        }
        sent
    }

    pub(super) fn blinks_until(&self) -> Option<Instant> {
        self.popups
            .iter()
            .filter_map(|popup| popup.drawn.blinks_until())
            .chain(self.blinks_until)
            .min()
    }

    /// Tells the views reading the focus on the surface and its popups,
    /// in `told`, where it went since they were last told: whether it moved
    /// since it was marked.
    pub(super) fn tell_focus<M>(&mut self, root: &mut Node<M>, told: &mut Vec<M>) -> bool {
        let mut moved = self.focus.tell(root, told);
        for popup in &mut self.popups {
            if let Some(popover) = popover(root, popup.anchor) {
                moved |= popup.drawn.tell_focus(&mut popover.root, told);
            }
        }
        moved
    }

    pub(super) fn tell_settled<M: Clone>(&mut self, root: &mut Node<M>, told: &mut Vec<M>) {
        root.tell_settled(told);
        for popup in &mut self.popups {
            if let Some(popover) = popover(root, popup.anchor) {
                popup.drawn.tell_settled(&mut popover.root, told);
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "what is drawn, where, and with what"
    )]
    pub(super) fn draw<M: 'static>(
        &mut self,
        on: On<'_>,
        root: &mut Node<M>,
        gone: &mut Vec<Node<M>>,
        fade: Option<Fade>,
        display: &Display,
        typesetter: &mut Typesetter,
        style: &Style,
    ) -> bool {
        let (width, height) = on.size;
        if self.keys == KeysHeld::ForDrawing {
            self.keys = KeysHeld::Drawn;
        }
        self.focus.allocate(root, on.content, typesetter);
        if let Some(layer) = on.solid {
            let mut solid = Vec::new();
            input::solid(root, Frame::SURFACE, &mut solid);
            layer.reach_solid(solid);
        }
        self.fingers.mark(root);
        self.focus.mark(root);
        if self.text_input.tell(root, &self.focus, typesetter) {
            display.flush();
        }
        let mut edits = Vec::new();
        if self.size != Some(on.size) {
            edits.push(Edit::Size { width, height });
            self.size = Some(on.size);
        }
        let faded = {
            let mut fonts = display.shared().fonts.borrow_mut();
            let mut pictures = display.shared().pictures.borrow_mut();
            let mut asking = picture::Asking {
                pictures: &mut pictures,
                asked: HashMap::new(),
                asked_thumbnails: std::collections::HashSet::new(),
                asked_bytes: std::collections::HashSet::new(),
            };
            let scheme_changed = self.style.is_some_and(|was| was.scheme != style.scheme);
            let mut drawing = Drawing {
                typesetter: &mut *typesetter,
                fonts: &mut *fonts,
                pictures: &mut asking,
                ids: &mut self.ids,
                edits: &mut edits,
                signals: [style.success.color, style.warning.color, style.error.color],
                foreground: style.card.foreground,
                focus_ring: style.focus_ring(),
                selection: style.selection(),
                link: style.accent.color,
                default_link: style.accent.color,
                transition: None,
                recolor: None,
                parent_fade: None,
                held: false,
                hover_revealed: false,
                afresh: self.style.replace(*style) != Some(*style),
                leaving: if scheme_changed {
                    crate::draw::Leaving::Canceled
                } else {
                    crate::draw::Leaving::Allowed
                },
                scale: on.surface.scale(),
                now: Instant::now(),
                blinks_until: None,
                surface: Some(on.surface.wl_surface().id()),
            };
            for node in gone.drain(..) {
                drawing.forget(node);
            }
            if scheme_changed {
                drawing.cancel_transitions(root);
            }
            let (drawn, faded) = drawing.root(root, fade);
            self.blinks_until = drawing.blinks_until;
            let drawn = on.shows.then_some(drawn);
            if self.root != drawn {
                edits.push(Edit::Root(drawn));
                self.root = drawn;
            }
            self.pictures.drawn(display, asking);
            faded
        };
        self.sent |= !edits.is_empty();
        if !edits.is_empty() || on.surface.pending() {
            on.surface.edit(&edits);
        }
        on.surface.want_cursor(self.fingers.cursor(root));
        self.ids.sent();
        self.content_origin = (on.content.x, on.content.y);
        self.popovers(on.parent, on.content, root, display, typesetter, style);
        faded
    }

    fn tooltips<M: 'static>(&mut self, root: &mut Node<M>, style: &Style) {
        self.fingers.prune_tooltips(root);
        if self.fingers.rests() {
            tooltips(root, style);
        }
    }

    fn popovers<M: 'static>(
        &mut self,
        parent: Option<Parent<'_>>,
        content: Place,
        root: &mut Node<M>,
        display: &Display,
        typesetter: &mut Typesetter,
        style: &Style,
    ) {
        let Some(parent) = parent else {
            self.popups.clear();
            self.closing_popups.clear();
            return;
        };
        self.tooltips(root, style);
        let mut anchors = Vec::new();
        let frame = Frame {
            x: -content.x,
            y: -content.y,
            scale: 1.0,
            top: None,
        };
        anchored(root, frame, &mut anchors);
        let mut kept = Vec::with_capacity(self.popups.len());
        let mut retired = Vec::new();
        for popup in std::mem::take(&mut self.popups) {
            if anchors.iter().any(|(anchor, _)| *anchor == popup.anchor) {
                kept.push(popup);
            } else {
                retired.push(popup);
            }
        }
        self.popups = kept;
        for popup in retired {
            self.retire_popup(popup);
        }
        let mut ctx = DrawContext {
            display,
            typesetter,
            style,
            parent_size: (content.width.round() as i32, content.height.round() as i32),
        };
        for (anchor, rect) in anchors {
            self.draw_popover(parent, root, anchor, rect, &mut ctx);
        }
        self.fingers.clear_long_press_touch();
    }

    fn ensure_popup<M>(
        &mut self,
        parent: Parent<'_>,
        anchor: NodeId,
        rect: Bounds,
        popover: &mut Popover<M>,
        ctx: &mut DrawContext<'_>,
    ) -> (&mut Popup, Placement) {
        if let Some(at) = self.popups.iter().position(|popup| popup.anchor == anchor) {
            let popup = &mut self.popups[at];
            let placement = placement(
                popover,
                rect,
                ctx.parent_size,
                ctx.typesetter,
                popup.touch_placed,
            );
            if popup.placement != placement {
                popup.surface.reposition(placement);
                popup.placement = placement;
            }
            return (popup, placement);
        }
        let dismissible = popover.options.dismissed.is_some() || popover.options.owned;
        let touch_finger = (dismissible && !popover.options.passive)
            .then(|| {
                popover
                    .touch_finger
                    .or_else(|| self.fingers.long_press_touch())
            })
            .flatten();
        let touch_placed = touch_finger.is_some();
        let deferred_touch = touch_finger
            .filter(|&finger| self.fingers.is_pressed(finger) && !self.fingers.moved_away(finger));
        let placement = placement(popover, rect, ctx.parent_size, ctx.typesetter, touch_placed);
        let opened = Popup::new(
            anchor,
            placement,
            popover,
            (ctx.display, parent),
            deferred_touch,
            touch_placed,
        );
        self.popups.push(opened);
        (self.popups.last_mut().expect("just pushed"), placement)
    }

    fn draw_popover<M: 'static>(
        &mut self,
        parent: Parent<'_>,
        root: &mut Node<M>,
        anchor: NodeId,
        rect: Bounds,
        ctx: &mut DrawContext<'_>,
    ) {
        let Some(popover) = popover(root, anchor) else {
            return;
        };
        let (popup, placement) = self.ensure_popup(parent, anchor, rect, popover, ctx);
        let passive = popover.options.passive || popup.deferred_touch.is_some();
        if popup.surface.closed() {
            return;
        }
        let Some(configured) = popup.surface.size() else {
            return;
        };
        let size = (
            if configured.0 == 0 {
                placement.size.0
            } else {
                configured.0
            },
            if configured.1 == 0 {
                placement.size.1
            } else {
                configured.1
            },
        );
        let around = shadow_room(&popover.root);
        if popup.shaped != Some((around, size, passive)) {
            popup.surface.shape(around, size, passive);
            popup.shaped = Some((around, size, passive));
        }
        let on = On {
            surface: &popup.surface,
            parent: Some(Parent::Popup(&popup.surface)),
            size: (
                size.0 + around.left + around.right,
                size.1 + around.top + around.bottom,
            ),
            content: Place {
                x: around.left as f32,
                y: around.top as f32,
                width: size.0 as f32,
                height: size.1 as f32,
            },
            solid: None,
            shows: true,
        };
        popup.drawn.draw(
            on,
            &mut popover.root,
            &mut popover.gone,
            None,
            ctx.display,
            ctx.typesetter,
            ctx.style,
        );
    }
}

struct DrawContext<'a> {
    display: &'a Display,
    typesetter: &'a mut Typesetter,
    style: &'a Style,
    parent_size: (i32, i32),
}

impl Popup {
    fn new<M>(
        anchor: NodeId,
        placement: Placement,
        popover: &mut Popover<M>,
        (display, parent): (&Display, Parent<'_>),
        deferred_touch: Option<Finger>,
        touch_placed: bool,
    ) -> Self {
        // A new canvas: what the popover sent before was to another.
        popover.root.unsend();
        popover.gone.clear();
        let dismissible = popover.options.dismissed.is_some() || popover.options.owned;
        // A menu opened from the keyboard holds it as one clicked open does;
        // a cascading submenu inherits its parent menu's grab serial so even a
        // hover-opened submenu takes the nested grab cleanly without grabbing
        // over an ungrabbed parent.
        let grabbing = if deferred_touch.is_some() {
            None
        } else if popover.options.submenu
            && let Parent::Popup(parent_popup) = parent
        {
            parent_popup.grab()
        } else if dismissible {
            match parent {
                Parent::Layer(_) => display.last_input(),
                Parent::Window(_) | Parent::Popup(_) => display.popup_grab(),
            }
        } else {
            None
        };
        let interactive = dismissible && !popover.options.passive && deferred_touch.is_none();
        let mut drawn = Drawn::default();
        if popover.keyed {
            drawn.focus.show();
        }
        Self {
            anchor,
            placement,
            shaped: None,
            told: None,
            dismissed: false,
            grabs: grabbing.is_some(),
            interactive,
            deferred_touch,
            touch_placed,
            own_drawn: display.draws_itself(),
            drawn,
            surface: PopupSurface::new(display, parent, placement, grabbing, interactive),
        }
    }
}

fn closes_menu_key(keystroke: &crate::view::Keystroke, is_submenu: bool, switched: bool) -> bool {
    if !keystroke.pressed {
        return false;
    }
    if keystroke.keysym == Keysym::Escape {
        return true;
    }
    is_submenu
        && keystroke.keysym == Keysym::Left
        && !keystroke.modifiers.control
        && !keystroke.modifiers.alt
        && !keystroke.modifiers.logo
        && !switched
}

fn in_safe_triangle(
    prev: (f32, f32),
    curr: (f32, f32),
    (cx, cy, cw, ch): (f32, f32, f32, f32),
) -> bool {
    let edge_x = if cx >= prev.0 {
        cx
    } else if cx + cw <= prev.0 {
        cx + cw
    } else {
        return false;
    };
    if (curr.0 - prev.0) * (edge_x - prev.0) <= 0.0 {
        return false;
    }
    let a = (edge_x, cy - SAFE_TRIANGLE_PAD);
    let b = (edge_x, cy + ch + SAFE_TRIANGLE_PAD);
    let cross = |p1: (f32, f32), p2: (f32, f32), p3: (f32, f32)| {
        (p1.0 - p3.0) * (p2.1 - p3.1) - (p2.0 - p3.0) * (p1.1 - p3.1)
    };
    let d1 = cross(curr, prev, a);
    let d2 = cross(curr, a, b);
    let d3 = cross(curr, b, prev);
    let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_neg && has_pos)
}

fn shadow_room<M>(node: &Node<M>) -> Room {
    let Some(shadow) = node.look.box_shadow.filter(|shadow| !shadow.inset) else {
        return Room::default();
    };
    let reach = shadow.blur + shadow.spread;
    let side = |toward: f32| (reach + toward).max(0.0).ceil() as u32;
    Room {
        top: side(-shadow.offset.y),
        right: side(shadow.offset.x),
        bottom: side(shadow.offset.y),
        left: side(-shadow.offset.x),
    }
}

fn popover<M>(node: &mut Node<M>, anchor: NodeId) -> Option<&mut Popover<M>> {
    let node = anchor_of(node, anchor)?;
    node.popover.as_deref_mut().or(node.tooltip.as_deref_mut())
}

pub(crate) fn anchor_of<M>(node: &mut Node<M>, anchor: NodeId) -> Option<&mut Node<M>> {
    if node
        .sent
        .group
        .as_ref()
        .is_some_and(|(id, _)| *id == anchor)
    {
        return Some(node);
    }
    node.children
        .iter_mut()
        .find_map(|child| anchor_of(child, anchor))
}

fn tooltips<M: 'static>(node: &mut Node<M>, style: &Style) {
    let tip = |text: &str| {
        let mut tip = controls::tooltip(text);
        tip.in_style(style);
        tip
    };
    let text = node
        .handlers
        .tooltip()
        .filter(|_| node.rest == Some(Rest::Long) && node.popover.is_none());
    match (text, &mut node.tooltip) {
        (Some(text), Some(tooltip)) => {
            tooltip.root.update(tip(text), &mut tooltip.gone);
        }
        (Some(text), tooltip) => {
            *tooltip = Some(Popover::tooltip(tip(text)));
        }
        (None, tooltip) => *tooltip = None,
    }
    for child in &mut node.children {
        tooltips(child, style);
    }
    node.sum();
}

fn bounds<M>(frame: Frame, node: &Node<M>) -> Bounds {
    (
        frame.x.round() as i32,
        frame.y.round() as i32,
        (node.place.width * frame.scale).round() as i32,
        (node.place.height * frame.scale).round() as i32,
    )
}

fn anchored<M>(node: &Node<M>, parent: Frame, anchors: &mut Vec<(NodeId, Bounds)>) {
    if !node.holds.anchors {
        return;
    }
    let frame = parent.of(node);
    if let Some((id, _)) = &node.sent.group {
        if let Some(popover) = &node.popover {
            let rect = match popover.at {
                Some((lx, ly)) => (
                    (frame.x + lx * frame.scale).round() as i32,
                    (frame.y + ly * frame.scale).round() as i32,
                    1,
                    1,
                ),
                None => bounds(frame, node),
            };
            anchors.push((*id, rect));
        } else if node.tooltip.is_some() {
            anchors.push((*id, bounds(frame, node)));
        }
    }
    for (idx, child) in node
        .children
        .iter()
        .enumerate()
        .filter(|(_, child)| node.shown.shows(child))
    {
        anchored(child, frame.within_child(node, idx), anchors);
    }
}

#[cfg(test)]
mod submenu_tests {
    use super::in_safe_triangle;

    #[test]
    fn diagonal_motion_toward_child_submenu_stays_in_safe_triangle() {
        let child_right = (200.0, 40.0, 160.0, 120.0);
        assert!(in_safe_triangle((100.0, 56.0), (140.0, 90.0), child_right));
        assert!(!in_safe_triangle((100.0, 56.0), (100.0, 90.0), child_right));
        assert!(!in_safe_triangle((100.0, 56.0), (80.0, 70.0), child_right));

        let child_left = (-160.0, 40.0, 160.0, 120.0);
        assert!(in_safe_triangle((80.0, 56.0), (40.0, 90.0), child_left));
        assert!(!in_safe_triangle((80.0, 56.0), (100.0, 70.0), child_left));
    }

    fn dispatch_input<M: Clone>(
        drawn_state: &mut crate::app::Drawn,
        root: &mut crate::tree::Node<M>,
        typesetter: &mut meridian_text::Typesetter,
        now: std::time::Instant,
        input: &crate::seat::Input,
    ) -> Vec<M> {
        let mut told = Vec::new();
        let mut wakes = Vec::new();
        let mut clips = Vec::new();
        let mut lifts = Vec::new();
        let mut taking = None;
        let mut more = false;
        let mut felt = Vec::new();
        let mut used_by_touch = None;
        let mut heard = crate::app::Heard {
            now,
            typesetter,
            told: &mut told,
            wakes: &mut wakes,
            clips: &mut clips,
            lifts: &mut lifts,
            taking: &mut taking,
            more: &mut more,
            felt: &mut felt,
            used_by_touch: &mut used_by_touch,
            touch: false,
        };
        drawn_state.route((input, now), root, &mut heard);
        let mut local_lifts = Vec::new();
        drawn_state
            .fingers
            .take(root, input, now, now, heard.told, &mut local_lifts);
        drawn_state.route_pointer_buttons(input, root, &mut heard);
        told
    }

    #[test]
    fn direct_secondary_routing_uses_current_event_consumption_not_previous() {
        use std::time::Instant;

        use meridian_text::Typesetter;

        use crate::{
            WidgetInput, WidgetLayout,
            app::Drawn,
            draw::drawn,
            seat::Input,
            view::{Finger, PointerEvent, View, empty, row},
        };

        let left: View<u8> = empty()
            .min_size(50.0, 50.0)
            .on_pointer_direct(|ev| {
                matches!(
                    ev,
                    PointerEvent::Down { .. }
                        | PointerEvent::Enter { .. }
                        | PointerEvent::Motion { .. }
                )
            })
            .on_secondary_press(|_, _| 1);
        let right: View<u8> = empty().min_size(50.0, 50.0).on_secondary_press(|_, _| 2);
        let mut root = drawn(row([left, right]), 100.0, 50.0);
        let mut drawn_state = Drawn::default();
        let now = Instant::now();
        let mut typesetter = Typesetter::default();

        // Hover non-direct right widget, then right-click direct left widget:
        // direct handler consumes it, so on_secondary_press(1) must NOT fire.
        assert_eq!(
            dispatch_input(
                &mut drawn_state,
                &mut root,
                &mut typesetter,
                now,
                &Input::Moved {
                    by: Finger::Pointer,
                    x: 75.0,
                    y: 25.0,
                },
            ),
            [] as [u8; 0]
        );
        assert_eq!(
            dispatch_input(
                &mut drawn_state,
                &mut root,
                &mut typesetter,
                now,
                &Input::Secondary { x: 25.0, y: 25.0 },
            ),
            [] as [u8; 0]
        );
        assert_eq!(
            dispatch_input(
                &mut drawn_state,
                &mut root,
                &mut typesetter,
                now,
                &Input::SecondaryUp { x: 25.0, y: 25.0 },
            ),
            [] as [u8; 0]
        );

        // Hover direct left widget (sets direct_consumed=true), then right-click
        // non-direct right widget: on_secondary_press(2) MUST fire.
        assert_eq!(
            dispatch_input(
                &mut drawn_state,
                &mut root,
                &mut typesetter,
                now,
                &Input::Moved {
                    by: Finger::Pointer,
                    x: 25.0,
                    y: 25.0,
                },
            ),
            [] as [u8; 0]
        );
        assert_eq!(
            dispatch_input(
                &mut drawn_state,
                &mut root,
                &mut typesetter,
                now,
                &Input::Secondary { x: 75.0, y: 25.0 },
            ),
            vec![2]
        );
    }

    #[test]
    fn closed_by_press_clears_on_touch_up_and_prevents_stale_secondary_up() {
        use std::time::Instant;

        use meridian_text::Typesetter;

        use crate::{
            WidgetInput, WidgetLayout,
            app::Drawn,
            draw::drawn,
            seat::Input,
            view::{Finger, View, empty},
        };

        let target: View<u8> = empty().min_size(100.0, 100.0).on_secondary_press(|_, _| 7);
        let mut root = drawn(target, 100.0, 100.0);
        let mut drawn_state = Drawn::default();
        let now = Instant::now();
        let mut typesetter = Typesetter::default();

        // Simulate a popup dismissed by an outside press, then finger lifts.
        drawn_state.closed_by_press = true;
        assert_eq!(
            dispatch_input(
                &mut drawn_state,
                &mut root,
                &mut typesetter,
                now,
                &Input::Up {
                    by: Finger::Touch(0),
                },
            ),
            [] as [u8; 0]
        );
        assert!(!drawn_state.closed_by_press);
        assert!(
            dispatch_input(
                &mut drawn_state,
                &mut root,
                &mut typesetter,
                now,
                &Input::SecondaryUp { x: 50.0, y: 50.0 },
            )
            .is_empty(),
            "stale closed_by_press must not trigger secondary menu after touch lift"
        );

        // Canceled also clears closed_by_press.
        drawn_state.closed_by_press = true;
        assert_eq!(
            dispatch_input(
                &mut drawn_state,
                &mut root,
                &mut typesetter,
                now,
                &Input::Cancelled,
            ),
            [] as [u8; 0]
        );
        assert!(!drawn_state.closed_by_press);
    }

    #[test]
    fn lazy_context_menu_density_follows_trigger_modality_not_stale_thread_local() {
        use std::{cell::Cell, rc::Rc, time::Instant};

        use meridian_text::Typesetter;

        use crate::{
            WidgetInput, WidgetLayout,
            app::Drawn,
            draw::drawn,
            seat::Input,
            view::{Finger, Modifiers, View, empty},
        };

        let seen_touch = Rc::new(Cell::new(None));
        let recorded = Rc::clone(&seen_touch);
        let view: View<()> = empty().min_size(100.0, 100.0).context_menu(move || {
            recorded.set(Some(crate::touch_density()));
            empty()
        });
        let mut root = drawn(view, 100.0, 100.0);
        let mut drawn_state = Drawn::default();
        let now = Instant::now();
        let mut typesetter = Typesetter::default();

        // Pointer right-click while thread-local touch density is still true
        // must build the menu with pointer density and pointer clearance.
        crate::density::with_touch(true, || {
            let _ = dispatch_input(
                &mut drawn_state,
                &mut root,
                &mut typesetter,
                now,
                &Input::Secondary { x: 40.0, y: 40.0 },
            );
            assert!(drawn_state.open_pressed(&mut root, false));
        });
        assert_eq!(seen_touch.get(), Some(false));
        let popover = root.popover.as_ref().expect("pointer context menu opened");
        assert_eq!(popover.options.offset, crate::menu::FROM_POINT);
        assert_eq!(popover.touch_finger, None);
        root.popover = None;

        // Touch long-press while thread-local touch density is false must build
        // the menu with touch density, touch clearance, and originating finger.
        crate::density::with_touch(false, || {
            let finger = Finger::Touch(3);
            let _ = dispatch_input(
                &mut drawn_state,
                &mut root,
                &mut typesetter,
                now,
                &Input::Down {
                    by: finger,
                    x: 40.0,
                    y: 40.0,
                    keys: Modifiers::default(),
                },
            );
            let mut told = Vec::new();
            let _ = drawn_state.fingers.tick(
                &mut root,
                now + std::time::Duration::from_secs(1),
                &mut told,
            );
            assert!(drawn_state.open_pressed(&mut root, false));
            assert_eq!(seen_touch.get(), Some(true));
            let popover = root.popover.as_ref().expect("touch context menu opened");
            assert_eq!(popover.options.offset, crate::menu::FROM_POINT_TOUCH);
            assert_eq!(popover.touch_finger, Some(finger));
        });
    }

    #[test]
    fn resting_touch_finger_does_not_mark_unrelated_menu_for_deferred_touch() {
        use std::time::Instant;

        use meridian_text::Typesetter;

        use crate::{
            WidgetInput, WidgetLayout,
            app::Drawn,
            draw::drawn,
            seat::Input,
            view::{Finger, Modifiers, View, empty},
        };

        let view: View<()> = empty().min_size(100.0, 100.0).context_menu(empty);
        let mut root = drawn(view, 100.0, 100.0);
        let mut drawn_state = Drawn::default();
        let now = Instant::now();
        let mut typesetter = Typesetter::default();

        // A finger merely resting on the surface has not triggered a long press.
        let _ = dispatch_input(
            &mut drawn_state,
            &mut root,
            &mut typesetter,
            now,
            &Input::Down {
                by: Finger::Touch(0),
                x: 10.0,
                y: 10.0,
                keys: Modifiers::default(),
            },
        );
        assert!(drawn_state.fingers.has_active_presses());
        assert_eq!(drawn_state.fingers.long_press_touch(), None);

        // A pointer secondary click while that finger rests must not inherit
        // deferred touch placement or passivity.
        let _ = dispatch_input(
            &mut drawn_state,
            &mut root,
            &mut typesetter,
            now,
            &Input::Secondary { x: 60.0, y: 60.0 },
        );
        assert!(drawn_state.open_pressed(&mut root, false));
        let popover = root.popover.as_ref().expect("context menu opened");
        assert_eq!(
            popover
                .touch_finger
                .or_else(|| drawn_state.fingers.long_press_touch()),
            None
        );
    }

    struct FakeShowing {
        inputs: std::cell::RefCell<Vec<(crate::seat::Input, std::time::Instant)>>,
        surface: wayland_client::protocol::wl_surface::WlSurface,
        _connection: wayland_client::Connection,
    }

    impl FakeShowing {
        fn new(inputs: Vec<(crate::seat::Input, std::time::Instant)>) -> Self {
            use wayland_client::{Connection, Proxy, protocol::wl_surface::WlSurface};

            let (client, _server) = std::os::unix::net::UnixStream::pair().expect("socket pair");
            let connection = Connection::from_socket(client).expect("wayland connection");
            let surface = WlSurface::inert(connection.backend().downgrade());
            Self {
                inputs: std::cell::RefCell::new(inputs),
                surface,
                _connection: connection,
            }
        }
    }

    impl crate::surface::Showing for FakeShowing {
        fn size(&self) -> Option<(u32, u32)> {
            Some((200, 200))
        }

        fn closed(&self) -> bool {
            false
        }

        fn pending(&self) -> bool {
            false
        }

        fn take_settled(&self) -> Vec<u32> {
            Vec::new()
        }

        fn take_input(&self) -> Vec<(crate::seat::Input, std::time::Instant)> {
            std::mem::take(&mut *self.inputs.borrow_mut())
        }

        fn put_back(&self, input: Vec<(crate::seat::Input, std::time::Instant)>) {
            *self.inputs.borrow_mut() = input;
        }

        fn edit(&self, _: &[meridian_canvas::Edit]) {}

        fn take_frame(&self) -> bool {
            false
        }

        fn await_frame(&self) {}

        fn wl_surface(&self) -> &wayland_client::protocol::wl_surface::WlSurface {
            &self.surface
        }

        fn want_cursor(&self, _: Option<crate::view::Cursor>) {}
    }

    fn take_wakes(
        drawn_state: &mut crate::app::Drawn,
        root: &mut crate::tree::Node<()>,
        inputs: Vec<(crate::seat::Input, std::time::Instant)>,
        now: std::time::Instant,
    ) -> Vec<std::time::Instant> {
        let showing = FakeShowing::new(inputs);
        let mut gone = Vec::new();
        let mut typesetter = meridian_text::Typesetter::default();
        let mut told = Vec::new();
        let mut wakes = Vec::new();
        let mut clips = Vec::new();
        let mut lifts = Vec::new();
        let mut taking = None;
        let mut more = false;
        let mut felt = Vec::new();
        let mut used_by_touch = None;
        let mut heard = crate::app::Heard {
            now,
            typesetter: &mut typesetter,
            told: &mut told,
            wakes: &mut wakes,
            clips: &mut clips,
            lifts: &mut lifts,
            taking: &mut taking,
            more: &mut more,
            felt: &mut felt,
            used_by_touch: &mut used_by_touch,
            touch: false,
        };
        let _ = drawn_state.take(&showing, (root, &mut gone), None, false, &mut heard);
        wakes
    }

    #[test]
    fn drawn_take_does_not_emit_duplicate_or_stale_hover_wakes() {
        use std::time::Instant;

        use crate::{
            WidgetAccess, WidgetLayout,
            app::Drawn,
            draw::drawn,
            seat::Input,
            view::{Finger, View, empty},
        };

        let view: View<()> = empty().min_size(100.0, 100.0).tooltip("Tip");
        let mut root = drawn(view, 200.0, 200.0);
        let mut drawn_state = Drawn::default();
        let now = Instant::now();

        let moves: Vec<_> = (0..5)
            .map(|step| {
                (
                    Input::Moved {
                        by: Finger::Pointer,
                        x: 20.0 + step as f32,
                        y: 20.0,
                    },
                    now,
                )
            })
            .collect();
        let wakes = take_wakes(&mut drawn_state, &mut root, moves, now);
        assert_eq!(
            wakes.len(),
            1,
            "batched hover motion must not emit duplicate wake deadlines"
        );

        let enter_and_leave = vec![
            (
                Input::Moved {
                    by: Finger::Pointer,
                    x: 30.0,
                    y: 20.0,
                },
                now,
            ),
            (Input::Left, now),
        ];
        let wakes = take_wakes(&mut drawn_state, &mut root, enter_and_leave, now);
        assert!(
            wakes.is_empty(),
            "hover canceled by Left in the same turn must emit no wake"
        );
    }

    #[test]
    fn drawn_take_does_not_emit_spurious_drag_edge_wake_in_middle() {
        use std::time::Instant;

        use crate::{
            Axis,
            app::Drawn,
            draw::drawn,
            lazy_grid, scroll,
            seat::Input,
            view::{Finger, Modifiers, View, empty},
        };

        let view: View<()> = scroll(
            Axis::Down,
            lazy_grid(2, 40, (80.0, 40.0), |_| empty()).on_band(|_| ()),
        )
        .into();
        let mut root = drawn(view, 200.0, 200.0);
        let mut drawn_state = Drawn::default();
        let now = Instant::now();

        let inputs = vec![
            (
                Input::Down {
                    by: Finger::Pointer,
                    x: 100.0,
                    y: 100.0,
                    keys: Modifiers::default(),
                },
                now,
            ),
            (
                Input::Moved {
                    by: Finger::Pointer,
                    x: 120.0,
                    y: 110.0,
                },
                now,
            ),
        ];
        let wakes = take_wakes(&mut drawn_state, &mut root, inputs, now);
        assert!(
            wakes.is_empty(),
            "rubber-band motion away from scroll edges must not schedule an immediate wake"
        );
    }

    fn modal_tooltip_view(modal: bool) -> crate::view::View<()> {
        use crate::view::{Align, View, WidgetAccess, WidgetInput, WidgetLayout, empty};

        let base = empty()
            .min_size(100.0, 100.0)
            .align(Align::Start, Align::Start)
            .tooltip("Tab tip");
        let mut view: View<()> = if modal {
            let sheet = empty()
                .min_size(60.0, 60.0)
                .align(Align::Center, Align::Center)
                .input_region()
                .tooltip("Dialog tip");
            crate::overlay![base, crate::overlay![crate::dialog::scrim(None), sheet]].into()
        } else {
            crate::overlay![base].into()
        };
        view.in_style(&meridian_style::Style::new(
            meridian_style::Choices::default(),
        ));
        view
    }

    fn mount_modal_tooltip(root: &mut crate::tree::Node<()>) {
        let mut gone = Vec::new();
        root.update(modal_tooltip_view(true), &mut gone);
        let mut typesetter = meridian_text::Typesetter::default();
        let mut ids = crate::draw::Ids::default();
        root.allocate(
            crate::tree::Place {
                x: 0.0,
                y: 0.0,
                width: 200.0,
                height: 200.0,
            },
            &mut typesetter,
        );
        crate::draw::unseen(root, &mut typesetter, &mut ids);
    }

    fn hover_at(
        drawn_state: &mut crate::app::Drawn,
        root: &mut crate::tree::Node<()>,
        at: (f32, f32),
        now: std::time::Instant,
    ) {
        let _ = take_wakes(
            drawn_state,
            root,
            vec![(
                crate::seat::Input::Moved {
                    by: crate::view::Finger::Pointer,
                    x: at.0,
                    y: at.1,
                },
                now,
            )],
            now,
        );
    }

    #[test]
    fn drawn_tooltips_clears_occluded_tooltip_when_modal_mounts_without_pointer_move() {
        use std::time::Instant;

        use meridian_style::{Choices, Style};

        use crate::{
            app::Drawn,
            draw::drawn,
            input::{Frame, TOOLTIP_WAIT},
            tree::Rest,
        };

        let style = Style::new(Choices::default());
        let mut root = drawn(modal_tooltip_view(false), 200.0, 200.0);
        let mut drawn_state = Drawn::default();
        let now = Instant::now();

        hover_at(&mut drawn_state, &mut root, (50.0, 50.0), now);
        let _ = take_wakes(&mut drawn_state, &mut root, Vec::new(), now + TOOLTIP_WAIT);
        drawn_state.tooltips(&mut root, &style);
        assert_eq!(root.children[0].rest, Some(Rest::Long));
        assert!(root.children[0].tooltip.is_some());

        let mut anchors = Vec::new();
        super::anchored(&root, Frame::SURFACE, &mut anchors);
        assert_eq!(anchors.len(), 1);

        mount_modal_tooltip(&mut root);
        drawn_state.tooltips(&mut root, &style);

        assert_eq!(root.children[0].rest, None);
        assert!(root.children[0].tooltip.is_none());
        assert!(!drawn_state.fingers.rests());
        anchors.clear();
        super::anchored(&root, Frame::SURFACE, &mut anchors);
        assert_eq!(anchors, []);

        let moved = now + TOOLTIP_WAIT;
        hover_at(&mut drawn_state, &mut root, (100.0, 100.0), moved);
        let _ = take_wakes(
            &mut drawn_state,
            &mut root,
            Vec::new(),
            moved + TOOLTIP_WAIT,
        );
        drawn_state.tooltips(&mut root, &style);
        drawn_state.tooltips(&mut root, &style);
        assert_eq!(root.children[1].children[1].rest, Some(Rest::Long));
        assert!(root.children[1].children[1].tooltip.is_some());
        anchors.clear();
        super::anchored(&root, Frame::SURFACE, &mut anchors);
        assert_eq!(anchors.len(), 1);
    }

    #[test]
    fn drawn_tooltips_cancels_pending_tooltip_when_modal_mounts() {
        use std::time::Instant;

        use meridian_style::{Choices, Style};

        use crate::{app::Drawn, draw::drawn, input::TOOLTIP_WAIT, tree::Rest};

        let style = Style::new(Choices::default());
        let mut root = drawn(modal_tooltip_view(false), 200.0, 200.0);
        let mut drawn_state = Drawn::default();
        let now = Instant::now();

        hover_at(&mut drawn_state, &mut root, (50.0, 50.0), now);
        assert!(matches!(root.children[0].rest, Some(Rest::Since(_))));

        mount_modal_tooltip(&mut root);
        drawn_state.tooltips(&mut root, &style);

        assert_eq!(root.children[0].rest, None);
        assert!(!drawn_state.fingers.rests());

        let _ = take_wakes(&mut drawn_state, &mut root, Vec::new(), now + TOOLTIP_WAIT);
        drawn_state.tooltips(&mut root, &style);
        assert!(root.children[0].tooltip.is_none());
    }
}

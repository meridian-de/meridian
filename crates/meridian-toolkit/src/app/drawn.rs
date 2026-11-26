//! What a surface last drew, its laid-out views and what they take.

use std::{collections::HashMap, time::Instant};

use meridian_canvas::{Edit, NodeId};
use meridian_style::Style;
use meridian_text::Typesetter;

use super::{Drawn, Heard, KeysHeld, On, Popup, describe::placement};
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
    fn dismiss<M: Clone>(&mut self, root: &mut Node<M>, told: &mut Vec<M>) -> Vec<NodeId> {
        let mut anchors = Vec::new();
        let mut owned = Vec::new();
        for popup in self.popups.iter_mut().filter(|popup| !popup.dismissed) {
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

    pub(super) fn close<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        anchor: NodeId,
        told: &mut Vec<M>,
    ) -> bool {
        if !anchor_of(root, anchor).is_some_and(|node| node.close_popover(told)) {
            return false;
        }
        self.popups.retain(|popup| popup.anchor != anchor);
        true
    }

    fn open_pressed<M>(&mut self, root: &mut Node<M>) -> bool {
        let mut any = false;
        for id in std::mem::take(&mut self.fingers.pressed.opened) {
            any |= root.open_popover(id, false);
        }
        for id in std::mem::take(&mut self.focus.pressed.opened) {
            any |= root.open_popover(id, true);
        }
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
        for (id, local, keyed) in std::mem::take(&mut self.fingers.pressed.context_menus)
            .into_iter()
            .chain(std::mem::take(&mut self.focus.pressed.context_menus))
        {
            any |= root.open_context_menu(id, local, keyed);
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
            Input::Focused(on) => self.focus.keyboard(*on),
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
                self.text_input.composed(*current);
                self.focus.compose(root, composed.clone(), heard.told);
            }
            &Input::Down { by, x, y, .. } => {
                if self
                    .focus
                    .pressed(root, (x, y), by == Finger::Pointer, at, typesetter)
                {
                    self.text_input.pressed();
                }
            }
            &Input::Moved {
                by: Finger::Pointer,
                x,
                y,
            } => self.focus.pointed(root, (x, y), typesetter),
            Input::Up {
                by: Finger::Pointer,
            } => {
                self.closed_by_press = false;
                self.focus.let_go();
            }
            Input::Left => self.focus.let_go(),
            &Input::Secondary { x, y } => {
                match input::secondary(root, x, y) {
                    Some(input::Secondary::Tell(message)) => heard.told.push(message),
                    Some(input::Secondary::Menu(id, local)) => {
                        self.fingers.pressed.context_menus.push((id, local, false));
                    }
                    None => {}
                }
                self.fingers.secondary_on_window(root, (x, y));
            }
            // The secondary button closing a menu opens the one under
            // it, as it would have with none open.
            &Input::SecondaryUp { x, y } => {
                if std::mem::take(&mut self.closed_by_press) {
                    match input::secondary(root, x, y) {
                        Some(input::Secondary::Tell(message)) => heard.told.push(message),
                        Some(input::Secondary::Menu(id, local)) => {
                            self.fingers.pressed.context_menus.push((id, local, false));
                        }
                        None => {}
                    }
                }
            }
            &Input::Middle { x, y } => {
                heard.told.extend(input::middle(root, (x, y)));
            }
            Input::DragData(carry) => {
                *heard.taking = Some(self.fingers.carried(root, carry, heard.now, heard.told));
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
        // The press that follows the pointer onto a view whose menu it
        // opened, as a click there, leaves that menu open.
        let hovered = if pressed {
            self.hovered_open.take()
        } else {
            None
        };
        if let (Some(hovered), Input::Down { x, y, .. }) = (hovered, input)
            && open.contains(&hovered)
            && input::drawn_as(root, (*x, *y)) == Some(hovered)
        {
            self.closed_by_press = true;
            return None;
        }
        let closed = if pressed {
            self.dismiss(root, told)
        } else {
            Vec::new()
        };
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
            .find(|popup| popup.grabs && !popup.dismissed && !popup.surface.closed())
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
        heard: &mut Heard<'_, M>,
    ) -> Vec<u32> {
        let settled = surface.take_settled();
        for &cookie in &settled {
            root.settle(cookie, gone);
        }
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
                    && keystroke.pressed
                    && keystroke.keysym == Keysym::Escape
                    && heard.told.len() == telling
                {
                    self.escaped = true;
                    heard.told.extend(escaped.cloned());
                }
                let mut lifts = Vec::new();
                if let Some(long) = self
                    .fingers
                    .take(root, &input, at, heard.now, heard.told, &mut lifts)
                {
                    heard.wakes.push(long);
                }
                let origin = surface.wl_surface();
                heard
                    .lifts
                    .extend(lifts.into_iter().map(|lift| (lift, origin.clone())));
                self.picked |= std::mem::take(&mut self.fingers.pressed.picked)
                    | std::mem::take(&mut self.focus.pressed.picked);
            } else {
                self.closed_by_press = true;
                heard
                    .wakes
                    .extend(self.fingers.rest(root, &input, heard.now));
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
            let opened = self.open_pressed(root);
            if (heard.told.len() > telling || opened) && inputs.len() > 0 {
                surface.put_back(inputs.collect());
                *heard.more = true;
                break;
            }
        }
        let held = self.fingers.tick(root, heard.now, heard.told);
        let _ = self.open_pressed(root);
        heard.wakes.extend(held);
        heard.felt.append(&mut self.fingers.felt);
        self.take_popups(root, heard);
        settled
    }

    fn take_popups<M: Clone>(&mut self, root: &mut Node<M>, heard: &mut Heard<'_, M>) {
        let mut closing = Vec::new();
        for popup in &mut self.popups {
            if let Some(popover) = popover(root, popup.anchor) {
                // Escape closes a menu, as a press beside it does.
                let owned = popover.options.owned;
                let escaped = popover.options.dismissed.clone().filter(|_| !owned);
                popup.drawn.take(
                    &popup.surface,
                    (&mut popover.root, &mut popover.gone),
                    escaped.as_ref(),
                    heard,
                );
                if owned && (popup.drawn.picked || popup.drawn.escaped) {
                    closing.push(popup.anchor);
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
                transition: None,
                afresh: self.style.replace(*style) != Some(*style),
                scale: on.surface.scale(),
                now: Instant::now(),
                blinks_until: None,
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
        let origin = (-on.content.x, -on.content.y);
        self.popovers(on.parent, origin, root, display, typesetter, style);
        faded
    }

    fn tooltips<M: 'static>(&self, root: &mut Node<M>, style: &Style) {
        if self.fingers.rests() {
            tooltips(root, style);
        }
    }

    fn popovers<M: 'static>(
        &mut self,
        parent: Option<Parent<'_>>,
        origin: (f32, f32),
        root: &mut Node<M>,
        display: &Display,
        typesetter: &mut Typesetter,
        style: &Style,
    ) {
        let Some(parent) = parent else {
            self.popups.clear();
            return;
        };
        self.tooltips(root, style);
        let mut anchors = Vec::new();
        let frame = Frame {
            x: origin.0,
            y: origin.1,
            scale: 1.0,
            top: None,
        };
        anchored(root, frame, &mut anchors);
        let surface = bounds(frame.of(root), root);
        self.popups
            .retain(|popup| anchors.iter().any(|(anchor, _)| *anchor == popup.anchor));
        for (anchor, rect) in anchors {
            let Some(popover) = popover(root, anchor) else {
                continue;
            };
            let placement = placement(popover, rect, typesetter, surface);
            let passive = popover.options.passive;
            let at = self.popups.iter().position(|popup| popup.anchor == anchor);
            let popup = if let Some(at) = at {
                let popup = &mut self.popups[at];
                if popup.placement != placement {
                    popup.surface.reposition(placement);
                    popup.placement = placement;
                }
                popup
            } else {
                let opened = Popup::new(anchor, placement, popover, (display, parent));
                self.popups.push(opened);
                self.popups.last_mut().expect("just pushed")
            };
            if popup.surface.closed() {
                continue;
            }
            let Some(configured) = popup.surface.size() else {
                continue;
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
                display,
                typesetter,
                style,
            );
        }
    }
}

impl Popup {
    fn new<M>(
        anchor: NodeId,
        placement: Placement,
        popover: &mut Popover<M>,
        (display, parent): (&Display, Parent<'_>),
    ) -> Self {
        // A new canvas: what the popover sent before was to another.
        popover.root.unsend();
        popover.gone.clear();
        // A menu opened from the keyboard holds it as one clicked open does.
        let grabbing = (popover.options.dismissed.is_some() || popover.options.owned)
            .then(|| display.last_input())
            .flatten();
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
            drawn,
            surface: PopupSurface::new(display, parent, placement, grabbing),
        }
    }
}

/// What of a layer `size` large is measured, down to `over` from its top
/// where that is given.
pub(super) fn measured((width, height): (u32, u32), over: Option<u32>) -> (u32, u32) {
    (width, over.map_or(height, |over| over.min(height)))
}

fn shadow_room<M>(node: &Node<M>) -> Room {
    let Some(shadow) = node.look.box_shadow.filter(|shadow| !shadow.inset) else {
        return Room::default();
    };
    let reach = shadow.blur + shadow.spread;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a shadow reaches a few pixels, never below 0"
    )]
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
    #[expect(
        clippy::cast_possible_truncation,
        reason = "places on a surface are well within i32"
    )]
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
                Some((lx, ly)) =>
                {
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "places on a surface are well within i32"
                    )]
                    (
                        (frame.x + lx * frame.scale).round() as i32,
                        (frame.y + ly * frame.scale).round() as i32,
                        1,
                        1,
                    )
                }
                None => bounds(frame, node),
            };
            anchors.push((*id, rect));
        } else if node.tooltip.is_some() {
            anchors.push((*id, bounds(frame, node)));
        }
    }
    let inner = frame.within(node);
    for child in node.children.iter().filter(|child| node.shown.shows(child)) {
        anchored(child, inner, anchors);
    }
}

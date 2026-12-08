use meridian_canvas::{
    Animation, Border, Channel, Curve, Edit, Glass, Group, NodeData, NodeId, Rect, Rectangle,
    Shadow,
};
use meridian_motion::Spring;

use super::{
    BAND_FILL, BLINK_FADE, BLINK_FOR, BLINK_WAIT, Drawing, Slot, curve,
    look::{background, casts_out, touched},
};
use crate::tree::{Node, Shown};

impl Drawing<'_> {
    pub(super) fn band<M>(&self, node: &Node<M>) -> Option<NodeData> {
        let Shown::LazyGrid(lazy) = &node.shown else {
            return None;
        };
        let rect = lazy.band?;
        let [red, green, blue, _] = self.focus_ring.0;
        Some(NodeData::Rectangle(Rectangle {
            rect,
            radii: [0.0; 4],
            color: [red, green, blue, BAND_FILL],
            bottom: None,
            border: Some(Border {
                width: 1.0,
                color: self.focus_ring.0,
            }),
        }))
    }

    pub(super) fn focus_ring<M>(
        &mut self,
        node: &mut Node<M>,
        whole: Rect,
        drawn: bool,
        children: &mut Vec<NodeId>,
    ) {
        if node.touched.focused && !node.look.ringless {
            let ring = self.focus_ring_node(node, whole);
            let was_ring = node.sent.ring.as_ref().map(|(id, _)| *id);
            let ring_id = self.send(&mut node.sent.ring, ring);
            let new_group = node.sent.ring_group.is_none();
            if new_group && drawn {
                self.send(
                    &mut node.sent.ring_group,
                    NodeData::Group(Group {
                        opacity: 0.0,
                        ..Group::default()
                    }),
                );
            }
            let group_id = self.send_gliding(
                &mut node.sent.ring_group,
                NodeData::Group(Group::default()),
                drawn.then_some(Spring::QUICK),
                &[Channel::Opacity],
            );
            if new_group || was_ring != Some(ring_id) {
                self.edits.push(Edit::Children {
                    group: group_id,
                    children: vec![ring_id],
                });
            }
            children.push(group_id);
        } else if node.sent.ring_group.is_some() {
            let hidden = NodeData::Group(Group {
                opacity: 0.0,
                ..Group::default()
            });
            let group_id = self.send_gliding(
                &mut node.sent.ring_group,
                hidden,
                Some(Spring::QUICK),
                &[Channel::Opacity],
            );
            children.push(group_id);
        }
    }

    fn focus_ring_node<M>(&self, node: &Node<M>, whole: Rect) -> NodeData {
        let (color, width) = self.focus_ring;
        let outset = if !node.look.clip && node.look.fill.is_some() {
            2.0
        } else {
            0.0
        };
        let radii = node
            .look
            .drawn_radii(whole.width, whole.height)
            .map(|r| if r > 0.0 { r + outset } else { 0.0 });
        NodeData::Rectangle(Rectangle {
            rect: Rect {
                x: whole.x - outset,
                y: whole.y - outset,
                width: whole.width + 2.0 * outset,
                height: whole.height + 2.0 * outset,
            },
            radii,
            color: [0.0; 4],
            bottom: None,
            border: Some(Border { width, color }),
        })
    }

    pub(super) fn own_cut<M>(
        &mut self,
        node: &mut Node<M>,
        drawn: bool,
        ids: &mut Vec<NodeId>,
    ) -> Vec<NodeId> {
        let content = self.own(node, drawn, ids);
        if casts_out(node) {
            ids.split_off(content)
        } else {
            Vec::new()
        }
    }

    fn own<M>(&mut self, node: &mut Node<M>, drawn: bool, ids: &mut Vec<NodeId>) -> usize {
        let (look, place) = (&node.look, node.place);
        let spring = look
            .spring
            .filter(|_| !(look.held_instant && self.held))
            .or(self.transition);
        let whole = Rect {
            x: 0.0,
            y: 0.0,
            width: place.width,
            height: place.height,
        };
        let shadow = look.box_shadow.map(|shadow| {
            NodeData::Shadow(Shadow {
                rect: whole,
                radii: look.drawn_radii(whole.width, whole.height),
                offset: shadow.offset,
                blur: shadow.blur,
                spread: shadow.spread,
                color: shadow.color,
                inset: shadow.inset,
            })
        });
        let touched = touched(node);
        let shown = !look.touched_only || touched.hovered || touched.pressed || touched.focused;
        let glass = look.glass.filter(|_| shown).map(|glass| {
            NodeData::Glass(Glass {
                rect: whole,
                radii: look.drawn_radii(whole.width, whole.height),
                opacity: glass.opacity,
                contrast: glass.contrast,
                frost: glass.frost,
                fade: glass.fade,
            })
        });
        let background =
            background(look, touched, shown, place, self.foreground).map(NodeData::Rectangle);
        // An inset shadow goes over the fill, as CSS draws it. An outer one
        // only shows outside the view, so it goes over the view's glass,
        // which blurs what is under it.
        let inset = look.box_shadow.is_some_and(|shadow| shadow.inset);
        self.send_some(&mut node.sent.glass, glass, spring, ids);
        if !inset {
            self.send_some(&mut node.sent.shadow, shadow.clone(), spring, ids);
        }
        let was = node
            .sent
            .background
            .as_ref()
            .and_then(|(_, sent)| sent.channel(Channel::Bounds));
        self.send_background(node, whole, background, spring, drawn, ids);
        self.update_wave(node, was);
        if inset {
            self.send_some(&mut node.sent.shadow, shadow, spring, ids);
        }
        let before = ids.len();
        self.send_content(node, spring, ids);
        self.blink(node, ids);
        before
    }

    fn send_background<M>(
        &mut self,
        node: &mut Node<M>,
        whole: Rect,
        background: Option<NodeData>,
        spring: Option<Spring>,
        drawn: bool,
        ids: &mut Vec<NodeId>,
    ) {
        let Some(recolor) = node.look.recolor else {
            node.sent.background_leaving = None;
            self.send_some(&mut node.sent.background, background, spring, ids);
            return;
        };
        let Some(background) = background else {
            self.fade_out_background(node, whole, recolor, ids);
            return;
        };
        node.sent.background_leaving = None;
        let slot = &mut node.sent.background;
        self.prime_background_fade(slot, &background, drawn);
        if let Some(move_spring) = spring {
            if move_spring == recolor {
                ids.push(self.send_moving(slot, background, Some(move_spring)));
                return;
            }
            if let Some((id, sent)) = slot.as_mut()
                && std::mem::discriminant(sent) == std::mem::discriminant(&background)
                && let (Some(was), Some(is)) = (
                    sent.channel(Channel::Color),
                    background.channel(Channel::Color),
                )
                && was.map(f32::to_bits) != is.map(f32::to_bits)
            {
                self.edits.push(Edit::Animate(Animation {
                    node: *id,
                    channel: Channel::Color,
                    target: is,
                    velocity: None,
                    curve: curve(recolor),
                    cookie: 0,
                }));
                sent.set_channel(Channel::Color, is);
            }
            ids.push(self.send_moving(slot, background, Some(move_spring)));
        } else {
            ids.push(self.send_gliding(slot, background, Some(recolor), &[Channel::Color]));
        }
    }

    fn prime_background_fade(&mut self, slot: &mut Slot, background: &NodeData, drawn: bool) {
        let NodeData::Rectangle(rect) = background else {
            return;
        };
        if rect.color[3] <= 0.0 || rect.bottom.is_some() {
            return;
        }
        if drawn && slot.is_none() {
            let mut clear = *rect;
            clear.color[3] = 0.0;
            self.send(slot, NodeData::Rectangle(clear));
        } else if let Some((_, NodeData::Rectangle(prev))) = slot
            && prev.color[3] == 0.0
            && prev.color[..3]
                .iter()
                .zip(&rect.color[..3])
                .any(|(a, b)| a.to_bits() != b.to_bits())
        {
            let mut matched = *prev;
            matched.color = [rect.color[0], rect.color[1], rect.color[2], 0.0];
            self.send(slot, NodeData::Rectangle(matched));
        }
    }

    fn fade_out_background<M>(
        &mut self,
        node: &mut Node<M>,
        whole: Rect,
        recolor: Spring,
        ids: &mut Vec<NodeId>,
    ) {
        let radii = node.look.drawn_radii(whole.width, whole.height);
        let slot = &mut node.sent.background;
        let leaving = node.sent.background_leaving;
        match slot.as_ref() {
            Some((_, NodeData::Rectangle(prev))) if prev.color[3] > 0.0 => {
                let cookie = *node
                    .sent
                    .background_leaving
                    .get_or_insert_with(|| self.ids.cookie());
                let clear = NodeData::Rectangle(Rectangle {
                    rect: whole,
                    radii,
                    color: [prev.color[0], prev.color[1], prev.color[2], 0.0],
                    bottom: None,
                    border: None,
                });
                if let Some(target) = clear.channel(Channel::Color) {
                    self.animate(slot, Channel::Color, target, curve(recolor), cookie);
                }
                ids.push(self.send(slot, clear));
            }
            Some((_, NodeData::Rectangle(prev))) if leaving.is_some() => {
                let clear = NodeData::Rectangle(Rectangle {
                    rect: whole,
                    radii,
                    color: prev.color,
                    bottom: None,
                    border: None,
                });
                ids.push(self.send(slot, clear));
            }
            Some((id, _)) => {
                let id = *id;
                *slot = None;
                node.sent.background_leaving = None;
                self.destroy(id);
            }
            None => {
                node.sent.background_leaving = None;
            }
        }
    }

    fn update_wave<M>(&mut self, node: &mut Node<M>, was: Option<[f32; 4]>) {
        // A wave goes on about where the fill is laid out, which changing ends.
        let laid = node
            .sent
            .background
            .as_ref()
            .and_then(|(_, sent)| sent.channel(Channel::Bounds));
        if (node.sent.wave != node.look.wave || node.look.wave.is_some() && was != laid)
            && let Some(target) = laid
        {
            match node.look.wave {
                Some(wave) => {
                    let slot = &mut node.sent.background;
                    self.go_along(slot, Channel::Bounds, target, wave.curve());
                }
                None if node.sent.wave.is_some() => {
                    let slot = &mut node.sent.background;
                    self.go_along(slot, Channel::Bounds, target, curve(Spring::QUICK));
                }
                None => {}
            }
        }
        node.sent.wave = node.look.wave;
    }

    fn send_content<M>(
        &mut self,
        node: &mut Node<M>,
        spring: Option<Spring>,
        ids: &mut Vec<NodeId>,
    ) {
        let content = self.content(node);
        let mut sent = std::mem::take(&mut node.sent.content).into_iter();
        for data in content {
            let mut slot = sent.next();
            let id = if let (None, Some(recolor)) = (spring, self.recolor) {
                self.send_gliding(&mut slot, data, Some(recolor), &[Channel::Color])
            } else {
                self.send_moving(&mut slot, data, spring)
            };
            ids.push(id);
            node.sent.content.extend(slot);
        }
        for (id, _) in sent {
            self.destroy(id);
        }
    }

    pub(super) fn fade_loaded_picture<M>(
        &mut self,
        node: &mut Node<M>,
        drawn: bool,
        opacity: [f32; 4],
    ) {
        if !matches!(node.shown, Shown::Picture(_)) {
            return;
        }
        let loaded = !node.sent.content.is_empty();
        if drawn
            && loaded
            && !node.sent.picture_loaded
            && let Some(fade_spring) = node.look.fade_on_load
            && let Some((_, mut current)) = node.sent.group.clone()
        {
            let target_opacity = current.channel(Channel::Opacity).unwrap_or(opacity);
            current.set_channel(Channel::Opacity, [0.0; 4]);
            self.send(&mut node.sent.group, current);
            self.animate(
                &mut node.sent.group,
                Channel::Opacity,
                target_opacity,
                curve(fade_spring),
                0,
            );
        }
        node.sent.picture_loaded = loaded;
    }

    fn blink<M>(&mut self, node: &mut Node<M>, ids: &mut Vec<NodeId>) {
        let place = node.place;
        let (caret, length) = match &mut node.shown {
            Shown::Entry(field) if node.touched.typing && !field.read_only => {
                (self.caret(field, place), field.text.as_str().len())
            }
            _ => (None, 0),
        };
        let sent = &mut node.sent;
        let Some(caret) = caret else {
            if let Some((id, _)) = sent.caret.take() {
                self.destroy(id);
            }
            sent.blinking_since = None;
            return;
        };
        let moved =
            sent.caret.as_ref().is_none_or(|(_, was)| *was != caret) || sent.caret_text != length;
        sent.caret_text = length;
        let color = match &caret {
            NodeData::Rectangle(rectangle) => rectangle.color,
            _ => unreachable!("a caret is a rectangle"),
        };
        if moved {
            if let Some((id, _)) = sent.caret.take() {
                self.destroy(id);
            }
            let mut slot = None;
            ids.push(self.send_moving(&mut slot, caret, None));
            let blink = Curve::Sweep {
                span: [0.0, 0.0, 0.0, -color[3]],
                travel: BLINK_FADE,
                wait: BLINK_WAIT,
            };
            self.go_along(&mut slot, Channel::Color, color, blink);
            sent.caret = slot;
            sent.blinking_since = Some(self.now);
        } else {
            ids.extend(sent.caret.as_ref().map(|(id, _)| *id));
        }
        let Some(since) = sent.blinking_since else {
            return;
        };
        let until = since + BLINK_FOR;
        if self.now < until {
            self.blinks_until = Some(self.blinks_until.map_or(until, |due| due.min(until)));
        } else {
            sent.blinking_since = None;
            self.go_along(&mut sent.caret, Channel::Color, color, curve(Spring::QUICK));
        }
    }
}

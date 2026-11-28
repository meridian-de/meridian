//! Channels of a node animated, faded and driven along.

use meridian_canvas::{Animation, Channel, Curve, Edit, NodeData, Point};
use meridian_motion::Spring;

use super::{
    DRIVEN, Drawing, Fade, INSENSITIVE, PULSE_DIMS, PULSE_SECONDS, SLIDE_WAIT, Slot, curve,
    posed_as, shut,
};
use crate::tree::{self, Node};

impl Drawing<'_> {
    pub(super) fn animate(
        &mut self,
        slot: &mut Slot,
        channel: Channel,
        target: [f32; 4],
        curve: Curve,
        cookie: u32,
    ) -> bool {
        self.animate_from(slot, channel, target, None, curve, cookie)
    }

    pub(super) fn animate_from(
        &mut self,
        slot: &mut Slot,
        channel: Channel,
        target: [f32; 4],
        velocity: Option<[f32; 4]>,
        curve: Curve,
        cookie: u32,
    ) -> bool {
        let Some((id, sent)) = slot.as_mut() else {
            return false;
        };
        if sent.channel(channel) == Some(target) {
            return false;
        }
        self.edits.push(Edit::Animate(Animation {
            node: *id,
            channel,
            target,
            velocity,
            curve,
            cookie,
        }));
        sent.set_channel(channel, target);
        true
    }

    pub(super) fn arrive(
        &mut self,
        slot: &mut Slot,
        group: &NodeData,
        from: Point,
        grown: (Point, Point),
        spring: Option<Spring>,
    ) {
        let (Some(target), Some(scale)) = (
            group.channel(Channel::Translation),
            group.channel(Channel::Scale),
        ) else {
            return;
        };
        let (translation, grown) = grown;
        let mut away = group.clone();
        away.set_channel(
            Channel::Translation,
            [translation.x + from.x, translation.y + from.y, 0.0, 0.0],
        );
        away.set_channel(Channel::Scale, [grown.x, grown.y, 0.0, 0.0]);
        let turn = group.channel(Channel::Turn).unwrap_or_default();
        away.set_channel(Channel::Turn, [0.0; 4]);
        self.send(slot, away);
        let spring = spring.unwrap_or(Spring::SWIFT);
        self.animate(slot, Channel::Translation, target, curve(spring), 0);
        self.animate(slot, Channel::Scale, scale, curve(spring), 0);
        self.animate(slot, Channel::Turn, turn, curve(spring), 0);
    }

    pub(super) fn shake(&mut self, slot: &mut Slot, target: [f32; 4]) {
        let Some((id, sent)) = slot.as_mut() else {
            return;
        };
        #[expect(clippy::cast_possible_truncation, reason = "a dozen pixels")]
        let swing = [meridian_motion::SWING as f32, 0.0, 0.0, 0.0];
        self.edits.push(Edit::Animate(Animation {
            node: *id,
            channel: Channel::Translation,
            target,
            velocity: None,
            curve: Curve::Shake { swing },
            cookie: 0,
        }));
        sent.set_channel(Channel::Translation, target);
    }

    pub(super) fn go_along(
        &mut self,
        slot: &mut Slot,
        channel: Channel,
        target: [f32; 4],
        curve: Curve,
    ) {
        let Some((id, sent)) = slot.as_mut() else {
            return;
        };
        self.edits.push(Edit::Animate(Animation {
            node: *id,
            channel,
            target,
            velocity: None,
            curve,
            cookie: 0,
        }));
        sent.set_channel(channel, target);
    }

    fn fade(&mut self, slot: &mut Slot, opacity: f32, spring: Spring, cookie: u32) -> bool {
        let target = [opacity, 0.0, 0.0, 0.0];
        self.animate(slot, Channel::Opacity, target, curve(spring), cookie)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "handles each Fade variant's initial channels and animations"
    )]
    pub(super) fn fade_group(
        &mut self,
        slot: &mut Slot,
        group: &mut NodeData,
        drawn: bool,
        fade: Fade,
        zoomed: Option<(Point, Point)>,
    ) -> bool {
        let shown = |channel| group.channel(channel).unwrap_or_default();
        let (translation, scale) = (shown(Channel::Translation), shown(Channel::Scale));
        let clip = group.channel(Channel::Bounds);
        let off = |shift: Point| {
            [
                translation[0] + shift.x,
                translation[1] + shift.y,
                translation[2],
                translation[3],
            ]
        };
        let zoomed = zoomed.map(|(translation, scale)| {
            (
                [translation.x, translation.y, 0.0, 0.0],
                [scale.x, scale.y, 0.0, 0.0],
            )
        });
        match fade {
            Fade::In(spring, _, _) => {
                if !drawn {
                    let mut hidden = group.clone();
                    hidden.set_channel(Channel::Opacity, [0.0; 4]);
                    if let Some((translation, scale)) = zoomed {
                        hidden.set_channel(Channel::Translation, translation);
                        hidden.set_channel(Channel::Scale, scale);
                    }
                    self.send(slot, hidden);
                }
                if zoomed.is_some() {
                    self.animate(slot, Channel::Scale, scale, curve(spring), 0);
                    self.animate(slot, Channel::Translation, translation, curve(spring), 0);
                }
                let opacity = shown(Channel::Opacity)[0];
                self.fade(slot, opacity, spring, 0)
            }
            Fade::Unfold(spring, shift) => {
                if !drawn {
                    let mut hidden = group.clone();
                    hidden.set_channel(Channel::Opacity, [0.0; 4]);
                    hidden.set_channel(Channel::Translation, off(shift));
                    if let Some(clip) = clip {
                        hidden.set_channel(Channel::Bounds, shut(clip));
                    }
                    self.send(slot, hidden);
                }
                if let Some(clip) = clip {
                    self.animate(slot, Channel::Bounds, clip, curve(spring), 0);
                }
                self.animate(slot, Channel::Translation, translation, curve(spring), 0);
                let opacity = shown(Channel::Opacity)[0];
                self.fade(slot, opacity, spring, 0)
            }
            Fade::Out(spring, cookie, _, _) => {
                group.set_channel(Channel::Opacity, [0.0; 4]);
                if let Some((translation, scale)) = zoomed {
                    group.set_channel(Channel::Translation, translation);
                    group.set_channel(Channel::Scale, scale);
                    self.animate(slot, Channel::Scale, scale, curve(spring), 0);
                    self.animate(slot, Channel::Translation, translation, curve(spring), 0);
                }
                self.fade(slot, 0.0, spring, cookie)
            }
            Fade::PoseIn(spring, _, _) => {
                if !drawn && let Some((translation, scale)) = zoomed {
                    let mut hidden = group.clone();
                    hidden.set_channel(Channel::Translation, translation);
                    hidden.set_channel(Channel::Scale, scale);
                    self.send(slot, hidden);
                }
                if zoomed.is_some() {
                    self.animate(slot, Channel::Scale, scale, curve(spring), 0);
                    self.animate(slot, Channel::Translation, translation, curve(spring), 0);
                }
                false
            }
            Fade::PoseOut(spring, _, _) => {
                if let Some((translation, scale)) = zoomed {
                    group.set_channel(Channel::Translation, translation);
                    group.set_channel(Channel::Scale, scale);
                    self.animate(slot, Channel::Scale, scale, curve(spring), 0);
                    self.animate(slot, Channel::Translation, translation, curve(spring), 0);
                }
                false
            }
            Fade::Fold(spring, cookie, shift) => {
                group.set_channel(Channel::Opacity, [0.0; 4]);
                if let Some(clip) = clip {
                    group.set_channel(Channel::Bounds, shut(clip));
                    self.animate(slot, Channel::Bounds, shut(clip), curve(spring), 0);
                }
                group.set_channel(Channel::Translation, off(shift));
                self.animate(slot, Channel::Translation, off(shift), curve(spring), 0);
                self.fade(slot, 0.0, spring, cookie)
            }
            Fade::ChildrenIn | Fade::ChildrenOut(_) => false,
            Fade::Gone(_) => {
                group.set_channel(Channel::Opacity, [0.0; 4]);
                if let Some((translation, scale)) = zoomed {
                    group.set_channel(Channel::Translation, translation);
                    group.set_channel(Channel::Scale, scale);
                }
                false
            }
        }
    }

    pub(super) fn enter_transition<M>(
        &mut self,
        node: &mut Node<M>,
        drawn: bool,
    ) -> Option<Spring> {
        let inherited = self.transition;
        if let Some((spring, key)) = node.look.transition {
            let now = self.now;
            let settling = std::time::Duration::from_millis(spring.settled_millis());
            let began = match node.sent.transition {
                Some((was, began)) if was == key => began,
                _ => drawn.then_some(now),
            };
            let active = began.filter(|began| now.duration_since(*began) < settling);
            node.sent.transition = Some((key, active));
            if active.is_some() {
                self.transition = Some(spring);
            }
        } else {
            node.sent.transition = None;
        }
        inherited
    }

    pub(super) fn go_on<M>(&mut self, node: &mut Node<M>, target: [f32; 4], moved: bool) {
        let slot = &mut node.sent.group;
        if node.sent.leap != node.look.leap {
            match node.look.leap {
                Some(leap) => self.go_along(slot, Channel::Translation, target, leap.curve()),
                None if node.sent.leap.is_some_and(|leap| leap.leaps == 0) => {
                    self.go_along(slot, Channel::Translation, target, curve(Spring::QUICK));
                }
                None => {}
            }
        }
        if node.sent.slide != node.slide || node.slide.is_some() && moved {
            let along = match node.slide {
                Some(slide) => slide.curve(SLIDE_WAIT),
                None => curve(Spring::QUICK),
            };
            self.go_along(slot, Channel::Translation, target, along);
        }
    }

    pub(super) fn drive<M>(&mut self, node: &mut Node<M>, from: [[f32; 4]; 3], mark: usize) {
        let Some((id, _)) = node.sent.group else {
            return;
        };
        let look = &node.look;
        let drive = look.driven.map(|(by, until, pose)| {
            let (translation, scale) = posed_as(look, node.place, pose.offset, pose.scale);
            let opacity = if node.handlers.insensitive() {
                pose.opacity * INSENSITIVE
            } else {
                pose.opacity
            };
            tree::Drive {
                by,
                until,
                from,
                to: [
                    [translation.x, translation.y, 0.0, 0.0],
                    [scale.x, scale.y, 0.0, 0.0],
                    [opacity, 0.0, 0.0, 0.0],
                ],
            }
        });
        let moved: Vec<Channel> = self.edits[mark..]
            .iter()
            .filter_map(|edit| match edit {
                Edit::Animate(animation) if animation.node == id => Some(animation.channel),
                _ => None,
            })
            .collect();
        let was = std::mem::replace(&mut node.sent.drive, drive);
        let (targets, curve) = match drive {
            Some(drive) => (
                drive.to,
                Curve::Driven {
                    by: drive.by,
                    until: drive.until,
                },
            ),
            None if was.is_some() => (from, curve(Spring::QUICK)),
            None => return,
        };
        for (channel, target) in DRIVEN.into_iter().zip(targets) {
            let elsewhere = moved.contains(&channel);
            let again = match drive {
                Some(_) => was != drive || elsewhere,
                None => !elsewhere,
            };
            if again {
                self.edits.push(Edit::Animate(Animation {
                    node: id,
                    channel,
                    target,
                    velocity: None,
                    curve,
                    cookie: 0,
                }));
            }
        }
    }

    pub(super) fn pulse<M>(&mut self, node: &mut Node<M>, opacity: [f32; 4]) {
        let about = node.look.pulse.then_some(opacity);
        if node.sent.pulse == about {
            return;
        }
        let was = std::mem::replace(&mut node.sent.pulse, about);
        let along = match about {
            Some(target) => Curve::Sweep {
                span: [-PULSE_DIMS * target[0], 0.0, 0.0, 0.0],
                travel: PULSE_SECONDS / 2.0,
                wait: 0.0,
            },
            None if was.is_some() => curve(Spring::QUICK),
            None => return,
        };
        self.go_along(&mut node.sent.group, Channel::Opacity, opacity, along);
    }
}

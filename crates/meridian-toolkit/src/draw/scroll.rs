//! Scrolled content, the cut it is seen through and its bars.

use meridian_canvas::{
    Channel, Clip, Curve, Edit, Group, NodeData, NodeId, Point, Rect, Rectangle, limits,
};
use meridian_motion::Spring;
use meridian_style::alpha;

use super::{BAR_FILL, Drawing, SCROLL_FADE, curve, look::thumb_placed};
use crate::{
    tree::{Node, Shown},
    view::Axis,
};

impl Drawing<'_> {
    pub(super) fn scroll<M>(&mut self, node: &mut Node<M>) -> Option<(Curve, Option<f32>)> {
        let Shown::Scroll(scrolled) = &mut node.shown else {
            return None;
        };
        if scrolled.glide.is_none() {
            if std::mem::take(&mut scrolled.snap_glide) {
                self.snap_cancelled_glide(node);
            }
            return None;
        }
        scrolled.snap_glide = false;
        let (Some(glide), Some(content)) = (&mut scrolled.glide, node.children.first_mut()) else {
            return None;
        };
        if let Some(cookie) = glide.cookie {
            for departing in &mut content.departing {
                if departing.slide_out && departing.cookie.is_none() {
                    departing.cookie = Some(cookie);
                }
            }
            return None;
        }
        let target = [
            content.place.x + content.look.offset.x,
            content.place.y + content.look.offset.y,
            0.0,
            0.0,
        ];
        let sent = content
            .sent
            .group
            .as_ref()
            .and_then(|(_, sent)| sent.channel(Channel::Translation));
        if sent.is_none_or(|sent| sent.map(f32::to_bits) == target.map(f32::to_bits)) {
            scrolled.glide = None;
            return None;
        }
        let cookie = self.ids.cookie();
        glide.cookie = Some(cookie);
        for departing in &mut content.departing {
            if departing.slide_out && departing.cookie.is_none() {
                departing.cookie = Some(cookie);
            }
        }
        // The content moves back as the offset grows.
        let velocity = glide.velocity.map(|velocity| match scrolled.axis {
            Axis::Across => [-velocity, 0.0, 0.0, 0.0],
            Axis::Down => [0.0, -velocity, 0.0, 0.0],
        });
        // A finger's place is told with how long ago it put it there.
        let curve = match glide.curve {
            Curve::Follow { .. } => Curve::Follow {
                ago: self
                    .now
                    .saturating_duration_since(glide.since)
                    .as_secs_f32()
                    .min(limits::FOLLOWED_AGO),
            },
            curve => curve,
        };
        content.glide = Some((curve, velocity, cookie));
        Some((curve, glide.velocity))
    }

    fn snap_cancelled_glide<M>(&mut self, node: &Node<M>) {
        let Shown::Scroll(scrolled) = &node.shown else {
            return;
        };
        if let Some(content) = node.children.first()
            && let Some((id, sent)) = content.sent.group.as_ref()
        {
            let target = [
                content.place.x + content.look.offset.x,
                content.place.y + content.look.offset.y,
                0.0,
                0.0,
            ];
            if sent
                .channel(Channel::Translation)
                .map(|v| v.map(f32::to_bits))
                == Some(target.map(f32::to_bits))
            {
                self.snap_translation(*id, sent, scrolled.axis);
            }
        }
        if let Some((id, sent)) = node.sent.bar.group.as_ref() {
            let (translation, _) = thumb_placed(scrolled, node.place);
            let target = [translation.x, translation.y, 0.0, 0.0];
            if sent
                .channel(Channel::Translation)
                .map(|v| v.map(f32::to_bits))
                == Some(target.map(f32::to_bits))
            {
                self.snap_translation(*id, sent, scrolled.axis);
            }
        }
    }

    fn snap_translation(&mut self, id: NodeId, sent: &NodeData, axis: Axis) {
        let Some(mut bumped) = sent.channel(Channel::Translation) else {
            return;
        };
        let idx = match axis {
            Axis::Across => 0,
            Axis::Down => 1,
        };
        bumped[idx] = if bumped[idx] == 0.0 { 1.0 } else { 0.0 };
        let mut interim = sent.clone();
        interim.set_channel(Channel::Translation, bumped);
        // Canvas only clears an active channel motion when the stored value changes.
        self.edits.push(Edit::Node { id, node: interim });
        self.edits.push(Edit::Node {
            id,
            node: sent.clone(),
        });
    }

    pub(super) fn cut<M>(&mut self, node: &mut Node<M>, children: Vec<NodeId>) -> NodeId {
        let (fade, covered_top, covered_bottom, bleed_x, bleed_y) = match &node.shown {
            Shown::Scroll(scrolled) if scrolled.axis == Axis::Across => (
                Point {
                    x: SCROLL_FADE,
                    y: 0.0,
                },
                0.0,
                0.0,
                (0.0, 0.0),
                scrolled.cross_bleed,
            ),
            Shown::Scroll(scrolled) => (
                Point {
                    x: 0.0,
                    y: SCROLL_FADE,
                },
                scrolled.covered,
                scrolled.covered_bottom,
                scrolled.cross_bleed,
                (0.0, 0.0),
            ),
            _ => (Point::default(), 0.0, 0.0, (0.0, 0.0), (0.0, 0.0)),
        };
        let mut radii = node.look.drawn_radii(node.place.width, node.place.height);
        // Cut where what floats over its ends stops, content fades out going
        // under them, and those corners are inside the view.
        if covered_top > 0.0 {
            radii[0] = 0.0;
            radii[1] = 0.0;
        }
        if covered_bottom > 0.0 {
            radii[2] = 0.0;
            radii[3] = 0.0;
        }
        let group = NodeData::Group(Group {
            clip: Some(Clip {
                rect: Rect {
                    x: -bleed_x.0,
                    y: covered_top - bleed_y.0,
                    width: (node.place.width + bleed_x.0 + bleed_x.1).max(0.0),
                    height: (node.place.height - covered_top - covered_bottom
                        + bleed_y.0
                        + bleed_y.1)
                        .max(0.0),
                },
                radii,
                fade,
            }),
            ..Group::default()
        });
        let spring = node.look.spring.or(self.transition);
        let id = self.send_moving(&mut node.sent.cut, group, spring);
        if node.sent.cut_children != children {
            self.edits.push(Edit::Children {
                group: id,
                children: children.clone(),
            });
            node.sent.cut_children = children;
        }
        id
    }

    pub(super) fn bar<M>(
        &mut self,
        node: &mut Node<M>,
        glided: Option<(Curve, Option<f32>)>,
        ids: &mut Vec<NodeId>,
    ) {
        let Shown::Scroll(scrolled) = &node.shown else {
            return;
        };
        let sent = &mut node.sent.bar;
        if !scrolled.has_bar() {
            for (id, _) in [sent.group.take(), sent.fill.take()].into_iter().flatten() {
                self.destroy(id);
            }
            sent.children.clear();
            return;
        }
        let (translation, rect) = thumb_placed(scrolled, node.place);
        let thick = rect.width.min(rect.height);
        let opacity = if scrolled.bar_shows() { 1.0 } else { 0.0 };
        let group = NodeData::Group(Group {
            translation,
            opacity,
            ..Group::default()
        });
        let quick = curve(Spring::QUICK);
        self.animate(
            &mut sent.group,
            Channel::Opacity,
            [opacity, 0.0, 0.0, 0.0],
            quick,
            0,
        );
        // Springs are linear in where they go and how fast, so the thumb
        // glides on the content's curve scaled to its track to stay with it.
        if let Some((curve, velocity)) = glided {
            let shown = match scrolled.axis {
                Axis::Down => node.place.height,
                Axis::Across => node.place.width,
            };
            let ratio = scrolled.thumb_ratio(shown);
            let velocity = velocity.map(|velocity| match scrolled.axis {
                Axis::Down => [0.0, velocity * ratio, 0.0, 0.0],
                Axis::Across => [velocity * ratio, 0.0, 0.0, 0.0],
            });
            let target = [translation.x, translation.y, 0.0, 0.0];
            self.animate_from(
                &mut sent.group,
                Channel::Translation,
                target,
                velocity,
                curve,
                0,
            );
        }
        let group = self.send(&mut sent.group, group);
        let radii = [thick / 2.0; 4];
        let fill = NodeData::Rectangle(Rectangle {
            rect,
            radii,
            color: alpha(self.foreground, BAR_FILL),
            bottom: None,
            border: None,
        });
        let mut children = Vec::new();
        self.send_some(
            &mut sent.fill,
            Some(fill),
            Some(Spring::QUICK),
            &mut children,
        );
        if sent.children != children {
            self.edits.push(Edit::Children {
                group,
                children: children.clone(),
            });
            sent.children = children;
        }
        ids.push(group);
    }
}

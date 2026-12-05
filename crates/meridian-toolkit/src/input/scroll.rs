//! Scrolling by wheel, finger and bar, and how a fling glides to rest.

use std::time::Instant;

use meridian_canvas::{Curve, NodeId};
use meridian_motion::Spring;

use super::{
    DECELERATION, Frame, Held, LATEST, Press, RECENT, TURNING, along,
    hit::{find, id_of, node_of, scrollable, scrollable_across, scrolled, scroller},
};
use crate::{
    tree::{BAR_REST, Glide, Node, Scrolled, Shown},
    view::{Axis, Finger},
};

pub(super) fn stop_glides<M>(node: &mut Node<M>, parent: Frame, at: (f32, f32), now: Instant) {
    let frame = parent.of(node);
    if !frame.may_hold(node, at) {
        return;
    }
    // Pages turning go on to their page, but for what moves them.
    if let Shown::Scroll(scrolled) = &mut node.shown
        && scrolled.paged.is_none()
        && let Some(glide) = scrolled.glide
    {
        let at = glide.at(now);
        if (0.0..=scrolled.most).contains(&at) {
            scrolled.glide = None;
            scrolled.offset = at;
            scrolled.overscroll = 0.0;
        }
    }
    let is_scroll = matches!(node.shown, Shown::Scroll(_));
    let scrolled = frame.within(node);
    for (idx, child) in node.children.iter_mut().enumerate() {
        let child_frame = if idx > 0 && is_scroll {
            frame
        } else {
            scrolled
        };
        stop_glides(child, child_frame, at, now);
    }
}

pub(super) fn wheel<M>(
    root: &mut Node<M>,
    at: (f32, f32),
    (dx, dy): (f32, f32),
    notches: bool,
    across: bool,
    now: Instant,
    pace: f64,
) -> Option<(NodeId, f32)> {
    let id = if across {
        scrollable_across(root, at)?
    } else {
        scrollable(root, at)?
    };
    let shown = shown_of(root, id);
    let scrolled = scrolled(root, id)?;
    scrolled.bar.until = Some(now + BAR_REST);
    // A wheel turning only up and down scrolls what scrolls across, too.
    let by = if scrolled.axis == Axis::Across && dx != 0.0 {
        dx
    } else {
        dy
    };
    if let Some(paged) = &mut scrolled.paged {
        if !notches {
            paged.held = true;
            scrolled.stop(now);
            scrolled.offset = (scrolled.offset + by).clamp(0.0, scrolled.most);
            return Some((id, scrolled.offset));
        }
        // A wheel turning by less than notches turns once it made one.
        paged.notched += by;
        let turned = paged.notched.trunc();
        paged.notched -= turned;
        if turned != 0.0 {
            let last = (scrolled.most / shown.max(1.0)).round();
            let to = (paged.page as f32 + turned.signum()).clamp(0.0, last);
            paged.page = whole_page(to);
            scrolled.glide_to(to * shown, None, now);
            if let Some(glide) = &mut scrolled.glide {
                glide.pace = pace;
            }
        }
        return None;
    }
    let by = if notches {
        by * shown.powf(2.0 / 3.0)
    } else {
        by
    };
    let (from, carried) = scrolled
        .glide
        .map_or((scrolled.offset, 0.0), |glide| glide.state(now));
    let to = (scrolled.offset + by).clamp(0.0, scrolled.most);
    if notches {
        scrolled.glide = Some(Glide {
            from,
            to,
            velocity: None,
            carried,
            pace,
            curve: Curve::Spring {
                response: Spring::QUICK.response as f32,
            },
            since: now,
            cookie: None,
        });
    } else {
        // A touchpad's own motion is smooth already.
        scrolled.glide = None;
    }
    scrolled.offset = to;
    None
}

fn shown_of<M>(root: &Node<M>, id: NodeId) -> f32 {
    find(root, id, Frame::SURFACE).map_or(0.0, |(node, _)| match &node.shown {
        Shown::Scroll(scrolled) => along(scrolled.axis, (node.place.width, node.place.height)),
        _ => 0.0,
    })
}

fn whole_page(page: f32) -> usize {
    page.max(0.0) as usize
}

pub(super) fn scrolls<M: Clone>(
    root: &mut Node<M>,
    press: &mut Press,
    at: Instant,
    told: &mut Vec<M>,
) -> bool {
    match &mut press.held {
        Held::Scroll {
            scroll,
            axis,
            took,
            offset,
            recent,
            pulled,
        } => {
            let along = along(*axis, press.at);
            recent.retain(|(when, _)| at.saturating_duration_since(*when) <= RECENT);
            recent.push((at, along));
            let wanted = *offset - (along - *took);
            if let Some(view) = node_of(root, *scroll) {
                if let Shown::Scroll(scrolled) = &mut view.shown {
                    let to = wanted.clamp(0.0, scrolled.most);
                    let overscroll = if scrolled.paged.is_some() {
                        0.0
                    } else if wanted < 0.0 {
                        rubber_band(wanted)
                    } else if wanted > scrolled.most {
                        rubber_band(wanted - scrolled.most)
                    } else {
                        0.0
                    };
                    // Drawn where the finger had it a like time before each
                    // refresh, which its reports need not come once each.
                    scrolled.glide = Some(Glide {
                        from: scrolled.offset + scrolled.overscroll,
                        to: to + overscroll,
                        velocity: None,
                        carried: 0.0,
                        pace: 1.0,
                        curve: Curve::Follow { ago: 0.0 },
                        since: at,
                        cookie: None,
                    });
                    scrolled.offset = to;
                    scrolled.overscroll = overscroll;
                }
                if let Some((far, pulled_by)) =
                    view.handlers.get().and_then(|h| h.pulled.as_deref())
                    && !*pulled
                    && -wanted >= *far
                {
                    *pulled = true;
                    told.push(pulled_by.clone());
                }
            }
            true
        }
        &mut Held::Thumb {
            scroll,
            axis,
            took,
            offset,
        } => {
            let shown = shown_of(root, scroll);
            if let Some(scrolled) = scrolled(root, scroll) {
                let ratio = scrolled.thumb_ratio(shown);
                if ratio > 0.0 {
                    let by = (along(axis, press.at) - took) / ratio;
                    scrolled.offset = (offset + by).clamp(0.0, scrolled.most);
                }
            }
            true
        }
        _ => false,
    }
}

pub(super) fn scroll_with<M>(
    root: &mut Node<M>,
    press: &mut Press,
    at: Instant,
    now: Instant,
) -> bool {
    let Some((scroll, axis)) = scroller(root, press.target) else {
        return false;
    };
    let Some(scrolled) = scrolled(root, scroll).filter(|scrolled| dragged_by(scrolled, press.by))
    else {
        return false;
    };
    if let Some(paged) = &mut scrolled.paged {
        paged.held = true;
        scrolled.stop(now);
    }
    let offset = scrolled.offset;
    let took = along(axis, press.at);
    press.held = Held::Scroll {
        scroll,
        axis,
        took,
        offset,
        recent: vec![(at, took)],
        pulled: false,
    };
    true
}

fn dragged_by(scrolled: &Scrolled, finger: Finger) -> bool {
    if scrolled.paged.is_some() {
        scrolled.most > 0.0
    } else {
        matches!(finger, Finger::Touch(_))
    }
}

pub(super) fn speed(recent: &[(Instant, f32)], now: Instant) -> f32 {
    let Some(&(last_at, last_pos)) = recent.last() else {
        return 0.0;
    };
    if now.saturating_duration_since(last_at) > LATEST {
        return 0.0;
    }
    let first = recent
        .iter()
        .find(|&&(when, _)| last_at.saturating_duration_since(when) <= LATEST)
        .filter(|&&(when, _)| when < last_at)
        .or_else(|| recent.iter().rev().nth(1));
    let Some(&(first_at, first_pos)) = first else {
        return 0.0;
    };
    let took = last_at.saturating_duration_since(first_at).as_secs_f32();
    if took <= 0.0 {
        return 0.0;
    }
    -(last_pos - first_pos) / took
}

/// Maximum damped displacement when dragging past a scroll view's end.
const OVERSCROLL_LIMIT: f32 = 96.0;

fn rubber_band(over: f32) -> f32 {
    let abs = over.abs();
    let damped = (abs * OVERSCROLL_LIMIT) / (abs + OVERSCROLL_LIMIT * 2.0);
    damped.copysign(over)
}

pub(super) fn fling<M>(root: &mut Node<M>, scroll: NodeId, speed: f32, now: Instant, pace: f64) {
    let Some(scrolled) = scrolled(root, scroll) else {
        return;
    };
    let was_overscroll = std::mem::take(&mut scrolled.overscroll);
    if was_overscroll != 0.0 {
        scrolled.glide = Some(Glide {
            from: scrolled.offset + was_overscroll,
            to: scrolled.offset,
            velocity: None,
            carried: 0.0,
            pace,
            curve: Curve::Spring {
                response: Spring::SWIFT.response as f32,
            },
            since: now,
            cookie: None,
        });
        return;
    }
    let to = (scrolled.offset + speed / DECELERATION).clamp(0.0, scrolled.most);
    if to.to_bits() == scrolled.offset.to_bits() {
        return;
    }
    scrolled.glide = Some(Glide {
        from: scrolled.offset,
        to,
        velocity: Some(speed),
        carried: 0.0,
        pace,
        curve: Curve::Decay { rate: DECELERATION },
        since: now,
        cookie: None,
    });
    scrolled.offset = to;
}

pub(super) fn rest<M>(root: &mut Node<M>, id: NodeId, speed: f32, now: Instant, pace: f64) {
    let shown = shown_of(root, id).max(1.0);
    let Some(scrolled) = scrolled(root, id) else {
        return;
    };
    let (at, last) = (scrolled.offset / shown, (scrolled.most / shown).round());
    let Some(paged) = &mut scrolled.paged else {
        return;
    };
    paged.held = false;
    let rested = paged.page as f32;
    let flung = speed / shown;
    let to = if flung >= TURNING {
        at.floor() + 1.0
    } else if flung <= -TURNING {
        at.ceil() - 1.0
    } else {
        at.round()
    };
    let to = to.clamp(rested - 1.0, rested + 1.0).clamp(0.0, last);
    paged.page = whole_page(to);
    scrolled.glide_to(to * shown, Some(speed), now);
    if let Some(glide) = &mut scrolled.glide {
        glide.pace = pace;
    }
}

/// Has the bars in `node` take `now`, `over` the one under the pointer:
/// when the first still showing goes. A scroll view moves of its own
/// accord, so only views laid out holding such a view are looked in.
pub(super) fn rest_bars<M>(
    node: &mut Node<M>,
    over: Option<NodeId>,
    now: Instant,
) -> Option<Instant> {
    let id = id_of(node);
    let mut due = None;
    if let Shown::Scroll(scrolled) = &mut node.shown {
        let bar = &mut scrolled.bar;
        let hovered = over.is_some() && over == id;
        if bar.hovered && !hovered {
            bar.until = Some(now + BAR_REST);
        }
        bar.hovered = hovered;
        // Shown, it stays until its content has glided where the wheel sent
        // it, and a while after; the glide's end wakes it.
        if scrolled.glide.is_some() && bar.until.is_some() {
            bar.gliding = true;
        } else if std::mem::take(&mut bar.gliding) {
            bar.until = Some(now + BAR_REST);
        }
        if !bar.gliding {
            if bar.until.is_some_and(|until| until <= now) {
                bar.until = None;
            }
            due = bar.until;
        }
    }
    node.children
        .iter_mut()
        .filter(|child| {
            debug_assert!(
                child.restless || !bar_in(child),
                "a scroll bar shows in a view laid out as settled"
            );
            child.restless
        })
        .filter_map(|child| rest_bars(child, over, now))
        .chain(due)
        .min()
}

fn bar_in<M>(node: &Node<M>) -> bool {
    matches!(&node.shown, Shown::Scroll(scrolled) if scrolled.bar.until.is_some()
        || scrolled.bar.hovered
        || scrolled.bar.held
        || scrolled.bar.gliding)
        || node.children.iter().any(bar_in)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use meridian_canvas::Curve;
    use meridian_motion::Spring;

    use super::speed;
    use crate::tree::Glide;

    #[test]
    fn fling_speed_uses_latest_window_and_drops_after_pause() {
        let start = Instant::now();
        // Slow drag for 60 ms followed by a fast 30 ms flick upward (-30 px in 30 ms = 1000 px/s).
        let recent = [
            (start, 200.0),
            (start + Duration::from_millis(60), 194.0),
            (start + Duration::from_millis(75), 179.0),
            (start + Duration::from_millis(90), 164.0),
        ];
        let lift = start + Duration::from_millis(95);
        let fast = speed(&recent, lift);
        assert!(
            (fast - 1000.0).abs() < 1.0,
            "expected ~1000 px/s from last 30 ms, got {fast}"
        );
        // Pausing > 42 ms before lifting yields zero fling speed.
        assert!(speed(&recent, start + Duration::from_millis(145)).abs() < 1e-6);
    }

    #[test]
    fn glide_state_tracks_pace_and_carries_running_velocity() {
        let now = Instant::now();
        let fast = Glide {
            from: 0.0,
            to: 200.0,
            velocity: None,
            carried: 0.0,
            pace: 2.0,
            curve: Curve::Spring {
                response: Spring::QUICK.response as f32,
            },
            since: now,
            cookie: None,
        };
        let normal = Glide { pace: 1.0, ..fast };
        let t = now + Duration::from_millis(50);
        let (fast_at, fast_vel) = fast.state(t);
        let (normal_at, _) = normal.state(t);
        assert!(
            fast_at > normal_at + 10.0,
            "higher pace should advance further: fast={fast_at}, normal={normal_at}"
        );
        assert!(
            fast_vel > 100.0,
            "mid-spring should have positive velocity: {fast_vel}"
        );

        // Interrupting with carried velocity keeps moving faster than starting from rest.
        let chained = Glide {
            from: fast_at,
            to: 400.0,
            velocity: None,
            carried: fast_vel,
            pace: 2.0,
            curve: fast.curve,
            since: t,
            cookie: None,
        };
        let zero_vel = Glide {
            carried: 0.0,
            ..chained
        };
        let t2 = t + Duration::from_millis(20);
        assert!(
            chained.at(t2) > zero_vel.at(t2) + 5.0,
            "carried velocity should avoid mid-wheel stall: chained={}, zero={}",
            chained.at(t2),
            zero_vel.at(t2)
        );
    }
}

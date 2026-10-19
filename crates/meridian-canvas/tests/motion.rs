#![expect(
    clippy::float_cmp,
    reason = "an animation at rest is exactly at its target"
)]

use std::{
    num::NonZeroU32,
    time::{Duration, Instant},
};

use meridian_canvas::{Animation, Channel, Curve, Motion, NodeId};

fn animation(channel: Channel, target: [f32; 4], curve: Curve) -> Animation {
    Animation {
        node: NodeId(NonZeroU32::MIN),
        channel,
        target,
        velocity: None,
        curve,
        cookie: 3,
    }
}

#[test]
fn a_spring_starts_where_it_is_and_comes_to_rest_at_its_target() {
    let now = Instant::now();
    let fade = animation(Channel::Opacity, [0.0; 4], Curve::Spring { response: 0.3 });
    let motion = Motion::new(&fade, [1.0, 0.0, 0.0, 0.0], [0.0; 4], now, 1.0);
    assert_eq!(motion.value(now), [1.0, 0.0, 0.0, 0.0]);
    let halfway = motion.value(now + Duration::from_millis(150))[0];
    assert!(halfway > 0.0 && halfway < 1.0, "{halfway}");
    assert!(!motion.done(now + Duration::from_millis(150)));
    let end = motion.ends();
    assert!(end > now + Duration::from_millis(300) && end < now + Duration::from_secs(1));
    assert_eq!(motion.value(end), [0.0; 4]);
    assert!(motion.done(end));
    assert_eq!(motion.cookie(), 3);
}

#[test]
fn a_spring_keeps_the_velocity_it_had_unless_given_one() {
    let now = Instant::now();
    let slide = animation(
        Channel::Translation,
        [0.0; 4],
        Curve::Spring { response: 0.4 },
    );
    let moving = Motion::new(&slide, [0.0; 4], [500.0, 0.0, 0.0, 0.0], now, 1.0);
    assert!(moving.value(now + Duration::from_millis(20))[0] > 0.0);
    let given = Animation {
        velocity: Some([-500.0, 0.0, 0.0, 0.0]),
        ..slide
    };
    let thrown = Motion::new(&given, [0.0; 4], [500.0, 0.0, 0.0, 0.0], now, 1.0);
    assert!(thrown.value(now + Duration::from_millis(20))[0] < 0.0);
}

#[test]
fn a_decay_goes_fastest_first_and_lands_on_its_target() {
    let now = Instant::now();
    let fling = animation(
        Channel::Translation,
        [100.0, 0.0, 0.0, 0.0],
        Curve::Decay { rate: 4.0 },
    );
    let motion = Motion::new(&fling, [0.0; 4], [0.0; 4], now, 1.0);
    assert!((motion.velocity(now)[0] - 400.0).abs() < 1e-3);
    let after = motion.value(now + Duration::from_millis(250))[0];
    let expected = 100.0 - 100.0 * (-1.0f32).exp();
    assert!((after - expected).abs() < 1e-3, "{after}");
    assert_eq!(motion.value(motion.ends()), [100.0, 0.0, 0.0, 0.0]);
    assert_eq!(motion.velocity(motion.ends()), [0.0; 4]);
}

#[test]
fn a_shake_swings_each_value_its_own_way_about_its_target_and_lands_there() {
    let now = Instant::now();
    let shake = animation(
        Channel::Translation,
        [100.0, 40.0, 0.0, 0.0],
        Curve::Shake {
            swing: [-12.0, 0.0, 0.0, 0.0],
        },
    );
    let motion = Motion::new(&shake, [100.0, 40.0, 0.0, 0.0], [0.0; 4], now, 1.0);
    let first = motion.value(now + Duration::from_micros(67_499));
    assert!((first[0] - 88.0).abs() < 0.01, "{first:?}");
    assert_eq!(first[1], 40.0);
    let back = motion.value(now + Duration::from_micros(157_499))[0];
    assert!((back - 110.0).abs() < 0.01, "{back}");
    assert_eq!(motion.ends(), now + Duration::from_millis(450));
    assert_eq!(motion.value(motion.ends()), [100.0, 40.0, 0.0, 0.0]);
    assert_eq!(motion.velocity(motion.ends()), [0.0; 4]);
}

#[test]
fn every_value_of_a_channel_moves_and_the_rest_stay_0() {
    let now = Instant::now();
    let grow = animation(
        Channel::Bounds,
        [10.0, 20.0, 30.0, 40.0],
        Curve::Spring { response: 0.2 },
    );
    let motion = Motion::new(&grow, [0.0; 4], [0.0; 4], now, 1.0);
    assert_eq!(motion.value(motion.ends()), [10.0, 20.0, 30.0, 40.0]);
    let scale = animation(
        Channel::Scale,
        [2.0, 2.0, 9.0, 9.0],
        Curve::Spring { response: 0.2 },
    );
    let motion = Motion::new(&scale, [1.0, 1.0, 0.0, 0.0], [0.0; 4], now, 1.0);
    assert_eq!(motion.value(motion.ends()), [2.0, 2.0, 0.0, 0.0]);
}

#[test]
fn at_an_infinite_pace_it_is_there_at_once() {
    let now = Instant::now();
    for curve in [
        Curve::Spring { response: 0.4 },
        Curve::Decay { rate: 4.0 },
        Curve::Shake {
            swing: [-12.0, 0.0, 0.0, 0.0],
        },
    ] {
        let slide = animation(Channel::Translation, [80.0, 0.0, 0.0, 0.0], curve);
        let motion = Motion::new(&slide, [0.0; 4], [0.0; 4], now, f64::INFINITY);
        assert!(motion.done(now));
        assert_eq!(motion.value(now), [80.0, 0.0, 0.0, 0.0]);
    }
}

#[test]
fn twice_as_fast_it_arrives_in_half_the_time() {
    let now = Instant::now();
    let fade = animation(Channel::Opacity, [1.0; 4], Curve::Spring { response: 0.4 });
    let usual = Motion::new(&fade, [0.0; 4], [0.0; 4], now, 1.0);
    let quick = Motion::new(&fade, [0.0; 4], [0.0; 4], now, 2.0);
    let (usual, quick) = (usual.ends() - now, quick.ends() - now);
    assert!(
        quick.abs_diff(usual / 2) < Duration::from_millis(30),
        "{quick:?} {usual:?}"
    );
}

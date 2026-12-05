#![expect(
    clippy::float_cmp,
    reason = "an animation at rest is exactly at its target"
)]

use std::{
    num::NonZeroU32,
    time::{Duration, Instant},
};

use meridian_canvas::{Animation, Channel, Curve, Motion, NodeId, Sine};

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
    let end = motion.ends().expect("an end");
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
    let end = motion.ends().expect("an end");
    assert_eq!(motion.value(end), [100.0, 0.0, 0.0, 0.0]);
    assert_eq!(motion.velocity(end), [0.0; 4]);
}

#[test]
fn decay_keeps_physical_speed_across_pace_clamps_cleanly_at_edge_and_settles_by_pixels() {
    let now = Instant::now();
    // Raising animation pace must not boost initial finger fling velocity.
    let unclamped = animation(
        Channel::Translation,
        [100.0, 0.0, 0.0, 0.0],
        Curve::Decay { rate: 4.0 },
    );
    let normal = Motion::new(&unclamped, [0.0; 4], [0.0; 4], now, 1.0);
    let mobile = Motion::new(&unclamped, [0.0; 4], [0.0; 4], now, 4.0 / 3.0);
    assert!((mobile.velocity(now)[0] - normal.velocity(now)[0]).abs() < 1e-3);
    assert_eq!(mobile.ends(), normal.ends());

    // Short pixel nudges settle much earlier than 1.73 s (relative 0.001).
    let nudge = animation(
        Channel::Translation,
        [20.0, 0.0, 0.0, 0.0],
        Curve::Decay { rate: 4.0 },
    );
    let nudge_motion = Motion::new(&nudge, [0.0; 4], [0.0; 4], now, 1.0);
    let nudge_dur = nudge_motion.ends().expect("ends") - now;
    assert!(
        nudge_dur < Duration::from_secs(1),
        "20 px nudge should settle in ~0.92 s, got {nudge_dur:?}"
    );

    // Clamping target at an edge preserves full initial velocity and lands on the edge.
    let clamped = Animation {
        velocity: Some([2400.0, 0.0, 0.0, 0.0]),
        ..animation(
            Channel::Translation,
            [1000.0, 0.0, 0.0, 0.0],
            Curve::Decay { rate: 4.0 },
        )
    };
    let edge = Motion::new(&clamped, [800.0, 0.0, 0.0, 0.0], [0.0; 4], now, 1.0);
    assert!((edge.velocity(now)[0] - 2400.0).abs() < 1e-2);
    let hit = edge.ends().expect("edge hit") - now;
    assert!(
        hit > Duration::from_millis(95) && hit < Duration::from_millis(110),
        "expected ~101 ms hit time, got {hit:?}"
    );
    assert_eq!(edge.value(now + hit), [1000.0, 0.0, 0.0, 0.0]);
    assert_eq!(edge.velocity(now + hit), [0.0; 4]);
}

#[test]
fn decay_handles_non_finite_and_tiny_rate_inputs_without_panicking() {
    let now = Instant::now();
    for (rate, velocity) in [
        (0.0, None),
        (-2.0, None),
        (f32::NAN, None),
        (f32::MIN_POSITIVE, None),
        (4.0, Some([f32::NAN, 0.0, 0.0, 0.0])),
        (4.0, Some([f32::INFINITY, 0.0, 0.0, 0.0])),
    ] {
        let anim = Animation {
            velocity,
            ..animation(
                Channel::Translation,
                [100.0, 0.0, 0.0, 0.0],
                Curve::Decay { rate },
            )
        };
        let motion = Motion::new(&anim, [0.0; 4], [0.0; 4], now, 1.0);
        let value = motion.value(now);
        assert!(
            value[0].is_finite(),
            "rate={rate} vel={velocity:?}: {value:?}"
        );
    }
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
    let end = motion.ends().expect("an end");
    assert_eq!(end, now + Duration::from_millis(450));
    assert_eq!(motion.value(end), [100.0, 40.0, 0.0, 0.0]);
    assert_eq!(motion.velocity(end), [0.0; 4]);
}

#[test]
fn a_leap_goes_on_until_told_after_how_many_leaps_to_land() {
    let now = Instant::now();
    let leap = |leaps| {
        animation(
            Channel::Translation,
            [0.0, 30.0, 0.0, 0.0],
            Curve::Leap {
                height: [0.0, -10.0, 0.0, 0.0],
                period: 0.5,
                leaps,
            },
        )
    };
    let mut motion = Motion::new(&leap(0), [0.0, 30.0, 0.0, 0.0], [0.0; 4], now, 1.0);
    let top = motion.value(now + Duration::from_millis(1250));
    assert!((top[1] - 20.0).abs() < 1e-3, "{top:?}");
    assert_eq!(motion.ends(), None);
    assert!(!motion.done(now + Duration::from_mins(1)));
    // Told to land after one leap well into the third, it finishes that.
    assert!(motion.amend(&leap(1), now + Duration::from_millis(1100)));
    assert_eq!(motion.ends(), Some(now + Duration::from_millis(1500)));
    assert_eq!(
        motion.value(now + Duration::from_millis(1500)),
        [0.0, 30.0, 0.0, 0.0]
    );
    let other = animation(
        Channel::Translation,
        [0.0, 30.0, 0.0, 0.0],
        Curve::Leap {
            height: [0.0, -20.0, 0.0, 0.0],
            period: 0.5,
            leaps: 1,
        },
    );
    assert!(!motion.amend(&other, now), "a leap of another height");
}

const SINE: Sine = Sine {
    frequency: 4.0,
    amplitude: 0.25,
    phase: 0.5,
};

#[test]
fn a_sweep_goes_to_its_far_end_and_back_until_it_is_replaced() {
    let now = Instant::now();
    let sweep = animation(
        Channel::Translation,
        [0.0, 5.0, 0.0, 0.0],
        Curve::Sweep {
            span: [-30.0, 0.0, 0.0, 0.0],
            travel: 1.0,
            wait: 0.5,
        },
    );
    let motion = Motion::new(&sweep, [0.0, 5.0, 0.0, 0.0], [0.0; 4], now, 1.0);
    let at = |millis| motion.value(now + Duration::from_millis(millis));
    assert_eq!(at(250), [0.0, 5.0, 0.0, 0.0]);
    assert!((at(1000)[0] + 15.0).abs() < 1e-3, "{:?}", at(1000));
    assert!((at(1750)[0] + 30.0).abs() < 1e-3, "{:?}", at(1750));
    assert!(at(3250)[0].abs() < 1e-3, "{:?}", at(3250));
    assert_eq!(motion.ends(), None);
    assert!(!motion.done(now + Duration::from_mins(1)));
}

#[test]
fn a_wave_goes_about_its_target_as_its_sines_add_up_until_it_is_replaced() {
    let now = Instant::now();
    let wave = animation(
        Channel::Opacity,
        [0.5, 0.0, 0.0, 0.0],
        Curve::Wave {
            swing: [0.4, 0.0, 0.0, 0.0],
            sines: [SINE; 3],
        },
    );
    let motion = Motion::new(&wave, [0.5, 0.0, 0.0, 0.0], [0.0; 4], now, 1.0);
    let later = 2.0_f32;
    let expected = 0.5 + 0.4 * 3.0 * 0.25 * (4.0 * later + 0.5).sin();
    let value = motion.value(now + Duration::from_secs_f32(later))[0];
    assert!((value - expected).abs() < 1e-3, "{value} {expected}");
    assert_eq!(motion.ends(), None);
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
    let end = motion.ends().expect("an end");
    assert_eq!(motion.value(end), [10.0, 20.0, 30.0, 40.0]);
    let scale = animation(
        Channel::Scale,
        [2.0, 2.0, 9.0, 9.0],
        Curve::Spring { response: 0.2 },
    );
    let motion = Motion::new(&scale, [1.0, 1.0, 0.0, 0.0], [0.0; 4], now, 1.0);
    let end = motion.ends().expect("an end");
    assert_eq!(motion.value(end), [2.0, 2.0, 0.0, 0.0]);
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
        Curve::Leap {
            height: [-12.0, 0.0, 0.0, 0.0],
            period: 0.7,
            leaps: 0,
        },
        Curve::Sweep {
            span: [-12.0, 0.0, 0.0, 0.0],
            travel: 0.7,
            wait: 1.0,
        },
        Curve::Wave {
            swing: [-12.0, 0.0, 0.0, 0.0],
            sines: [SINE; 3],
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
    let ends = |motion: &Motion| motion.ends().expect("an end") - now;
    let (usual, quick) = (ends(&usual), ends(&quick));
    assert!(
        quick.abs_diff(usual / 2) < Duration::from_millis(30),
        "{quick:?} {usual:?}"
    );
}

/// The values a channel a finger moves down 5 px every 8 ms, at 125 Hz, is
/// drawn at on a display refreshing at 144 Hz, each refresh drawn for 4 ms
/// after its frame started, and when its motion ends.
fn followed(places: u32) -> (Vec<f32>, Instant, Motion) {
    let start = Instant::now();
    let report = Duration::from_millis(8);
    let refresh = Duration::from_secs_f64(1.0 / 144.0);
    let lead = Duration::from_millis(4);
    let place = |index: u32| {
        animation(
            Channel::Translation,
            [0.0, 5.0 * index as f32, 0.0, 0.0],
            Curve::Follow { ago: 0.0 },
        )
    };
    let mut motion = Motion::new(&place(0), [0.0; 4], [0.0; 4], start, 1.0);
    let mut told = 1;
    let mut drawn = Vec::new();
    let mut shown = start + refresh;
    while shown < start + report * (places + 4) {
        // Each frame takes the places reported by its start.
        while told < places && start + report * told + lead <= shown {
            assert!(motion.amend(&place(told), start + report * told));
            told += 1;
        }
        motion.drawn_at(shown);
        drawn.push(motion.value(shown)[1]);
        shown += refresh;
    }
    (drawn, start + report * (places - 1), motion)
}

#[test]
fn a_finger_s_places_are_drawn_evenly_at_a_display_refreshing_more_often() {
    let (drawn, _, _) = followed(40);
    // Past its first places, while the finger moves at 625 px a second, a
    // refresh 6.94 ms on moves it 4.34 px: none stands still, none leaps.
    let steps: Vec<f32> = drawn
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .skip(8)
        .take(30)
        .collect();
    for step in &steps {
        assert!((step - 4.34).abs() < 0.2, "steps {steps:?}");
    }
}

#[test]
fn a_finger_that_rests_leaves_its_channel_at_the_last_place() {
    let (drawn, last, motion) = followed(10);
    let end = motion.ends().expect("it rests");
    assert!(
        end > last && end < last + Duration::from_millis(60),
        "{:?}",
        end - last
    );
    assert_eq!(motion.value(end), [0.0, 45.0, 0.0, 0.0]);
    assert!(drawn.iter().all(|value| *value <= 45.0 + 2.5), "{drawn:?}");
    assert_eq!(motion.velocity(end), [0.0, 625.0, 0.0, 0.0]);
}

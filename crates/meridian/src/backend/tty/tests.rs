use std::time::{Duration, Instant};

use super::super::rhythm::Rhythm;
use super::{
    flips::{cadence_for, flip_shown_timestamp},
    pacing::hitch,
    render::select_frame_elements,
};

#[test]
fn async_flip_with_stale_vblank_timestamp_falls_back_to_receipt_time() {
    let clock_now = Duration::from_secs(100);
    let received = Instant::now();
    let frame_started = received
        .checked_sub(Duration::from_millis(1))
        .expect("frame started before receipt");
    let stale_vblank = clock_now.saturating_sub(Duration::from_millis(5));
    assert_eq!(
        flip_shown_timestamp(stale_vblank, clock_now, received, frame_started, true, true),
        (received, false)
    );
    // Synchronous flips preserve their hardware vblank timestamp.
    let expected_vblank = received
        .checked_sub(Duration::from_millis(5))
        .expect("vblank before receipt");
    assert_eq!(
        flip_shown_timestamp(
            stale_vblank,
            clock_now,
            received,
            frame_started,
            true,
            false
        ),
        (expected_vblank, true)
    );
    let mid_frame_vblank = clock_now.saturating_sub(Duration::from_micros(600));
    let committed_at = received
        .checked_sub(Duration::from_micros(400))
        .expect("commit before receipt");
    assert_eq!(
        flip_shown_timestamp(
            mid_frame_vblank,
            clock_now,
            received,
            committed_at,
            true,
            true
        ),
        (received, false)
    );
    // Async flips carrying a current timestamp retain HwClock.
    let fresh = clock_now.saturating_sub(Duration::from_micros(200));
    let expected_fresh = received
        .checked_sub(Duration::from_micros(200))
        .expect("fresh before receipt");
    assert_eq!(
        flip_shown_timestamp(fresh, clock_now, received, frame_started, true, true),
        (expected_fresh, true)
    );
}

#[test]
fn vrr_steady_90hz_reports_no_hitch_on_pace_and_counts_real_drops() {
    let hz144 = Duration::from_nanos(6_944_444);
    let hz90 = Duration::from_nanos(11_111_111);
    let lead = Some(Duration::from_micros(2_500));
    let start = Instant::now();
    let mut rhythm = Rhythm::default();
    for step in 0..=4 {
        rhythm.shown(start + hz90 * step, 1);
    }
    let flipped = start + hz90 * 4;
    let cadence = cadence_for(&rhythm, true, true, lead, hz144);
    assert_eq!(cadence, hz90);
    // An early wakeup before flipped + min_period does not flag an on-pace 90 Hz flip.
    let early_ask = Some(flipped + Duration::from_millis(1));
    assert_eq!(
        hitch(
            flipped + hz90,
            Some(flipped),
            early_ask,
            None,
            hz144,
            cadence
        ),
        None
    );
    // A real drop past the steady 90 Hz cadence still counts as skipped.
    assert_eq!(
        hitch(
            flipped + hz90 + hz144,
            Some(flipped),
            early_ask,
            None,
            hz144,
            cadence
        ),
        Some((hz144, 1))
    );
    // Slow compositor lead disables steady-cadence suppression.
    assert_eq!(
        cadence_for(&rhythm, true, true, Some(hz144 * 2), hz144),
        hz144
    );
}

#[test]
fn select_frame_elements_preserves_painted_when_needed_and_clears_cursor_on_drain() {
    use crate::geometry::Rectangle;
    use crate::scene::{Draw, Element, Id};

    let solid = |id| {
        Element::new(
            id,
            Rectangle::new((0, 0).into(), (10, 10).into()),
            Draw::Solid([1.0, 0.0, 0.0, 1.0]),
        )
    };
    let (cursor, window) = (Id::new(), Id::new());

    let mut kept = crate::render::Painted {
        elements: vec![solid(cursor), solid(window)],
        cursor: 0..1,
        wallpaper: 2,
    };
    let frame_ids: Vec<Id> = select_frame_elements(&mut kept, false, true)
        .into_iter()
        .map(|el| el.id)
        .collect();
    assert_eq!(frame_ids, vec![cursor, window]);
    let capture_ids: Vec<Id> = kept.without_cursor().into_iter().map(|el| el.id).collect();
    assert_eq!(capture_ids, vec![window]);

    let mut drained = crate::render::Painted {
        elements: vec![solid(cursor), solid(window)],
        cursor: 0..1,
        wallpaper: 2,
    };
    let frame_ids: Vec<Id> = select_frame_elements(&mut drained, false, false)
        .into_iter()
        .map(|el| el.id)
        .collect();
    assert_eq!(frame_ids, vec![cursor, window]);
    assert!(drained.elements.is_empty());
    assert_eq!(drained.cursor, 0..0);
    assert_eq!(drained.wallpaper, 0);
    assert!(drained.without_cursor().is_empty());

    let mut on_plane = crate::render::Painted {
        elements: vec![solid(cursor), solid(window)],
        cursor: 0..1,
        wallpaper: 2,
    };
    let frame_ids: Vec<Id> = select_frame_elements(&mut on_plane, true, false)
        .into_iter()
        .map(|el| el.id)
        .collect();
    assert_eq!(frame_ids, vec![window]);
    assert_eq!(on_plane.elements.len(), 2);
    assert_eq!(on_plane.cursor, 0..1);
}

use super::{
    cursor::{cursor_size_for, cursor_sizes, unheld_cursor_moved},
    direct::direct_source_rect,
    *,
};
use crate::geometry::Buffer;

#[test]
fn a_cursor_plane_has_the_smallest_buffers_holding_the_cursor() {
    let sizes = cursor_sizes((512, 512));
    assert_eq!(sizes, [(64, 64), (128, 128), (256, 256), (512, 512)]);
    assert_eq!(cursor_sizes((64, 64)), [(64, 64)]);
    assert_eq!(cursor_sizes((256, 128)), [(64, 64), (256, 128)]);
    let area = |w, h| Size::<i32, Physical>::from((w, h));
    assert_eq!(
        cursor_size_for(&sizes, area(48, 48), Transform::_270),
        Some((64, 64))
    );
    assert_eq!(
        cursor_size_for(&sizes, area(65, 30), Transform::Normal),
        Some((128, 128))
    );
    assert_eq!(
        cursor_size_for(&sizes, area(600, 10), Transform::Normal),
        None
    );
    // A size the card turned down is left out.
    let kept = [(128, 128), (512, 512)];
    assert_eq!(
        cursor_size_for(&kept, area(48, 48), Transform::Normal),
        Some((128, 128))
    );
    // The card's own size, not square, held turned.
    let wide = [(256, 128)];
    assert_eq!(
        cursor_size_for(&wide, area(100, 200), Transform::_90),
        Some((256, 128))
    );
    assert_eq!(
        cursor_size_for(&wide, area(100, 200), Transform::Normal),
        None
    );
}

#[test]
fn a_cursor_is_where_a_turned_display_shows_the_pixels_drawn_into_it() {
    let panel = Size::<i32, Physical>::from((1800, 2880));
    let side = Size::<i32, Physical>::from((64, 48));
    let turns = [
        Transform::Normal,
        Transform::_90,
        Transform::_180,
        Transform::_270,
        Transform::Flipped,
        Transform::Flipped90,
        Transform::Flipped180,
        Transform::Flipped270,
    ];
    for turn in turns {
        let shown = turn.transform_size(panel);
        let drawn = turn.transform_size(side);
        for at in [(-6, -2), (0, 0), (700, 300), (shown.w - 10, shown.h - 5)] {
            let at = Point::<i32, Physical>::from(at);
            let placed = on_panel(at, drawn, turn, panel);
            for corner in [(0, 0), (drawn.w, 0), (0, drawn.h), (drawn.w, drawn.h)] {
                let corner = Point::<i32, Physical>::from(corner);
                let whole = turn.invert().transform_point_in(at + corner, &shown);
                let within = turn.invert().transform_point_in(corner, &drawn);
                assert_eq!(
                    whole,
                    placed + within,
                    "{turn:?} at {at:?}, corner {corner:?}"
                );
            }
        }
    }
}

#[test]
fn a_window_on_a_plane_of_a_turned_display_is_where_the_panel_shows_it() {
    let panel = Size::<i32, Physical>::from((1800, 2880));
    // A 16:9 picture filling the width of the display, held landscape.
    let letterboxed = Rectangle::<i32, Physical>::new((0, 90).into(), (2880, 1620).into());
    for turn in [Transform::_90, Transform::_270] {
        assert_eq!(
            on_panel_area(letterboxed, turn, panel),
            Rectangle::new((90, 0).into(), (1620, 2880).into()),
            "{turn:?}"
        );
    }
    let window = Rectangle::<i32, Physical>::new((700, 300).into(), (640, 360).into());
    for turn in [
        Transform::Normal,
        Transform::_90,
        Transform::_180,
        Transform::_270,
    ] {
        let placed = on_panel_area(window, turn, panel);
        assert_eq!(placed.loc, on_panel(window.loc, window.size, turn, panel));
        assert_eq!(placed.size, turn.transform_size(window.size));
    }
}

#[test]
fn a_cursor_on_a_display_not_turned_is_where_it_is_drawn() {
    let at = Point::<i32, Physical>::from((-6, 40));
    let side = Size::from((64, 64));
    assert_eq!(
        on_panel(at, side, Transform::Normal, Size::from((2880, 1800))),
        at
    );
}

#[test]
fn direct_scanout_crops_fractional_scale_one_pixel_overshoot_for_1_to_1() {
    let whole_1440 = Rectangle::<i32, Physical>::from_size((2560, 1440).into());
    let buf_1440 = Size::<i32, Buffer>::from((2561, 1440));
    assert_eq!(
        direct_source_rect(
            Rectangle::from_size((2561, 1440).into()),
            whole_1440,
            Rectangle::from_size(buf_1440.to_f64()),
            buf_1440,
            Transform::Normal,
        ),
        Some([0, 0, 2560 << 16, 1440 << 16]),
        "2560x1440 @ 1.5 fractional overshoot must crop to 2560x1440"
    );

    let whole_2880 = Rectangle::<i32, Physical>::from_size((2880, 1800).into());
    let buf_2880_normal = Size::<i32, Buffer>::from((2881, 1801));
    assert_eq!(
        direct_source_rect(
            Rectangle::from_size((2881, 1801).into()),
            whole_2880,
            Rectangle::from_size(buf_2880_normal.to_f64()),
            buf_2880_normal,
            Transform::Normal,
        ),
        Some([0, 0, 2880 << 16, 1800 << 16]),
        "2880x1800 @ 1.75 unturned overshoot must crop to 2880x1800"
    );

    let buf_2880_turned = Size::<i32, Buffer>::from((1801, 2881));
    assert_eq!(
        direct_source_rect(
            Rectangle::from_size((2881, 1801).into()),
            whole_2880,
            Rectangle::from_size(buf_2880_turned.to_f64()),
            buf_2880_turned,
            Transform::_270,
        ),
        Some([1 << 16, 0, 1800 << 16, 2880 << 16]),
        "2880x1800 @ 1.75 turned 270 overshoot must crop the bottom row at bx=0"
    );

    // Exact match keeps scaled fullscreen buffers working unchanged.
    let buf_720 = Size::<i32, Buffer>::from((1280, 720));
    assert_eq!(
        direct_source_rect(
            whole_1440,
            whole_1440,
            Rectangle::from_size(buf_720.to_f64()),
            buf_720,
            Transform::Normal,
        ),
        Some([0, 0, 1280 << 16, 720 << 16]),
    );

    // Larger overshoot, offset origin, undersized geometry, or cropped src are rejected.
    assert_eq!(
        direct_source_rect(
            Rectangle::from_size((2562, 1440).into()),
            whole_1440,
            Rectangle::from_size((2562.0, 1440.0).into()),
            (2562, 1440).into(),
            Transform::Normal,
        ),
        None
    );
    assert_eq!(
        direct_source_rect(
            Rectangle::new((1, 0).into(), (2560, 1440).into()),
            whole_1440,
            Rectangle::from_size((2560.0, 1440.0).into()),
            (2560, 1440).into(),
            Transform::Normal,
        ),
        None
    );
    assert_eq!(
        direct_source_rect(
            Rectangle::from_size((2559, 1440).into()),
            whole_1440,
            Rectangle::from_size((2559.0, 1440.0).into()),
            (2559, 1440).into(),
            Transform::Normal,
        ),
        None
    );
}

#[test]
fn vrr_transition_resets_async_flip_refusal() {
    let fixed = Signal::default();
    let mut variable = fixed.clone();
    variable.vrr = true;
    assert!(!fixed.resets_async_refusal(&fixed));
    assert!(variable.resets_async_refusal(&fixed));
    assert!(fixed.resets_async_refusal(&variable));
}

#[test]
fn transient_kms_errors_are_not_treated_as_permanent_refusals() {
    let call = |errno| KmsError::Call("checking", std::io::Error::from_raw_os_error(errno));
    assert!(is_transient_kms_error(&call(libc::EBUSY)));
    assert!(is_transient_kms_error(&call(libc::EAGAIN)));
    assert!(is_transient_kms_error(&call(libc::EINTR)));
    assert!(is_transient_kms_error(&call(libc::ENOMEM)));
    assert!(!is_transient_kms_error(&call(libc::EINVAL)));
    assert!(!is_transient_kms_error(&call(libc::ENOSPC)));
    assert!(!is_transient_kms_error(&KmsError::Missing("modifier")));
}

#[test]
fn direct_scanout_accepts_pre_cropped_one_pixel_overshoot_source() {
    let whole_2880 = Rectangle::<i32, Physical>::from_size((2880, 1800).into());
    let buf = Size::<i32, Buffer>::from((2881, 1801));
    assert_eq!(
        direct_source_rect(
            whole_2880,
            whole_2880,
            Rectangle::from_size((2880.0, 1800.0).into()),
            buf,
            Transform::Normal,
        ),
        Some([0, 0, 2880 << 16, 1800 << 16]),
    );
    assert_eq!(
        direct_source_rect(
            whole_2880,
            whole_2880,
            Rectangle::from_size((2878.0, 1800.0).into()),
            buf,
            Transform::Normal,
        ),
        None,
    );
}

#[test]
fn atomic_test_only_is_skipped_only_when_proven_layout_is_unchanged() {
    let steady = LayoutCheck {
        proven: true,
        failing: false,
        modeset: false,
        cursor_changed: false,
        overlays_changed: false,
        signal_same: true,
        immediate_same: true,
        primary_proven: true,
    };
    assert!(steady.can_skip());
    assert!(
        !(LayoutCheck {
            proven: false,
            ..steady
        })
        .can_skip()
    );
    assert!(
        !(LayoutCheck {
            failing: true,
            ..steady
        })
        .can_skip()
    );
    assert!(
        !(LayoutCheck {
            modeset: true,
            ..steady
        })
        .can_skip()
    );
    assert!(
        !(LayoutCheck {
            cursor_changed: true,
            ..steady
        })
        .can_skip()
    );
    assert!(
        !(LayoutCheck {
            overlays_changed: true,
            ..steady
        })
        .can_skip()
    );
    assert!(
        !(LayoutCheck {
            signal_same: false,
            ..steady
        })
        .can_skip()
    );
    assert!(
        !(LayoutCheck {
            immediate_same: false,
            ..steady
        })
        .can_skip()
    );
    assert!(
        !(LayoutCheck {
            primary_proven: false,
            ..steady
        })
        .can_skip()
    );
}

#[test]
fn unheld_cursor_commit_records_timestamp_only_when_shown_and_moved() {
    let at = Instant::now();
    assert_eq!(unheld_cursor_moved(true, true, true, at), Some(at));
    assert_eq!(unheld_cursor_moved(false, true, true, at), None);
    assert_eq!(unheld_cursor_moved(true, false, true, at), None);
    assert_eq!(unheld_cursor_moved(true, true, false, at), None);
}

#[test]
fn pending_failure_action_classifies_transient_async_direct_and_layout_errors() {
    let make = |primary_only, immediate| Pending {
        at: Instant::now(),
        what: String::new(),
        fences: Vec::new(),
        serial: 1,
        primary_only,
        immediate,
    };
    let busy = KmsError::Call("commit", std::io::Error::from_raw_os_error(libc::EBUSY));
    let invalid = KmsError::Call("commit", std::io::Error::from_raw_os_error(libc::EINVAL));

    assert_eq!(
        make(true, true).failure_action(&busy),
        FailureAction::Transient
    );
    assert_eq!(
        make(true, false).failure_action(&busy),
        FailureAction::Transient
    );
    assert_eq!(
        make(true, true).failure_action(&invalid),
        FailureAction::RefuseAsync
    );
    assert_eq!(
        make(true, false).failure_action(&invalid),
        FailureAction::RefuseDirect
    );
    assert_eq!(
        make(false, false).failure_action(&invalid),
        FailureAction::RetryLayout
    );
}

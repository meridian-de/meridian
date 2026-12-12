//! Integration tests for the GPU-rendered [`levels`] bar meter.

use std::cell::Cell;

use meridian_toolkit::{
    App, Body, Context, LevelsHandle, Page, WidgetLayout, levels, paint, testing::AppDriver,
};

struct MeterApp {
    handle: LevelsHandle,
    body_builds: Cell<usize>,
}

impl App for MeterApp {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn body(&self, _cx: &Context) -> Body<()> {
        self.body_builds.set(self.body_builds.get() + 1);
        let meter = levels(&self.handle)
            .spacing(3.0)
            .radius(2.0)
            .min_bar_height(3.0)
            .color(paint::ACCENT)
            .track_color(paint::CARD)
            .peak_markers(true)
            .peak_color(paint::WARNING)
            .min_size(240.0, 64.0);
        Body::page(Page::new(meter).title("Levels"))
    }
}

#[test]
fn levels_updates_in_place_without_rebuilding_app_body() {
    let handle = LevelsHandle::new(8);
    let mut app = AppDriver::new(|_| MeterApp {
        handle: handle.clone(),
        body_builds: Cell::new(0),
    });
    let before = app.with(|state| state.body_builds.get());
    assert!(before >= 1);

    handle.set(&[0.2, 0.5, 0.9, 0.4, 0.7, 0.1, 0.3, 0.6]);
    app.settle();
    assert_eq!(app.with(|state| state.body_builds.get()), before);

    handle.set(&[0.95, 0.1, 0.2, 0.8, 0.0, 0.4, 0.5, 1.0]);
    app.settle();
    assert_eq!(app.with(|state| state.body_builds.get()), before);

    handle.clear();
    app.settle();
    assert_eq!(app.with(|state| state.body_builds.get()), before);
    assert!(handle.values().iter().all(|&v| v == 0.0));
}

#[test]
fn levels_clamps_out_of_range_and_non_finite_samples() {
    let handle = LevelsHandle::new(4);
    handle.set(&[-0.5, 1.8, f32::NAN, f32::INFINITY]);
    let values = handle.values();
    assert_eq!(values.len(), 4);
    assert!(values[0].abs() < f32::EPSILON);
    assert!((values[1] - 1.0).abs() < f32::EPSILON);
    assert!(values[2].abs() < f32::EPSILON);
    assert!(values[3].abs() < f32::EPSILON);
}

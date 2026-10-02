//! The displays that are on, drawn where they stand to each other, to be
//! dragged into place. A display let go of moves next to the nearest one.

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gdk, graphene};
use meridian_displays::arrangement::Setup;

const PADDING: f32 = 16.0;
const HEIGHT: i32 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Area {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Area {
    fn of(setup: &Setup) -> Self {
        Self {
            x: setup.x,
            y: setup.y,
            width: setup.logical_width(),
            height: setup.logical_height(),
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }
}

#[derive(Clone, Copy, Debug)]
struct Fit {
    scale: f32,
    x: f32,
    y: f32,
}

impl Default for Fit {
    fn default() -> Self {
        Self {
            scale: 1.0,
            x: 0.0,
            y: 0.0,
        }
    }
}

impl Fit {
    fn rect(&self, area: Area) -> graphene::Rect {
        graphene::Rect::new(
            self.x + area.x as f32 * self.scale,
            self.y + area.y as f32 * self.scale,
            area.width as f32 * self.scale,
            area.height as f32 * self.scale,
        )
    }
}

#[derive(Clone, Copy)]
struct Drag {
    index: usize,
    x: i32,
    y: i32,
    /// Held while dragging, so the view does not rescale under the pointer.
    fit: Fit,
}

mod imp {
    use std::cell::{Cell, RefCell};

    use adw::{prelude::*, subclass::prelude::*};

    use super::{Drag, HEIGHT, Setup};

    #[derive(Default)]
    pub struct Arrangement {
        pub setups: RefCell<Vec<Setup>>,
        pub primary: RefCell<Option<String>>,
        pub(super) dragging: Cell<Option<Drag>>,
        #[expect(
            clippy::type_complexity,
            reason = "a callback set once, read in one place"
        )]
        pub moved: RefCell<Option<Box<dyn Fn(Vec<Setup>)>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Arrangement {
        const NAME: &'static str = "MeridianArrangement";
        type Type = super::Arrangement;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Arrangement {
        fn constructed(&self) {
            self.parent_constructed();
            let widget = self.obj();
            widget.add_css_class("card");
            let drag = gtk::GestureDrag::new();
            drag.connect_drag_begin(glib::clone!(
                #[weak]
                widget,
                move |_, x, y| widget.begin(x, y)
            ));
            drag.connect_drag_update(glib::clone!(
                #[weak]
                widget,
                move |_, x, y| widget.drag(x, y)
            ));
            drag.connect_drag_end(glib::clone!(
                #[weak]
                widget,
                move |_, _, _| widget.drop()
            ));
            widget.add_controller(drag);
            adw::StyleManager::default().connect_accent_color_notify(glib::clone!(
                #[weak]
                widget,
                move |_| widget.queue_draw()
            ));
        }
    }

    impl WidgetImpl for Arrangement {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            match orientation {
                gtk::Orientation::Vertical => (HEIGHT, HEIGHT, -1, -1),
                _ => (0, 0, -1, -1),
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().draw(snapshot);
        }
    }
}

glib::wrapper! {
    pub struct Arrangement(ObjectSubclass<imp::Arrangement>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Arrangement {
    /// `moved` has the layout as a display was dragged to, starting at 0,0.
    pub fn new(moved: impl Fn(Vec<Setup>) + 'static) -> Self {
        let arrangement: Self = glib::Object::new();
        arrangement.imp().moved.replace(Some(Box::new(moved)));
        arrangement
    }

    /// The primary display, if any, is marked as it is in panels.
    pub fn show(&self, setups: Vec<Setup>, primary: Option<String>) {
        let imp = self.imp();
        imp.setups.replace(setups);
        imp.primary.replace(primary);
        imp.dragging.set(None);
        self.queue_draw();
    }

    fn fit(&self) -> Fit {
        let setups = self.imp().setups.borrow();
        let areas = setups.iter().filter(|setup| setup.enabled).map(Area::of);
        let bounds = areas.fold(None, |bounds: Option<(i32, i32, i32, i32)>, area| {
            let (left, top, right, bottom) =
                bounds.unwrap_or((area.x, area.y, area.x + area.width, area.y + area.height));
            Some((
                left.min(area.x),
                top.min(area.y),
                right.max(area.x + area.width),
                bottom.max(area.y + area.height),
            ))
        });
        let Some((left, top, right, bottom)) = bounds else {
            return Fit::default();
        };
        let width = self.width() as f32 - 2.0 * PADDING;
        let height = self.height() as f32 - 2.0 * PADDING;
        let (span_x, span_y) = ((right - left).max(1) as f32, (bottom - top).max(1) as f32);
        let scale = (width / span_x).min(height / span_y);
        Fit {
            scale,
            x: PADDING + (width - span_x * scale) / 2.0 - left as f32 * scale,
            y: PADDING + (height - span_y * scale) / 2.0 - top as f32 * scale,
        }
    }

    fn draw(&self, snapshot: &gtk::Snapshot) {
        let imp = self.imp();
        let dragging = imp.dragging.get();
        let fit = dragging.map_or_else(|| self.fit(), |drag| drag.fit);
        let accent = adw::StyleManager::default().accent_color_rgba();
        let white = gdk::RGBA::WHITE;
        let setups = imp.setups.borrow();
        let primary = imp.primary.borrow();
        let dragged = dragging.map(|drag| drag.index);
        // The dragged display goes over the others.
        let order = (0..setups.len())
            .filter(|index| Some(*index) != dragged)
            .chain(dragged);
        for index in order {
            let setup = &setups[index];
            if !setup.enabled {
                continue;
            }
            let bounds = fit.rect(Area::of(setup)).inset_r(1.0, 1.0);
            let opacity = if Some(index) == dragged { 0.6 } else { 0.9 };
            snapshot.append_color(&accent.with_alpha(opacity), &bounds);
            if primary.as_deref() == Some(setup.head.name.as_str()) {
                let bar = graphene::Rect::new(
                    bounds.x(),
                    bounds.y(),
                    bounds.width(),
                    (bounds.height() / 4.0).min(6.0),
                );
                snapshot.append_color(&white.with_alpha(0.8), &bar);
            }
            let label = self.create_pango_layout(Some(&setup.head.name));
            let (width, height) = label.pixel_size();
            snapshot.save();
            snapshot.translate(&graphene::Point::new(
                bounds.x() + (bounds.width() - width as f32) / 2.0,
                bounds.y() + (bounds.height() - height as f32) / 2.0,
            ));
            snapshot.append_layout(&label, &white);
            snapshot.restore();
        }
    }

    fn begin(&self, x: f64, y: f64) {
        let fit = self.fit();
        let point = graphene::Point::new(x as f32, y as f32);
        let setups = self.imp().setups.borrow();
        let grabbed =
            setups.iter().enumerate().rev().find(|(_, setup)| {
                setup.enabled && fit.rect(Area::of(setup)).contains_point(&point)
            });
        if let Some((index, setup)) = grabbed {
            self.imp().dragging.set(Some(Drag {
                index,
                x: setup.x,
                y: setup.y,
                fit,
            }));
        }
    }

    fn drag(&self, x: f64, y: f64) {
        let Some(drag) = self.imp().dragging.get() else {
            return;
        };
        let scale = f64::from(drag.fit.scale);
        if let Some(setup) = self.imp().setups.borrow_mut().get_mut(drag.index) {
            setup.x = drag.x + (x / scale).round() as i32;
            setup.y = drag.y + (y / scale).round() as i32;
        }
        self.queue_draw();
    }

    fn drop(&self) {
        let imp = self.imp();
        let Some(drag) = imp.dragging.take() else {
            return;
        };
        let moved = {
            let mut setups = imp.setups.borrow_mut();
            let (x, y) = (setups[drag.index].x, setups[drag.index].y);
            let (x, y) = place_near(&setups, drag.index, x, y).unwrap_or((drag.x, drag.y));
            setups[drag.index].x = x;
            setups[drag.index].y = y;
            ((x, y) != (drag.x, drag.y)).then(|| normalized(&setups))
        };
        self.queue_draw();
        if let (Some(setups), Some(moved)) = (moved, imp.moved.borrow().as_ref()) {
            moved(setups);
        }
    }
}

fn normalized(setups: &[Setup]) -> Vec<Setup> {
    let enabled = setups.iter().filter(|setup| setup.enabled);
    let left = enabled.clone().map(|setup| setup.x).min().unwrap_or(0);
    let top = enabled.map(|setup| setup.y).min().unwrap_or(0);
    setups
        .iter()
        .cloned()
        .map(|mut setup| {
            if setup.enabled {
                setup.x -= left;
                setup.y -= top;
            }
            setup
        })
        .collect()
}

/// Where a display dropped at `x`, `y` goes: against a side of another
/// display with at least some of its edge shared, so the pointer can cross,
/// over none of them, as close as can be to where it was let go. Edges
/// within reach of lining up with the other display's line up.
fn place_near(setups: &[Setup], moved: usize, x: i32, y: i32) -> Option<(i32, i32)> {
    let this = Area::of(&setups[moved]);
    let reach = this.width.max(this.height) / 10;
    let align = |position: i32, size: i32, start: i32, length: i32| {
        let position = position.clamp(start - size + 1, start + length - 1);
        if (position - start).abs() <= reach {
            start
        } else if (position + size - (start + length)).abs() <= reach {
            start + length - size
        } else {
            position
        }
    };
    let others: Vec<Area> = setups
        .iter()
        .enumerate()
        .filter(|&(index, setup)| index != moved && setup.enabled)
        .map(|(_, setup)| Area::of(setup))
        .collect();
    let free = |(candidate_x, candidate_y): &(i32, i32)| {
        let placed = Area {
            x: *candidate_x,
            y: *candidate_y,
            ..this
        };
        others.iter().all(|other| !placed.overlaps(other))
    };
    let distance = |(candidate_x, candidate_y): &(i32, i32)| {
        f64::from(candidate_x - x).hypot(f64::from(candidate_y - y))
    };
    others
        .iter()
        .flat_map(|other| {
            let along_y = align(y, this.height, other.y, other.height);
            let along_x = align(x, this.width, other.x, other.width);
            [
                (other.x + other.width, along_y),
                (other.x - this.width, along_y),
                (along_x, other.y + other.height),
                (along_x, other.y - this.height),
            ]
        })
        .filter(free)
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
}

#[cfg(test)]
mod tests {
    use meridian_displays::arrangement::{Head, Mode};

    use super::*;

    fn setup(name: &str, width: i32, height: i32, x: i32) -> Setup {
        let mode = Mode {
            width,
            height,
            refresh: 60000,
            preferred: true,
        };
        Setup::of(&Head {
            name: name.to_owned(),
            modes: vec![mode],
            current: Some(mode),
            enabled: true,
            x,
            scale: 1.0,
            ..Head::default()
        })
    }

    #[test]
    fn a_display_dropped_below_another_lines_up_with_it() {
        let setups = [
            setup("DP-1", 1920, 1080, 0),
            setup("DP-2", 1920, 1080, 1920),
        ];
        assert_eq!(place_near(&setups, 1, 100, 1200), Some((0, 1080)));
    }

    #[test]
    fn a_display_dropped_over_another_goes_to_its_nearest_side_lined_up() {
        let setups = [setup("DP-1", 1920, 1080, 0), setup("DP-2", 1280, 720, 1920)];
        assert_eq!(place_near(&setups, 1, 1500, 300), Some((1920, 360)));
    }

    #[test]
    fn the_layout_starts_at_the_origin() {
        let mut setups = vec![setup("DP-1", 1920, 1080, 0), setup("DP-2", 1920, 1080, 0)];
        setups[1].x = -1920;
        setups[1].y = -100;
        let normalized = normalized(&setups);
        assert_eq!(
            normalized
                .iter()
                .map(|setup| (setup.x, setup.y))
                .collect::<Vec<_>>(),
            [(1920, 100), (0, 0)]
        );
    }
}

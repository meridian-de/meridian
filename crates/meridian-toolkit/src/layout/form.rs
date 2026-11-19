//! A form: its rows' titles in a column as wide as the longest of them,
//! each control after that column, while every row fits so; else each
//! row's title at its start and its control at its end. While the rows
//! fit beside their titles beside a column of headings too, each group's
//! heading stands beside the group, and the form grows wider for it.

use meridian_text::Typesetter;

use super::{Grows, largest, share};
use crate::{
    preferences::SECTION_SPACING,
    rows::ROW_SPACING,
    tree::{Fitted, How, Node, Place, Shown},
    view::Axis,
};

pub(crate) const HEADINGS: f32 = 200.0;
pub(crate) const HEADINGS_GAP: f32 = 40.0;
/// The label column: the longest title and this much more, within these.
pub(crate) const LABEL_ROOM: f32 = 12.0;
pub(crate) const LABEL_LEAST: f32 = 140.0;
pub(crate) const LABEL_MOST: f32 = 240.0;
pub(crate) const LABEL_GAP: f32 = 24.0;
pub(crate) const CONTROLS_LEAST: f32 = 360.0;
pub(crate) const STACKED_GAP: f32 = 6.0;

#[derive(Default)]
struct Weighed {
    title: f32,
    rows: Vec<(f32, f32)>,
    titled: bool,
    label: f32,
    headed: f32,
}

impl<M> Node<M> {
    pub(super) fn measure_form(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        let Shown::Form(fitted) = self.shown else {
            return (0.0, 0.0);
        };
        match fitted {
            // As wide as it lays out in all the room it could be given.
            Fitted::Form { most } if axis == Axis::Across => {
                let least = (self.children.iter_mut())
                    .map(|child| child.measure(axis, None, typesetter).0)
                    .fold(0.0, f32::max);
                let widest = self.weigh_form(typesetter).map_or(most, |weighed| {
                    if weighed.titled {
                        weighed.headed.max(most)
                    } else {
                        most
                    }
                });
                (least, widest.max(least))
            }
            Fitted::Form { .. } => {
                let for_size = for_size.map(|width| self.fit_form(width, typesetter));
                self.children
                    .iter_mut()
                    .map(|child| child.measure(axis, for_size, typesetter))
                    .fold((0.0, 0.0), largest)
            }
            Fitted::Section { beside: false, .. } => self.measure_boxed(
                axis,
                (Axis::Down, SECTION_SPACING, false),
                for_size,
                typesetter,
            ),
            Fitted::Section {
                beside: true,
                titled,
            } => {
                let (header, body) = match (&mut self.children[..], titled) {
                    ([header, body], true) => (Some(header), body),
                    ([body], false) => (None, body),
                    _ => return (0.0, 0.0),
                };
                match axis {
                    Axis::Across => {
                        let (least, natural) = body.measure(axis, None, typesetter);
                        let aside = HEADINGS + HEADINGS_GAP;
                        (least + aside, natural + aside)
                    }
                    Axis::Down => {
                        let body_width =
                            for_size.map(|width| (width - HEADINGS - HEADINGS_GAP).max(0.0));
                        let header = header.map_or((0.0, 0.0), |header| {
                            header.measure(axis, Some(HEADINGS), typesetter)
                        });
                        let drop = body.drop_beside_heading();
                        let (least, natural) = body.measure(axis, body_width, typesetter);
                        largest(header, (least + drop, natural + drop))
                    }
                }
            }
            Fitted::Row { how, label } => {
                let (title_least, title_natural) =
                    self.children[0].measure(Axis::Across, None, typesetter);
                let (control_least, control_natural) =
                    self.children[1].measure(Axis::Across, None, typesetter);
                match (axis, how) {
                    (Axis::Across, How::Trailing) => (
                        title_least + ROW_SPACING + control_least,
                        title_natural + ROW_SPACING + control_natural,
                    ),
                    (Axis::Across, How::Beside) => (
                        label + LABEL_GAP + control_least,
                        label + LABEL_GAP + control_natural,
                    ),
                    (Axis::Across, How::Stacked) => (
                        title_least.max(control_least),
                        title_natural.max(control_natural),
                    ),
                    (Axis::Down, _) => {
                        let height = self.lay_out_row(for_size, 0.0, typesetter).height;
                        (height, height)
                    }
                }
            }
        }
    }

    pub(super) fn allocate_form(&mut self, whole: Place, typesetter: &mut Typesetter) {
        let Shown::Form(fitted) = self.shown else {
            return;
        };
        match fitted {
            Fitted::Form { .. } => {
                let width = self.fit_form(whole.width, typesetter);
                for child in &mut self.children {
                    child.allocate(Place { width, ..whole }, typesetter);
                }
            }
            Fitted::Section { beside: false, .. } => {
                self.allocate_boxed((Axis::Down, SECTION_SPACING, false), whole, typesetter);
            }
            Fitted::Section {
                beside: true,
                titled,
            } => {
                let (header, body) = match (&mut self.children[..], titled) {
                    ([header, body], true) => (Some(header), body),
                    ([body], false) => (None, body),
                    _ => return,
                };
                // The heading at the top of its column, however tall the
                // group beside it.
                if let Some(header) = header {
                    let height = header.measure(Axis::Down, Some(HEADINGS), typesetter).1;
                    let place = Place {
                        width: HEADINGS,
                        height: height.min(whole.height),
                        ..whole
                    };
                    header.allocate(place, typesetter);
                }
                let aside = HEADINGS + HEADINGS_GAP;
                let drop = body.drop_beside_heading();
                let place = Place {
                    x: whole.x + aside,
                    y: whole.y + drop,
                    width: (whole.width - aside).max(0.0),
                    height: (whole.height - drop).max(0.0),
                };
                body.allocate(place, typesetter);
            }
            Fitted::Row { .. } => {
                let laid = self.lay_out_row(Some(whole.width), whole.height, typesetter);
                for (child, place) in self.children.iter_mut().zip(laid.places) {
                    let place = Place {
                        x: whole.x + place.x,
                        y: whole.y + place.y,
                        ..place
                    };
                    child.allocate(place, typesetter);
                }
            }
        }
    }

    /// How far down a group beside its heading starts: as far as a row's
    /// content stands in the row when the group starts with something
    /// keeping no room over it of its own, such as a line of pictures, so
    /// that it stands level with the heading as rows do.
    fn drop_beside_heading(&self) -> f32 {
        if self.keeps_room_over() {
            0.0
        } else {
            crate::rows::row_ends()
        }
    }

    fn keeps_room_over(&self) -> bool {
        matches!(self.shown, Shown::Form(Fitted::Row { .. }))
            || self.layout.margin.top > 0.0
            || self.layout.padding.top > 0.0
            || (self.children.iter())
                .find(|child| self.shown.shows(child))
                .is_some_and(Self::keeps_room_over)
    }

    fn lay_out_row(
        &mut self,
        width: Option<f32>,
        given: f32,
        typesetter: &mut Typesetter,
    ) -> LaidRow {
        let Shown::Form(Fitted::Row { how, label }) = self.shown else {
            return LaidRow::default();
        };
        let (title, rest) = self.children.split_at_mut(1);
        let (title, (control, subtitle)) = (&mut title[0], rest.split_at_mut(1));
        let (control, subtitle) = (&mut control[0], subtitle.first_mut());
        let width = width.unwrap_or(f32::INFINITY);
        let (title_width, control_x, control_width, subtitle_x) =
            row_widths(title, control, (how, label), width, typesetter);
        let finite = |size: f32| size.is_finite().then_some(size);
        let title_height = title.measure(Axis::Down, finite(title_width), typesetter).1;
        let control_height = control
            .measure(Axis::Down, finite(control_width), typesetter)
            .1;
        let subtitle_width = match how {
            How::Trailing | How::Stacked => title_width,
            How::Beside => (width - subtitle_x).max(0.0),
        };
        let subtitle_height = subtitle.map_or(0.0, |subtitle| {
            subtitle
                .measure(Axis::Down, finite(subtitle_width), typesetter)
                .1
        });
        let mut places = Vec::with_capacity(3);
        let height = match how {
            // The title and subtitle as one, in the middle beside the
            // control.
            How::Trailing => {
                let titles = title_height + subtitle_height;
                let height = titles.max(control_height).max(given);
                let top = ((height - titles) / 2.0).floor();
                places.push(Place {
                    x: 0.0,
                    y: top,
                    width: title_width,
                    height: title_height,
                });
                places.push(Place {
                    x: control_x,
                    y: 0.0,
                    width: control_width,
                    height,
                });
                places.push(Place {
                    x: 0.0,
                    y: top + title_height,
                    width: subtitle_width,
                    height: subtitle_height,
                });
                height
            }
            How::Beside => {
                let line = title_height
                    .max(control_height)
                    .max(given - subtitle_height);
                places.push(Place {
                    x: 0.0,
                    y: 0.0,
                    width: title_width,
                    height: line,
                });
                places.push(Place {
                    x: control_x,
                    y: 0.0,
                    width: control_width,
                    height: line,
                });
                places.push(Place {
                    x: subtitle_x,
                    y: line,
                    width: subtitle_width,
                    height: subtitle_height,
                });
                line + subtitle_height
            }
            How::Stacked => {
                let under = title_height + subtitle_height + STACKED_GAP;
                let height = (under + control_height).max(given);
                places.push(Place {
                    x: 0.0,
                    y: 0.0,
                    width: title_width,
                    height: title_height,
                });
                places.push(Place {
                    x: 0.0,
                    y: under,
                    width: control_width,
                    height: height - under,
                });
                places.push(Place {
                    x: 0.0,
                    y: title_height,
                    width: subtitle_width,
                    height: subtitle_height,
                });
                height
            }
        };
        LaidRow { places, height }
    }

    fn weigh_form(&mut self, typesetter: &mut Typesetter) -> Option<Weighed> {
        let mut weighed = Weighed::default();
        for child in &mut self.children {
            child.weigh(0.0, &mut weighed, typesetter);
        }
        if weighed.rows.is_empty() {
            return None;
        }
        weighed.label = (weighed.title + LABEL_ROOM).clamp(LABEL_LEAST, LABEL_MOST);
        let aside = HEADINGS + HEADINGS_GAP;
        weighed.headed = (weighed.rows.iter())
            .map(|&(control, inset)| {
                aside + inset + weighed.label + LABEL_GAP + control.max(CONTROLS_LEAST)
            })
            .fold(0.0, f32::max);
        Some(weighed)
    }

    fn fit_form(&mut self, width: f32, typesetter: &mut Typesetter) -> f32 {
        let Shown::Form(Fitted::Form { most }) = self.shown else {
            return width;
        };
        let Some(weighed) = self.weigh_form(typesetter) else {
            return width.min(most);
        };
        let label = weighed.label;
        let beside_in = |room: f32| {
            (weighed.rows.iter())
                .all(|&(control, inset)| label + LABEL_GAP + control <= room - inset)
        };
        let (beside, how, laid) = if weighed.titled && weighed.headed <= width {
            (true, How::Beside, weighed.headed)
        } else if beside_in(width.min(most)) {
            (false, How::Beside, width.min(most))
        } else {
            (false, How::Trailing, width.min(most))
        };
        for child in &mut self.children {
            child.fit(beside, how, label);
        }
        laid
    }

    /// Weighs the rows in it, the room for its content `inset` narrower
    /// than the form's, its own margin and padding aside.
    fn weigh(&mut self, inset: f32, weighed: &mut Weighed, typesetter: &mut Typesetter) {
        let inset = inset
            + self.layout.margin.along(Axis::Across)
            + self.layout.padding.along(Axis::Across);
        match self.shown {
            // A form in it fits its own rows.
            Shown::Form(Fitted::Form { .. }) => {}
            Shown::Form(Fitted::Row { .. }) => {
                let title = self.children[0].measure(Axis::Across, None, typesetter).1;
                let control = self.children[1].measure(Axis::Across, None, typesetter).1;
                weighed.title = weighed.title.max(title);
                weighed.rows.push((control, inset));
            }
            _ => {
                if let Shown::Form(Fitted::Section { titled: true, .. }) = self.shown {
                    weighed.titled = true;
                }
                let Self {
                    shown, children, ..
                } = self;
                for child in children.iter_mut().filter(|child| shown.shows(child)) {
                    child.weigh(inset, weighed, typesetter);
                }
            }
        }
    }

    /// Tells the parts in it the fit: each group's heading `beside` it or
    /// not, each row's title and control laid out as `how` says with
    /// titles `label` wide. True when that changed anything in it, which is
    /// then measured and laid out again.
    fn fit(&mut self, beside: bool, how: How, label: f32) -> bool {
        let mut changed = match &mut self.shown {
            Shown::Form(Fitted::Form { .. }) => return false,
            Shown::Form(Fitted::Row {
                how: was,
                label: had,
            }) => {
                let how = match how {
                    How::Trailing if self.children[1].expands(Axis::Across) => How::Stacked,
                    how => how,
                };
                let changed = *was != how || had.to_bits() != label.to_bits();
                (*was, *had) = (how, label);
                changed
            }
            Shown::Form(Fitted::Section { beside: was, .. }) => {
                let changed = *was != beside;
                *was = beside;
                changed
            }
            _ => false,
        };
        if !matches!(self.shown, Shown::Form(Fitted::Row { .. })) {
            for child in &mut self.children {
                changed |= child.fit(beside, how, label);
            }
        }
        if changed {
            self.measured.clear();
            self.laid_in = None;
        }
        changed
    }
}

fn row_widths<M>(
    title: &mut Node<M>,
    control: &mut Node<M>,
    (how, label): (How, f32),
    width: f32,
    typesetter: &mut Typesetter,
) -> (f32, f32, f32, f32) {
    let (control_least, control_natural) = control.measure(Axis::Across, None, typesetter);
    // A control that expands, as a slider does, takes the room it is given
    // up to the most it grows to.
    let grows = control.expands(Axis::Across).then(|| {
        control
            .grows_to(Axis::Across, None, typesetter)
            .map_or(Grows::Freely, Grows::UpTo)
    });
    match how {
        How::Trailing => {
            let (title_least, title_natural) = title.measure(Axis::Across, None, typesetter);
            let control_width = match grows {
                // Shared as a row shares its room, the title growing too.
                Some(grows) if width.is_finite() => {
                    let measures = [
                        (title_least, title_natural),
                        (control_least, control_natural),
                    ];
                    let free = (width - ROW_SPACING).max(0.0);
                    share(free, &measures, &[Grows::Freely, grows])[1]
                }
                _ => control_natural
                    .min((width - ROW_SPACING - title_least).max(control_least))
                    .min(width),
            };
            let title_width = (width - control_width - ROW_SPACING).max(0.0);
            (title_width, width - control_width, control_width, 0.0)
        }
        How::Stacked => {
            let control_width = match grows {
                Some(Grows::UpTo(most)) => width.min(most.max(control_natural)),
                _ => width,
            };
            (width, 0.0, control_width, 0.0)
        }
        How::Beside => {
            let control_x = label + LABEL_GAP;
            let room = (width - control_x).max(0.0);
            let control_width = match grows {
                Some(Grows::UpTo(most)) => room.min(most.max(control_natural)),
                Some(_) if width.is_finite() => room,
                _ => control_natural.min(room),
            };
            (label.min(width), control_x, control_width, control_x)
        }
    }
}

#[derive(Default)]
struct LaidRow {
    places: Vec<Place>,
    height: f32,
}

#[cfg(test)]
#[expect(
    clippy::float_cmp,
    reason = "layout on whole pixels gives exact places"
)]
mod tests {
    use super::{HEADINGS, HEADINGS_GAP};
    use crate::{
        View, WidgetLayout,
        draw::drawn,
        empty, entry,
        preferences::{section, sections},
        rows::{entry_row, row_ends, switch_row},
        tree::{Fitted, Node, Shown},
    };

    fn rows(node: &Node<()>, left: f32, found: &mut Vec<(f32, f32, f32, f32)>) {
        let left = left + node.place.x;
        if let Shown::Form(Fitted::Row { .. }) = node.shown {
            let control = node.children[1].place;
            found.push((
                left + node.children[0].place.x,
                left + control.x,
                left + control.x + control.width,
                left + node.place.width,
            ));
            return;
        }
        for child in &node.children {
            rows(child, left, found);
        }
    }

    fn laid(width: f32) -> Vec<(f32, f32, f32, f32)> {
        let page = sections([
            section("Windows").rows([
                switch_row("Snap", true, ()),
                switch_row("Cascade New Windows", false, ()),
            ]),
            section("Overview").rows([switch_row("Hot Corner", true, ())]),
        ]);
        let mut found = Vec::new();
        rows(&drawn(page, width, 900.0), 0.0, &mut found);
        found
    }

    #[test]
    fn controls_stand_in_one_column_after_the_longest_title_while_every_row_fits() {
        let found = laid(700.0);
        let column = found[0].1;
        assert!(found.iter().all(|row| row.1 == column), "{found:?}");
        assert!(
            found.iter().all(|row| row.2 < row.3),
            "after the titles, not at the end: {found:?}"
        );
    }

    #[test]
    fn in_less_room_each_control_sits_at_its_row_s_end() {
        let found = laid(260.0);
        assert!(found.iter().all(|row| row.2 == row.3), "{found:?}");
        let titles = found[0].0;
        assert!(found.iter().all(|row| row.0 == titles), "{found:?}");
    }

    #[test]
    fn an_entry_row_s_field_stands_in_the_controls_column_and_fills_the_row() {
        let page = sections([section("Account").rows([
            entry_row("Name", entry("")).into(),
            View::from(switch_row("Snap", true, ())),
        ])]);
        let mut found = Vec::new();
        rows(&drawn(page, 700.0, 900.0), 0.0, &mut found);
        let [field, switch] = found[..] else {
            panic!("two rows: {found:?}");
        };
        assert_eq!(field.1, switch.1, "one column: {found:?}");
        assert!(field.1 > field.0, "beside its title: {found:?}");
        assert_eq!(field.2, field.3, "to the row's end: {found:?}");
    }

    #[test]
    fn in_less_room_an_entry_row_s_field_goes_under_its_title() {
        let page = sections([section("Account").rows([
            entry_row("Name", entry("")).into(),
            View::from(switch_row("Snap", true, ())),
        ])]);
        let root = drawn(page, 300.0, 900.0);
        let mut found = Vec::new();
        rows(&root, 0.0, &mut found);
        let [field, switch] = found[..] else {
            panic!("two rows: {found:?}");
        };
        assert_eq!(field.1, field.0, "under its title: {found:?}");
        assert_eq!(field.2, field.3, "across the row: {found:?}");
        assert_eq!(switch.2, switch.3, "the switch at its row's end: {found:?}");
        assert!(switch.1 > switch.0, "beside its title: {found:?}");
    }

    fn drops(node: &Node<()>, found: &mut Vec<f32>) {
        if let Shown::Form(Fitted::Section { beside: true, .. }) = node.shown {
            found.extend(node.children.last().map(|body| body.place.y));
            return;
        }
        for child in &node.children {
            drops(child, found);
        }
    }

    #[test]
    fn a_group_of_pictures_beside_its_heading_stands_level_with_rows_content() {
        let page = sections([
            section("Style").content(empty().min_size(400.0, 120.0)),
            section("Windows").rows([switch_row("Snap", true, ())]),
        ]);
        let mut found = Vec::new();
        drops(&drawn(page, 1400.0, 900.0), &mut found);
        assert_eq!(found, [row_ends(), 0.0]);
    }

    #[test]
    fn with_room_for_headings_beside_them_the_groups_move_aside() {
        let narrow = laid(700.0);
        let wide = laid(1400.0);
        let aside = HEADINGS + HEADINGS_GAP;
        for (narrow, wide) in narrow.iter().zip(&wide) {
            assert_eq!(wide.0 - narrow.0, aside, "{narrow:?} {wide:?}");
            assert_eq!(wide.1 - narrow.1, aside, "{narrow:?} {wide:?}");
        }
    }
}

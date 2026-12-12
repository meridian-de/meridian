//! A form: each row's title at its start and its control at its end. A
//! control that stretches, as a slider or a field does, is as wide as every
//! other such control, so that they line up from row to row; while one of
//! them has no room beside its title, all of them go under their titles.

use meridian_text::Typesetter;

use super::largest;
use crate::{
    rows::ROW_SPACING,
    tree::{Fitted, How, Node, Place, Shown},
    view::Axis,
};

pub(crate) const CONTROL_WIDTH: f32 = 280.0;
pub(crate) const STACKED_GAP: f32 = 6.0;
const TRAILING_LABEL_MIN: f32 = 120.0;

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
            Fitted::Form { most } if axis == Axis::Across => {
                let least = (self.children.iter_mut())
                    .map(|child| child.measure(axis, None, typesetter).0)
                    .fold(0.0, f32::max);
                (least, most.max(least))
            }
            Fitted::Form { .. } => {
                let for_size = for_size.map(|width| self.fit_form(width, typesetter));
                self.children
                    .iter_mut()
                    .map(|child| child.measure(axis, for_size, typesetter))
                    .fold((0.0, 0.0), largest)
            }
            Fitted::Row { how } => {
                let (title_least, title_natural) =
                    self.children[0].measure(Axis::Across, None, typesetter);
                let (control_least, control_wanted) = wanted(&mut self.children[1], typesetter);
                match (axis, how) {
                    (Axis::Across, How::Trailing) => (
                        title_least + ROW_SPACING + control_least,
                        title_natural + ROW_SPACING + control_wanted,
                    ),
                    (Axis::Across, How::Stacked) => (
                        title_least.max(control_least),
                        title_natural.max(control_wanted),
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

    fn lay_out_row(
        &mut self,
        width: Option<f32>,
        given: f32,
        typesetter: &mut Typesetter,
    ) -> LaidRow {
        let Shown::Form(Fitted::Row { how }) = self.shown else {
            return LaidRow::default();
        };
        let (title, rest) = self.children.split_at_mut(1);
        let (title, (control, subtitle)) = (&mut title[0], rest.split_at_mut(1));
        let (control, subtitle) = (&mut control[0], subtitle.first_mut());
        let width = width.unwrap_or(f32::INFINITY);
        let (title_width, control_x, control_width) =
            row_widths(title, control, how, width, typesetter);
        let finite = |size: f32| size.is_finite().then_some(size);
        let title_height = title.measure(Axis::Down, finite(title_width), typesetter).1;
        let control_height = control
            .measure(Axis::Down, finite(control_width), typesetter)
            .1;
        let subtitle_height = subtitle.map_or(0.0, |subtitle| {
            subtitle
                .measure(Axis::Down, finite(title_width), typesetter)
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
                    width: title_width,
                    height: subtitle_height,
                });
                height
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
                    width: title_width,
                    height: subtitle_height,
                });
                height
            }
        };
        LaidRow { places, height }
    }

    fn fit_form(&mut self, width: f32, typesetter: &mut Typesetter) -> f32 {
        let Shown::Form(Fitted::Form { most }) = self.shown else {
            return width;
        };
        let laid = width.min(most);
        let mut beside = true;
        for child in &mut self.children {
            child.weigh(laid, &mut beside, typesetter);
        }
        let how = if beside { How::Trailing } else { How::Stacked };
        for child in &mut self.children {
            child.fit(how, laid, typesetter);
        }
        laid
    }

    /// Leaves `beside` false when a row in it, in `room` less the margins
    /// and padding round the row, has no room for a control that stretches
    /// beside its title's longest word.
    fn weigh(&mut self, room: f32, beside: &mut bool, typesetter: &mut Typesetter) {
        let room =
            room - self.layout.margin.along(Axis::Across) - self.layout.padding.along(Axis::Across);
        match self.shown {
            // A form in it fits its own rows.
            Shown::Form(Fitted::Form { .. }) => {}
            Shown::Form(Fitted::Row { .. }) => {
                if self.children[1].expands(Axis::Across) {
                    let title = self.children[0].measure(Axis::Across, None, typesetter).0;
                    let control = wanted(&mut self.children[1], typesetter).1;
                    *beside &= title + ROW_SPACING + control <= room;
                }
            }
            _ => {
                let Self {
                    shown, children, ..
                } = self;
                for child in children.iter_mut().filter(|child| shown.shows(child)) {
                    child.weigh(room, beside, typesetter);
                }
            }
        }
    }

    /// Tells the rows in it that their controls go as `how` says, stacking
    /// non-expanding controls when their natural width leaves less than a
    /// readable label column beside them. True when that changed anything in
    /// it, which is then measured and laid out again.
    fn fit(&mut self, how: How, room: f32, typesetter: &mut Typesetter) -> bool {
        let room =
            room - self.layout.margin.along(Axis::Across) - self.layout.padding.along(Axis::Across);
        let mut changed = match &mut self.shown {
            Shown::Form(Fitted::Form { .. }) => return false,
            Shown::Form(Fitted::Row { how: was }) => {
                let how = if self.children[1].expands(Axis::Across) {
                    how
                } else {
                    let (title_least, title_natural) =
                        self.children[0].measure(Axis::Across, None, typesetter);
                    let title = title_least.max(title_natural.min(TRAILING_LABEL_MIN));
                    let control = wanted(&mut self.children[1], typesetter).1;
                    if title + ROW_SPACING + control <= room {
                        How::Trailing
                    } else {
                        How::Stacked
                    }
                };
                let changed = *was != how;
                *was = how;
                changed
            }
            _ => false,
        };
        if !matches!(self.shown, Shown::Form(Fitted::Row { .. })) {
            for child in &mut self.children {
                changed |= child.fit(how, room, typesetter);
            }
        }
        if changed {
            self.measured.clear();
            self.laid_in = None;
        }
        changed
    }
}

/// The least width of a row's `control`, and the width it takes at the
/// row's end with room to spare: for one that stretches, [`CONTROL_WIDTH`]
/// for what stretches in it and any leading sibling before it (such as a
/// mute button before a slider), while trailing siblings stay within
/// [`CONTROL_WIDTH`]; otherwise its own.
fn wanted<M>(control: &mut Node<M>, typesetter: &mut Typesetter) -> (f32, f32) {
    let (least, natural) = control.measure(Axis::Across, None, typesetter);
    if !control.expands(Axis::Across) {
        return (least, natural);
    }
    let width = CONTROL_WIDTH + before_stretch(control, typesetter);
    let width = control
        .grows_to(Axis::Across, None, typesetter)
        .map_or(width, |most| width.min(most));
    (least, width.max(natural))
}

fn before_stretch<M>(control: &mut Node<M>, typesetter: &mut Typesetter) -> f32 {
    let Shown::Boxed {
        axis: Axis::Across,
        spacing,
        ..
    } = control.shown
    else {
        return 0.0;
    };
    let mut width = 0.0;
    let Node {
        shown, children, ..
    } = control;
    for (count, child) in children
        .iter_mut()
        .filter(|child| shown.shows(child))
        .enumerate()
    {
        if child.expands(Axis::Across) {
            return if count > 0 {
                width + spacing * count as f32
            } else {
                0.0
            };
        }
        width += child.measure(Axis::Across, None, typesetter).1;
    }
    0.0
}

fn row_widths<M>(
    title: &mut Node<M>,
    control: &mut Node<M>,
    how: How,
    width: f32,
    typesetter: &mut Typesetter,
) -> (f32, f32, f32) {
    let (control_least, control_wanted) = wanted(control, typesetter);
    match how {
        How::Trailing => {
            let (title_least, title_natural) = title.measure(Axis::Across, None, typesetter);
            let title_room = if control.expands(Axis::Across) {
                title_least
            } else {
                title_natural
            };
            let control_width = control_wanted
                .min(width - ROW_SPACING - title_room)
                .max(control_least)
                .min(width);
            let title_width = (width - control_width - ROW_SPACING).max(0.0);
            (title_width, width - control_width, control_width)
        }
        How::Stacked => {
            let natural = control.measure(Axis::Across, None, typesetter).1;
            let control_width = control
                .grows_to(Axis::Across, None, typesetter)
                .map_or(width, |most| width.min(most.max(natural)));
            (width, 0.0, control_width)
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
    clippy::allow_attributes,
    reason = "float_cmp in tests differs across clippy versions"
)]
#[allow(
    clippy::float_cmp,
    reason = "layout on whole pixels gives exact places"
)]
mod tests {
    use super::CONTROL_WIDTH;
    use crate::{
        View, WidgetLayout,
        access::Role,
        controls::slider,
        draw::drawn,
        empty, entry,
        preferences::{section, sections},
        rows::{entry_row, list_row, switch_row},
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

    fn mixed(width: f32) -> Vec<(f32, f32, f32, f32)> {
        let page = sections([section("Account").rows([
            entry_row("Name", entry("")).into(),
            list_row("Speed")
                .in_form()
                .suffix(slider(0.5, |_, _| ()))
                .into(),
            View::from(switch_row("Snap", true, ())),
        ])]);
        let mut found = Vec::new();
        rows(&drawn(page, width, 900.0), 0.0, &mut found);
        found
    }

    #[test]
    fn every_control_stands_at_its_row_s_end_whatever_the_room() {
        for width in [260.0, 700.0] {
            let found = laid(width);
            assert!(found.iter().all(|row| row.2 == row.3), "{found:?}");
            let titles = found[0].0;
            assert!(found.iter().all(|row| row.0 == titles), "{found:?}");
        }
    }

    #[test]
    fn a_field_and_a_slider_line_up_at_their_rows_ends() {
        let found = mixed(700.0);
        let [field, slider, switch] = found[..] else {
            panic!("three rows: {found:?}");
        };
        for control in [field, slider] {
            assert_eq!(control.2, control.3, "at the row's end: {found:?}");
            assert_eq!(control.2 - control.1, CONTROL_WIDTH, "{found:?}");
        }
        assert_eq!(switch.2, switch.3, "{found:?}");
    }

    #[test]
    fn a_slider_with_a_button_before_it_lines_up_with_a_slider_alone() {
        let page = sections([section("Sound").rows([
            list_row("Volume")
                .in_form()
                .suffix(crate::row![
                    empty().min_size(34.0, 34.0),
                    slider(0.5, |_, _| ()),
                ])
                .into(),
            View::from(list_row("Alerts").in_form().suffix(slider(0.5, |_, _| ()))),
        ])]);
        let root = drawn(page, 700.0, 900.0);
        let mut found = Vec::new();
        sliders(&root, 0.0, &mut found);
        let [with_button, alone] = found[..] else {
            panic!("two sliders: {found:?}");
        };
        assert_eq!(with_button, alone);
        assert_eq!(alone.1 - alone.0, CONTROL_WIDTH, "{found:?}");
    }

    #[test]
    fn entry_rows_with_inline_or_row_suffixes_align_with_plain_entries_and_sliders() {
        let browse = crate::icon_button("folder-open-symbolic", "Browse").flat();
        let delete = crate::icon_button("user-trash-symbolic", "Delete").flat();
        let page = sections([section("Paths").rows([
            entry_row("Name", entry("")).into(),
            entry_row("Folder", entry("")).suffix(browse).into(),
            entry_row("Extra", entry("")).row_suffix(delete).into(),
            View::from(list_row("Scale").in_form().suffix(slider(0.5, |_, _| ()))),
        ])]);
        let mut found = Vec::new();
        rows(&drawn(page, 700.0, 900.0), 0.0, &mut found);
        let [plain, inline, trailing, slider_row] = found[..] else {
            panic!("four rows: {found:?}");
        };
        for row in [plain, inline, trailing, slider_row] {
            assert_eq!(row.1, plain.1, "left edge aligned: {found:?}");
            assert_eq!(row.2, plain.2, "right edge aligned: {found:?}");
            assert_eq!(
                row.2 - row.1,
                CONTROL_WIDTH,
                "exact control width: {found:?}"
            );
        }
    }

    fn sliders(node: &Node<()>, left: f32, found: &mut Vec<(f32, f32)>) {
        let left = left + node.place.x;
        if node
            .handlers
            .get()
            .and_then(|h| h.access.as_deref())
            .and_then(|access| access.role)
            == Some(Role::Slider)
        {
            found.push((left, left + node.place.width));
            return;
        }
        for child in &node.children {
            sliders(child, left, found);
        }
    }

    #[test]
    fn in_less_room_fields_and_sliders_go_under_their_titles() {
        let found = mixed(300.0);
        let [field, slider, switch] = found[..] else {
            panic!("three rows: {found:?}");
        };
        for control in [field, slider] {
            assert_eq!(control.1, control.0, "under its title: {found:?}");
            assert_eq!(control.2, control.3, "across the row: {found:?}");
        }
        assert_eq!(switch.2, switch.3, "the switch at its row's end: {found:?}");
        assert!(switch.1 > switch.0, "beside its title: {found:?}");
    }

    #[test]
    fn a_wide_page_keeps_its_column_in_the_middle_its_headings_over_their_groups() {
        let narrow = laid(700.0);
        let wide = laid(1400.0);
        for (narrow, wide) in narrow.iter().zip(&wide) {
            assert_eq!(wide.0 - narrow.0, 350.0, "{narrow:?} {wide:?}");
            assert_eq!(wide.2 - narrow.2, 350.0, "{narrow:?} {wide:?}");
        }
    }

    #[test]
    fn wide_non_expanding_suffix_stacks_in_form_at_narrow_width() {
        use crate::rows::{Toggle, toggle_group};

        let make = || {
            sections([
                section("Theme").rows([list_row("Appearance").in_form().suffix(toggle_group(
                    [
                        Toggle::text("System", ()),
                        Toggle::text("Light", ()),
                        Toggle::text("Dark", ()),
                    ],
                    Some(0),
                ))]),
            ])
        };

        let mut wide = Vec::new();
        rows(&drawn(make(), 700.0, 400.0), 0.0, &mut wide);
        let [wide_row] = wide[..] else {
            panic!("one row: {wide:?}");
        };
        assert!(
            wide_row.1 > wide_row.0,
            "at 700 px toggle_group stays trailing beside title: {wide_row:?}"
        );

        let mut narrow = Vec::new();
        rows(&drawn(make(), 360.0, 400.0), 0.0, &mut narrow);
        let [narrow_row] = narrow[..] else {
            panic!("one row: {narrow:?}");
        };
        assert_eq!(
            narrow_row.1, narrow_row.0,
            "at 360 px wide toggle_group must stack under title: {narrow_row:?}"
        );
        assert!(
            narrow_row.2 <= narrow_row.3 + 0.5,
            "stacked toggle_group must fit within row width: {narrow_row:?}"
        );
    }

    #[test]
    fn multi_word_title_with_subtitle_and_toggle_group_stacks_at_narrow_width() {
        let make = || {
            sections([section("Form Controls").rows([
                list_row("Playback Quality")
                    .subtitle("Select preferred video streaming bitrate")
                    .in_form()
                    .suffix(empty().min_size(205.0, 32.0)),
                list_row("DPI")
                    .in_form()
                    .suffix(empty().min_size(205.0, 32.0)),
            ])])
        };

        let mut wide = Vec::new();
        rows(&drawn(make(), 700.0, 400.0), 0.0, &mut wide);
        let [wide_long, wide_short] = wide[..] else {
            panic!("two rows: {wide:?}");
        };
        assert!(
            wide_long.1 > wide_long.0 && wide_short.1 > wide_short.0,
            "at 700 px both controls stay trailing beside their titles: {wide:?}"
        );

        for width in [360.0, 380.0] {
            let mut narrow = Vec::new();
            rows(&drawn(make(), width, 400.0), 0.0, &mut narrow);
            let [narrow_long, narrow_short] = narrow[..] else {
                panic!("two rows at {width}: {narrow:?}");
            };
            assert_eq!(
                narrow_long.1, narrow_long.0,
                "at {width} px wide suffix must stack instead of crushing title/subtitle: {narrow_long:?}"
            );
            assert!(
                narrow_short.1 > narrow_short.0,
                "at {width} px short single-line title keeps suffix trailing: {narrow_short:?}"
            );
        }
    }
}

//! Laying views out: each asked how much room it takes, then given its
//! place, a width first and the height it takes at that width.

use meridian_text::{Set, Typesetter};

use crate::{
    tree::{Node, Place, Shown, Text},
    view::{Align, Axis},
};

const MEASURES: usize = 4;

fn index(axis: Axis) -> usize {
    match axis {
        Axis::Across => 0,
        Axis::Down => 1,
    }
}

impl<M> Node<M> {
    pub(crate) fn measure(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        let asked = for_size.map(f32::to_bits);
        if let Some(&(_, _, measure)) = self
            .measured
            .iter()
            .find(|(along, given, _)| *along == axis && given.map(f32::to_bits) == asked)
        {
            return measure;
        }
        let margin = self.layout.margin;
        let inner = for_size.map(|size| (size - margin.along(axis.other())).max(0.0));
        let (least, natural) = self.measure_content(axis, inner, typesetter);
        let requested = self.layout.least[index(axis)];
        let measure = (
            least.max(requested) + margin.along(axis),
            natural.max(requested) + margin.along(axis),
        );
        if self.measured.len() == MEASURES {
            self.measured.remove(0);
        }
        self.measured.push((axis, for_size, measure));
        measure
    }

    fn measure_content(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        match &mut self.shown {
            Shown::Empty => (0.0, 0.0),
            Shown::Label(text) => text.measure(axis, typesetter),
            Shown::Overlay => self
                .children
                .iter_mut()
                .map(|child| child.measure(axis, for_size, typesetter))
                .fold(
                    (0.0, 0.0),
                    |(least, natural), (child_least, child_natural)| {
                        (
                            f32::max(least, child_least),
                            f32::max(natural, child_natural),
                        )
                    },
                ),
            &mut Shown::Boxed {
                axis: along,
                spacing,
                homogeneous,
            } => {
                let count = self.children.len();
                if count == 0 {
                    return (0.0, 0.0);
                }
                let gaps = spacing * (count - 1) as f32;
                if axis == along {
                    let measures = self
                        .children
                        .iter_mut()
                        .map(|child| child.measure(axis, for_size, typesetter));
                    if homogeneous {
                        let (least, natural) = measures.fold((0.0, 0.0), |(a, b), (c, d)| {
                            (f32::max(a, c), f32::max(b, d))
                        });
                        (least * count as f32 + gaps, natural * count as f32 + gaps)
                    } else {
                        let (least, natural) =
                            measures.fold((0.0, 0.0), |(a, b), (c, d)| (a + c, b + d));
                        (least + gaps, natural + gaps)
                    }
                } else {
                    let sizes = match for_size {
                        Some(room) => self
                            .distribute(along, room, None, spacing, homogeneous, typesetter)
                            .into_iter()
                            .map(Some)
                            .collect(),
                        None => vec![None; count],
                    };
                    self.children
                        .iter_mut()
                        .zip(sizes)
                        .map(|(child, size)| child.measure(axis, size, typesetter))
                        .fold((0.0, 0.0), |(a, b), (c, d)| {
                            (f32::max(a, c), f32::max(b, d))
                        })
                }
            }
        }
    }

    fn expands(&self, axis: Axis) -> bool {
        self.layout.expand[index(axis)] || self.children.iter().any(|child| child.expands(axis))
    }

    fn distribute(
        &mut self,
        along: Axis,
        room: f32,
        across: Option<f32>,
        spacing: f32,
        homogeneous: bool,
        typesetter: &mut Typesetter,
    ) -> Vec<f32> {
        let count = self.children.len();
        let free = (room - spacing * count.saturating_sub(1) as f32).max(0.0);
        if homogeneous {
            return vec![free / count as f32; count];
        }
        let measures: Vec<(f32, f32)> = self
            .children
            .iter_mut()
            .map(|child| child.measure(along, across, typesetter))
            .collect();
        let mut sizes: Vec<f32> = measures.iter().map(|&(least, _)| least).collect();
        let mut extra = (free - sizes.iter().sum::<f32>()).max(0.0);
        let gap = |at: usize| measures[at].1 - measures[at].0;
        let mut nearest: Vec<usize> = (0..count).collect();
        nearest.sort_by(|&a, &b| gap(a).total_cmp(&gap(b)).then(a.cmp(&b)));
        for (given, &at) in nearest.iter().enumerate() {
            let share = (extra / (count - given) as f32).min(gap(at));
            sizes[at] += share;
            extra -= share;
        }
        let expanding = self
            .children
            .iter()
            .filter(|child| child.expands(along))
            .count();
        if expanding > 0 && extra > 0.0 {
            let share = extra / expanding as f32;
            for (size, child) in sizes.iter_mut().zip(&self.children) {
                if child.expands(along) {
                    *size += share;
                }
            }
        }
        sizes
    }

    pub(crate) fn allocate(&mut self, given: Place, typesetter: &mut Typesetter) {
        let margin = self.layout.margin;
        let room = Place {
            x: given.x + margin.left,
            y: given.y + margin.top,
            width: (given.width - margin.along(Axis::Across)).max(0.0),
            height: (given.height - margin.along(Axis::Down)).max(0.0),
        };
        let [align_across, align_down] = self.layout.align;
        let width = if align_across == Align::Fill {
            room.width
        } else {
            (self.measure(Axis::Across, None, typesetter).1 - margin.along(Axis::Across))
                .min(room.width)
        };
        let height = if align_down == Align::Fill {
            room.height
        } else {
            let for_width = width + margin.along(Axis::Across);
            (self.measure(Axis::Down, Some(for_width), typesetter).1 - margin.along(Axis::Down))
                .min(room.height)
        };
        self.place = Place {
            x: room.x + offset(align_across, room.width - width),
            y: room.y + offset(align_down, room.height - height),
            width,
            height,
        };
        self.allocate_content(typesetter);
    }

    fn allocate_content(&mut self, typesetter: &mut Typesetter) {
        let Place { width, height, .. } = self.place;
        match &mut self.shown {
            Shown::Empty => {}
            Shown::Label(text) => text.fit(width, typesetter),
            Shown::Overlay => {
                for child in &mut self.children {
                    child.allocate(
                        Place {
                            x: 0.0,
                            y: 0.0,
                            width,
                            height,
                        },
                        typesetter,
                    );
                }
            }
            &mut Shown::Boxed {
                axis: along,
                spacing,
                homogeneous,
            } => {
                let (room, across) = match along {
                    Axis::Across => (width, height),
                    Axis::Down => (height, width),
                };
                let sizes =
                    self.distribute(along, room, Some(across), spacing, homogeneous, typesetter);
                // Edges rounded as they add up, so that children meet on
                // whole pixels with nothing lost between them.
                let mut at = 0.0;
                for (child, size) in self.children.iter_mut().zip(sizes) {
                    let (start, end) = (f32::round(at), f32::round(at + size));
                    let place = match along {
                        Axis::Across => Place {
                            x: start,
                            y: 0.0,
                            width: end - start,
                            height,
                        },
                        Axis::Down => Place {
                            x: 0.0,
                            y: start,
                            width,
                            height: end - start,
                        },
                    };
                    child.allocate(place, typesetter);
                    at += size + spacing;
                }
            }
        }
    }
}

/// Where something aligned `align` starts in room `spare` larger than it.
fn offset(align: Align, spare: f32) -> f32 {
    match align {
        Align::Fill | Align::Start => 0.0,
        Align::Center => (spare / 2.0).floor(),
        Align::End => spare,
    }
}

impl Text {
    fn whole(&mut self, typesetter: &mut Typesetter) -> &Set {
        let Self {
            label, font, whole, ..
        } = self;
        whole.get_or_insert_with(|| typesetter.set(&label.text, font, None))
    }

    /// Measures are rounded up to whole pixels, so that text given its
    /// natural room on whole pixels is never cut short.
    fn measure(&mut self, axis: Axis, typesetter: &mut Typesetter) -> (f32, f32) {
        let whole = self.whole(typesetter);
        match axis {
            Axis::Down => (whole.height.ceil(), whole.height.ceil()),
            Axis::Across => {
                let natural = whole.width.ceil();
                if self.label.ellipsize {
                    let ellipsis = typesetter.set(&self.label.text, &self.font, Some(0.0));
                    (ellipsis.width.ceil().min(natural), natural)
                } else {
                    (natural, natural)
                }
            }
        }
    }

    fn fit(&mut self, width: f32, typesetter: &mut Typesetter) {
        let natural = self.whole(typesetter).width.ceil();
        if !self.label.ellipsize || width >= natural {
            self.fitted = None;
        } else if self
            .fitted
            .as_ref()
            .is_none_or(|(fitted, _)| fitted.to_bits() != width.to_bits())
        {
            let set = typesetter.set(&self.label.text, &self.font, Some(width));
            self.fitted = Some((width, set));
        }
    }

    pub(crate) fn shown(&self) -> Option<&Set> {
        self.fitted
            .as_ref()
            .map(|(_, set)| set)
            .or(self.whole.as_ref())
    }
}

#[cfg(test)]
#[expect(clippy::float_cmp, reason = "layout on whole pixels gives exact sizes")]
mod tests {
    use meridian_text::Typesetter;

    use crate::{
        tree::{Node, Place},
        view::{Align, Axis, Sides, column, empty, label, overlay, row},
    };

    fn laid_out(view: crate::View<()>, width: f32, height: f32) -> Node<()> {
        let mut node = Node::new(view);
        node.allocate(
            Place {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
            &mut Typesetter::default(),
        );
        node
    }

    fn places(node: &Node<()>) -> Vec<(f32, f32, f32, f32)> {
        node.children
            .iter()
            .map(|child| {
                (
                    child.place.x,
                    child.place.y,
                    child.place.width,
                    child.place.height,
                )
            })
            .collect()
    }

    #[test]
    fn room_left_over_goes_to_the_children_that_expand() {
        let node = laid_out(
            row([
                empty().least(10.0, 10.0),
                empty().least(20.0, 10.0).expand(true, false),
                empty().least(10.0, 10.0).expand(true, false),
            ])
            .spacing(5.0),
            100.0,
            30.0,
        );
        assert_eq!(
            places(&node),
            [
                (0.0, 0.0, 10.0, 30.0),
                (15.0, 0.0, 45.0, 30.0),
                (65.0, 0.0, 35.0, 30.0)
            ]
        );
    }

    #[test]
    fn a_child_expanding_makes_the_box_it_is_in_expand() {
        let node = laid_out(
            row([
                empty().least(10.0, 10.0),
                column([empty().expand(true, false)]),
            ]),
            100.0,
            10.0,
        );
        assert_eq!(places(&node)[1], (10.0, 0.0, 90.0, 10.0));
    }

    #[test]
    fn room_short_of_natural_sizes_is_shared_none_given_more_than_it_lacks() {
        let mut typesetter = Typesetter::default();
        let mut long = Node::<()>::new(label("A label far too long for its room").ellipsize());
        let mut short = Node::<()>::new(label("Short").ellipsize());
        let (long_least, long_natural) = long.measure(Axis::Across, None, &mut typesetter);
        let (short_least, short_natural) = short.measure(Axis::Across, None, &mut typesetter);
        assert!(long_least < long_natural && short_least < short_natural);
        let short_lacks = short_natural - short_least;
        let width = long_least + short_least + 2.0 * short_lacks + 10.0;
        let node = laid_out(
            row([
                label("A label far too long for its room").ellipsize(),
                label("Short").ellipsize(),
            ]),
            width,
            20.0,
        );
        let placed = places(&node);
        assert!(long_natural - long_least > short_lacks + 10.0);
        assert_eq!(placed[0].2, long_least + short_lacks + 10.0);
        assert_eq!(placed[1].2, short_natural);
    }

    #[test]
    fn a_homogeneous_box_gives_each_child_as_much() {
        let node = laid_out(
            row([empty().least(40.0, 10.0), empty().least(10.0, 10.0)])
                .homogeneous()
                .spacing(10.0),
            110.0,
            10.0,
        );
        assert_eq!(
            places(&node),
            [(0.0, 0.0, 50.0, 10.0), (60.0, 0.0, 50.0, 10.0)]
        );
    }

    #[test]
    fn an_aligned_view_takes_its_natural_size_inside_its_margins() {
        let node = laid_out(
            overlay([empty()
                .least(10.0, 20.0)
                .margin(Sides::all(5.0))
                .align(Align::Center, Align::End)]),
            100.0,
            100.0,
        );
        assert_eq!(places(&node), [(45.0, 75.0, 10.0, 20.0)]);
    }

    #[test]
    fn an_ellipsized_label_takes_less_than_its_text() {
        let mut typesetter = Typesetter::default();
        let mut whole = Node::<()>::new(label("Something long to cut short"));
        let mut cut = Node::<()>::new(label("Something long to cut short").ellipsize());
        let (least, natural) = whole.measure(Axis::Across, None, &mut typesetter);
        assert_eq!(least, natural);
        let (least, cut_natural) = cut.measure(Axis::Across, None, &mut typesetter);
        assert_eq!(cut_natural, natural);
        assert!(least > 0.0 && least < natural / 4.0);
    }
}

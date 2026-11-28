//! Text and text fields measured, set and fitted to their room.

use meridian_text::{Breaks, Justify, Set, StyleSpan, Typesetter};

use crate::{
    entry::{self, Field},
    tree::Text,
    view::{Align, Axis, Label, TextSpan},
};

fn style_spans(spans: &[TextSpan]) -> Vec<StyleSpan> {
    spans
        .iter()
        .filter(|span| span.weight.is_some() || span.italic || span.monospace)
        .map(|span| StyleSpan {
            range: span.range.clone(),
            weight: span.weight,
            italic: span.italic,
            monospace: span.monospace,
        })
        .collect()
}

impl Field {
    pub(super) fn measure(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        match axis {
            Axis::Across if self.natural_width => {
                let shown = self.shown().into_owned();
                let natural = typesetter
                    .editable_in(&shown, &self.font, None)
                    .set
                    .width
                    .ceil();
                let least = if self.lines {
                    typesetter
                        .narrowest(&shown, &self.font, Breaks::Anywhere)
                        .ceil()
                        .min(natural)
                } else {
                    natural
                };
                (least, natural)
            }
            Axis::Across => entry::WIDTH,
            Axis::Down if self.lines => {
                if let Some(width) = for_size {
                    let gutter = self.gutter_width(typesetter);
                    self.wrap_in((width - gutter).max(1.0));
                }
                let line = typesetter.editable("", &self.font).set.height;
                let height = self.line(typesetter).set.height.max(line);
                if self.natural_width {
                    (height, height)
                } else {
                    (line, height)
                }
            }
            Axis::Down => {
                let height = self.line(typesetter).set.height;
                (height, height)
            }
        }
    }
}

impl Text {
    fn whole(&mut self, typesetter: &mut Typesetter) -> &Set {
        let Self {
            label, font, whole, ..
        } = self;
        whole.get_or_insert_with(|| {
            let styled = style_spans(&label.spans);
            let set = if styled.is_empty() {
                typesetter.set(&label.text, font, None)
            } else {
                typesetter.set_styled(&label.text, font, None, &styled)
            };
            let Some(largest) = label.fitting else {
                return set;
            };
            let wide = if set.width > 0.0 {
                set.height / set.width
            } else {
                1.0
            };
            *font = font.clone().pixel_size(largest * wide.min(1.0));
            if styled.is_empty() {
                typesetter.set(&label.text, font, None)
            } else {
                typesetter.set_styled(&label.text, font, None, &styled)
            }
        })
    }

    /// Measures are rounded up to whole pixels, so that text given its
    /// natural room on whole pixels is never cut short.
    /// A wrapped label is as tall as it is wrapped to the width it is
    /// measured for.
    pub(super) fn measure(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        match axis {
            Axis::Down => {
                let height = match for_size {
                    Some(width) if self.label.wrap => {
                        self.fit(width, typesetter);
                        self.shown().map_or(0.0, |set| set.height)
                    }
                    _ => self.whole(typesetter).height,
                };
                (height.ceil(), height.ceil())
            }
            Axis::Across => {
                let natural = self.whole(typesetter).width.ceil();
                let least = if self.label.ellipsize || self.label.lines.is_some() {
                    // Cut short to no room, a line with anything in it is
                    // its ellipsis.
                    if natural > 0.0 {
                        typesetter.ellipsis(&self.font)
                    } else {
                        0.0
                    }
                } else if self.label.wrap {
                    let breaks = if self.label.whole_words {
                        Breaks::BetweenWords
                    } else {
                        Breaks::Anywhere
                    };
                    typesetter.narrowest(&self.label.text, &self.font, breaks)
                } else {
                    natural
                };
                let least = least.ceil().min(natural);
                let widest = self.label.widest.unwrap_or(f32::INFINITY);
                (least, natural.min(widest).max(least))
            }
        }
    }

    pub(super) fn fit(&mut self, width: f32, typesetter: &mut Typesetter) {
        let natural = self.whole(typesetter).width.ceil();
        let fits_whole = width >= natural
            && (!self.label.wrap
                || (!self.label.centred
                    && !self.label.text.contains('\n')
                    && self.label.lines.is_none_or(|n| n >= 1)));
        if (!self.label.wrap && !self.label.ellipsize) || fits_whole {
            self.fitted = None;
        } else if self
            .fitted
            .as_ref()
            .is_none_or(|(fitted, _)| fitted.to_bits() != width.to_bits())
        {
            let Label {
                text,
                wrap,
                centred,
                lines,
                in_middle,
                whole_words,
                spans,
                ..
            } = &self.label;
            let styled = style_spans(spans);
            let set = if !styled.is_empty() {
                if *wrap {
                    let justify = if *centred {
                        Justify::Centre
                    } else {
                        Justify::Start
                    };
                    let breaks = if *whole_words {
                        Breaks::BetweenWords
                    } else {
                        Breaks::Anywhere
                    };
                    typesetter.wrapped_styled(
                        text,
                        &self.font,
                        width,
                        *lines,
                        (justify, breaks),
                        &styled,
                    )
                } else {
                    typesetter.set_styled(text, &self.font, Some(width), &styled)
                }
            } else if *wrap {
                let justify = if *centred {
                    Justify::Centre
                } else {
                    Justify::Start
                };
                let breaks = if *whole_words {
                    Breaks::BetweenWords
                } else {
                    Breaks::Anywhere
                };
                if *in_middle {
                    typesetter.wrapped_cut_in_middle(
                        text,
                        &self.font,
                        width,
                        *lines,
                        (justify, breaks),
                    )
                } else {
                    typesetter.wrapped(text, &self.font, width, *lines, (justify, breaks))
                }
            } else if *in_middle {
                typesetter.set_cut_in_middle(text, &self.font, width)
            } else {
                typesetter.set(text, &self.font, Some(width))
            };
            self.fitted = Some((width, set));
        }
    }

    pub(crate) fn shown(&self) -> Option<&Set> {
        self.fitted
            .as_ref()
            .map(|(_, set)| set)
            .or(self.whole.as_ref())
    }

    /// Where its text is drawn from in a place `width` by `height`, put
    /// along it as `aligned` says.
    pub(crate) fn origin(&self, width: f32, height: f32, aligned: Align) -> Option<(f32, f32)> {
        let set = self.shown()?;
        let room = width - set.width;
        let x = match aligned {
            Align::Start => 0.0,
            Align::End => room.floor(),
            Align::Center | Align::Fill => (room / 2.0).floor(),
            Align::Fraction(share) => (room * share.clamp(0.0, 1.0)).floor(),
        };
        Some((x, ((height - set.height) / 2.0).floor()))
    }

    pub(crate) fn link_at(&self, (x, y): (f32, f32)) -> Option<usize> {
        let spot = self.shown()?.spots.iter().find(|spot| {
            !spot.text.is_empty()
                && (spot.left..spot.right).contains(&x)
                && (spot.top..spot.bottom).contains(&y)
        })?;
        self.label
            .links
            .iter()
            .position(|link| link.start <= spot.text.start && spot.text.end <= link.end)
    }
}

//! Text shaped and laid out with the session's fonts into runs of glyphs,
//! each run one face at one size, for a renderer to draw.

mod editable;
mod elide;
mod emoji;
mod font;
mod set;
mod wrap;

use std::{borrow::Cow, collections::HashMap, path::PathBuf};

use parley::{
    Alignment, AlignmentOptions, FontContext, FontFamily, FontFamilyName, FontFeatures, FontStyle,
    FontVariations, GenericFamily, Layout, LayoutContext, OverflowWrap, RangedBuilder,
    StyleProperty,
};

pub use editable::Editable;
pub use font::{Font, StyleSpan, families, register_font_file, registered_font_files};
pub use parley::{FontData, FontWeight as Weight, fontique::Blob};
pub use set::{Glyph, Run, Set, Spot};
pub use wrap::{Breaks, Justify};

use font::{MONOSPACE, SessionFonts};
use set::Kept;

/// Sets text in the session's fonts, found through its font
/// configuration, falling back to whichever has a character the font asked
/// for lacks.
pub struct Typesetter {
    fonts: FontContext,
    layouts: LayoutContext<()>,
    sources: HashMap<u64, Option<(PathBuf, u32)>>,
    session: SessionFonts,
}

impl std::fmt::Debug for Typesetter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Typesetter").finish_non_exhaustive()
    }
}

impl Default for Typesetter {
    fn default() -> Self {
        let mut fonts = FontContext::new();
        font::register_all_into(&mut fonts);
        Self {
            fonts,
            layouts: LayoutContext::new(),
            sources: HashMap::new(),
            session: SessionFonts::default(),
        }
    }
}

impl Typesetter {
    /// Sets text in the interface font in `interface`, a description as
    /// "Cantarell 12", and all text `scale` times as large, as the session
    /// asks: whether that changed what text is set in. With no family named
    /// the interface font is the session's sans-serif.
    pub fn follow_session(&mut self, interface: &str, scale: f64) -> bool {
        let session = SessionFonts::from_interface(interface, scale);
        if session == self.session {
            return false;
        }
        self.session = session;
        true
    }

    /// `text` set in `font` with inline `spans`, wrapped to `width` when
    /// given one.
    pub fn set_styled(
        &mut self,
        text: &str,
        font: &Font,
        width: Option<f32>,
        spans: &[StyleSpan],
    ) -> Set {
        let laid =
            self.lay_out_styled(text, font, width, Breaks::Anywhere, Alignment::Start, spans);
        let mut set = Set::default();
        set.add(&laid, Kept::Whole, 0);
        set
    }

    /// Whether `font`, or the fonts falling back for it, have glyphs for
    /// all of `text`.
    pub fn draws(&mut self, text: &str, font: &Font) -> bool {
        let mut set = Set::default();
        set.add(&self.lay_out(text, font, None), Kept::Whole, 0);
        let mut glyphs = set.runs.iter().flat_map(|run| &run.glyphs).peekable();
        glyphs.peek().is_some() && glyphs.all(|glyph| glyph.id != 0)
    }

    /// The file a run's font was read from and its index there, for what
    /// names fonts by file: found through the family its name table
    /// gives, as the bytes the typesetter holds of it. None for a font not
    /// from a file.
    pub fn source(&mut self, font: &FontData) -> Option<(PathBuf, u32)> {
        let id = font.data.id();
        if let Some(source) = self.sources.get(&id) {
            return source.clone();
        }
        let source = font::find_source(&mut self.fonts, font);
        self.sources.insert(id, source.clone());
        source
    }

    pub(crate) fn lay_out(&mut self, line: &str, font: &Font, width: Option<f32>) -> Layout<()> {
        self.lay_out_breaking(line, font, width, Breaks::Anywhere, Alignment::Start)
    }

    pub(crate) fn lay_out_breaking(
        &mut self,
        line: &str,
        font: &Font,
        width: Option<f32>,
        breaks: Breaks,
        alignment: Alignment,
    ) -> Layout<()> {
        self.lay_out_styled(line, font, width, breaks, alignment, &[])
    }

    pub(crate) fn lay_out_styled(
        &mut self,
        line: &str,
        font: &Font,
        width: Option<f32>,
        breaks: Breaks,
        alignment: Alignment,
        spans: &[StyleSpan],
    ) -> Layout<()> {
        let (stack, size) = self.session.of(font);
        let features = font.features();
        let mut builder = self
            .layouts
            .ranged_builder(&mut self.fonts, line, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::List(Cow::Borrowed(
            stack,
        ))));
        builder.push_default(StyleProperty::FontSize(size));
        builder.push_default(StyleProperty::FontWeight(font.weight));
        builder.push_default(StyleProperty::FontStyle(font.style));
        builder.push_default(StyleProperty::FontWidth(font.width));
        builder.push_default(StyleProperty::FontVariations(FontVariations::List(
            Cow::Borrowed(&font.variations),
        )));
        builder.push_default(StyleProperty::FontFeatures(FontFeatures::List(
            Cow::Borrowed(&features),
        )));
        builder.push_default(StyleProperty::OverflowWrap(match breaks {
            Breaks::Anywhere => OverflowWrap::Anywhere,
            Breaks::BetweenWords => OverflowWrap::Normal,
        }));
        push_style_spans(&mut builder, line, spans);
        push_emoji_fallback(&mut builder, line, stack);
        let mut layout = builder.build(line);
        layout.set_alignment(alignment, AlignmentOptions::default());
        layout.break_all_lines(width);
        layout
    }
}

fn push_style_spans(builder: &mut RangedBuilder<'_, ()>, line: &str, spans: &[StyleSpan]) {
    for span in spans {
        let start = line.floor_char_boundary(span.range.start.min(line.len()));
        let end = line.ceil_char_boundary(span.range.end.min(line.len()));
        if start >= end {
            continue;
        }
        if let Some(weight) = span.weight {
            builder.push(StyleProperty::FontWeight(weight), start..end);
        }
        if span.italic {
            builder.push(StyleProperty::FontStyle(FontStyle::Italic), start..end);
        }
        if span.monospace {
            builder.push(
                StyleProperty::FontFamily(FontFamily::List(Cow::Borrowed(MONOSPACE))),
                start..end,
            );
        }
    }
}

fn push_emoji_fallback(
    builder: &mut RangedBuilder<'_, ()>,
    line: &str,
    stack: &[FontFamilyName<'static>],
) {
    let emoji_ranges = emoji::presentation_ranges(line);
    if emoji_ranges.is_empty() {
        return;
    }
    let emoji_family = FontFamilyName::Generic(GenericFamily::Emoji);
    let mut emoji_stack = Vec::with_capacity(stack.len() + 1);
    emoji_stack.push(emoji_family.clone());
    emoji_stack.extend(stack.iter().filter(|&f| *f != emoji_family).cloned());
    for range in emoji_ranges {
        builder.push(
            StyleProperty::FontFamily(FontFamily::List(Cow::Borrowed(&emoji_stack))),
            range,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::sans;

    #[test]
    fn text_is_drawn_where_fonts_have_glyphs_for_all_of_it() {
        let mut typesetter = Typesetter::default();
        assert!(typesetter.draws("a", &sans()));
        assert!(
            typesetter.draws("\u{2744}\u{fe0f}", &sans()),
            "a snowflake in its emoji presentation"
        );
        assert!(
            typesetter.draws("\u{1FAEB}", &Font::from_description("Noto Sans 11")),
            "an emoji newer than the typesetter, after a face of text"
        );
        assert!(!typesetter.draws("a\u{10FFFD}", &sans()), "private use");
    }

    #[test]
    fn emoji_presentation_sequences_prefer_emoji_font() {
        let mut typesetter = Typesetter::default();
        let font = sans();
        let is_color = |run: &Run| {
            skrifa::FontRef::from_index(run.font.data.as_ref(), run.font.index)
                .ok()
                .is_some_and(|face| {
                    use skrifa::raw::TableProvider;
                    face.colr().is_ok() || face.cbdt().is_ok() || face.sbix().is_ok()
                })
        };
        let emoji_present = typesetter.set("\u{1F600}", &font, None);
        if !emoji_present.runs.iter().any(is_color) {
            return;
        }
        for sample in [
            "\u{2764}\u{fe0f}",
            "\u{2600}\u{fe0f}",
            "\u{26a0}\u{fe0f}",
            "\u{2b1c}",
        ] {
            let set = typesetter.set(sample, &font, None);
            assert!(
                set.runs.iter().any(is_color),
                "{sample:?} should pick a color emoji font, got {:?}",
                set.runs
                    .iter()
                    .map(|run| typesetter.source(&run.font))
                    .collect::<Vec<_>>()
            );
        }
        let text_heart = typesetter.set("\u{2764}\u{fe0e}", &font, None);
        assert!(
            text_heart.runs.iter().all(|run| !is_color(run)),
            "VS15 text presentation should stay on the text font"
        );
        let digits = typesetter.set("12345 # *", &font, None);
        assert!(
            digits.runs.iter().all(|run| !is_color(run)),
            "plain ASCII digits and symbols must stay on the text font"
        );
    }
}

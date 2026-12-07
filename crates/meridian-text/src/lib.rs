//! Text shaped and laid out with the session's fonts into runs of glyphs,
//! each run one face at one size, for a renderer to draw.

mod emoji;

use std::{
    borrow::Cow,
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use parley::{
    Affinity, Alignment, AlignmentOptions, Cluster, Cursor, FontContext, FontFamily,
    FontFamilyName, FontFeature, FontFeatures, FontStyle, FontVariation, FontVariations,
    FontWeight, FontWidth, GenericFamily, Layout, LayoutContext, Line, OverflowWrap,
    PositionedLayoutItem, Selection, StyleProperty, fontique::SourceKind, setting::Tag,
};
use skrifa::{FontRef, MetadataProvider, string::StringId};

pub use parley::{FontData, FontWeight as Weight, fontique::Blob};

const PIXELS_A_POINT: f32 = 96.0 / 72.0;

const INTERFACE_POINTS: f32 = 11.0;

const SANS: &[FontFamilyName<'static>] = &[
    FontFamilyName::Generic(GenericFamily::SansSerif),
    FontFamilyName::Generic(GenericFamily::Emoji),
];

const MONOSPACE: &[FontFamilyName<'static>] = &[
    FontFamilyName::Generic(GenericFamily::Monospace),
    FontFamilyName::Generic(GenericFamily::SansSerif),
    FontFamilyName::Generic(GenericFamily::Emoji),
];

const TABULAR: FontFeature = FontFeature::new(Tag::new(b"tnum"), 1);

/// What a line too long for its room ends in.
const ELLIPSIS: &str = "\u{2026}";

/// Inline typographic style override for a byte range of a text string.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleSpan {
    pub range: Range<usize>,
    pub weight: Option<Weight>,
    pub italic: bool,
    pub monospace: bool,
}

/// Where each line of wrapped text goes along the widest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Justify {
    #[default]
    Start,
    Centre,
}

/// Where wrapped text breaks its lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Breaks {
    /// Between words, and inside a word wider than its line.
    #[default]
    Anywhere,
    /// Only between words, a word wider than its line cut short there with
    /// an ellipsis, as a title is.
    BetweenWords,
}

/// Minimum characters kept on the trailing line of a mid-word emergency wrap
/// when pulling the break back still fits within the line width, preventing
/// single-character orphans and split filename extensions.
const MIN_BROKEN_TAIL: usize = 3;

type RebalancedSplit = (Range<usize>, usize, usize);

type Prelaid = (Layout<()>, Option<RebalancedSplit>);

enum Rebalance {
    Cached(Option<RebalancedSplit>),
    Compute,
}

struct Wrapping<'a> {
    font: &'a Font,
    width: f32,
    align_width: f32,
    justify: Justify,
    breaks: Breaks,
    in_middle: bool,
}

/// A font: the interface font, the session's monospace or families a
/// description names, the first that has a glyph drawing it, its style and
/// its size. The constants are the sizes and weights text takes by what it
/// is, and a font goes from one of them to another weight or size:
/// `Font::HEADING.tabular()`, `Font::SMALL.bold()`, `Font::BODY.size(13.0)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Font {
    families: Cow<'static, [FontFamilyName<'static>]>,
    stack: Cow<'static, [FontFamilyName<'static>]>,
    interface: bool,
    weight: FontWeight,
    style: FontStyle,
    width: FontWidth,
    size: f32,
    variations: Vec<FontVariation>,
    features: Vec<FontFeature>,
    tabular: bool,
}

impl Font {
    /// Body text, in the interface font.
    pub const BODY: Self = Self {
        families: Cow::Borrowed(&[]),
        stack: Cow::Borrowed(&[]),
        interface: true,
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
        width: FontWidth::NORMAL,
        size: INTERFACE_POINTS * PIXELS_A_POINT,
        variations: Vec::new(),
        features: Vec::new(),
        tabular: false,
    };
    /// A heading, a group's title.
    pub const HEADING: Self = Self::BODY.bold();
    /// A page's or a card's title.
    pub const TITLE: Self = Self::BODY.weight(Weight::EXTRA_BOLD).size(15.0);
    /// A root page's large title.
    pub const LARGE_TITLE: Self = Self::BODY.weight(Weight::EXTRA_BOLD).size(26.0);
    /// What goes smaller over or under what matters more: a caption, a
    /// row's subtitle.
    pub const SMALL: Self = Self::BODY.size(9.0);
    /// Monospace text, at the body's size.
    pub const MONOSPACE: Self = Self {
        families: Cow::Borrowed(&[FontFamilyName::Generic(GenericFamily::Monospace)]),
        stack: Cow::Borrowed(MONOSPACE),
        interface: false,
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
        width: FontWidth::NORMAL,
        size: INTERFACE_POINTS * PIXELS_A_POINT,
        variations: Vec::new(),
        features: Vec::new(),
        tabular: false,
    };

    /// The font a description in the session's settings names, as
    /// "Cantarell Bold 11": families, style words, a size in points (or
    /// pixels, ending in "px"), then axes as "@wght=650,wdth=90" and
    /// OpenType features as "#tnum=1,zero". What it leaves out is the
    /// regular face at 10 points.
    pub fn from_description(description: &str) -> Self {
        let mut font = Self {
            interface: false,
            size: 10.0 * PIXELS_A_POINT,
            ..Self::BODY
        };
        let mut words: Vec<&str> = description.split_whitespace().collect();
        while let Some(word) = words.last() {
            if let Some(axes) = word.strip_prefix('@') {
                font.variations
                    .extend(axes.split(',').filter_map(variation));
            } else if let Some(features) = word.strip_prefix('#') {
                font.features
                    .extend(features.split(',').filter_map(feature));
            } else {
                break;
            }
            words.pop();
        }
        if let Some(size) = words.last().and_then(|word| size(word)) {
            font.size = size;
            words.pop();
        }
        while let Some(word) = words.last()
            && font.style_word(word)
        {
            words.pop();
        }
        font.family(&words.join(" "))
    }

    /// The same font in `families`, a list as "Cantarell, sans-serif", as a
    /// font chosen in the session's settings is shown; none named leaves the
    /// typesetter its own.
    #[must_use]
    pub fn family(mut self, families: &str) -> Self {
        let families: Vec<_> = families
            .split(',')
            .map(str::trim)
            .filter(|family| !family.is_empty())
            .map(family)
            .collect();
        // Sans-serif goes before the emoji, which have digits and spaces of
        // their own: a family not installed would otherwise have those
        // drawn as emoji.
        let emoji = FontFamilyName::Generic(GenericFamily::Emoji);
        let sans = FontFamilyName::Generic(GenericFamily::SansSerif);
        let mut stack = families.clone();
        if !stack.is_empty() && !stack.contains(&emoji) {
            if !stack.contains(&sans) {
                stack.push(sans);
            }
            stack.push(emoji);
        }
        self.families = Cow::Owned(families);
        self.stack = Cow::Owned(stack);
        self.interface = false;
        self
    }

    /// The same font at `points`.
    #[must_use]
    pub const fn size(mut self, points: f32) -> Self {
        self.size = points * PIXELS_A_POINT;
        self
    }

    /// The same font at `pixels` logical pixels.
    #[must_use]
    pub const fn pixel_size(mut self, pixels: f32) -> Self {
        self.size = pixels;
        self
    }

    /// The same font at `weight`.
    #[must_use]
    pub const fn weight(mut self, weight: Weight) -> Self {
        self.weight = weight;
        self
    }

    /// The same font in bold.
    #[must_use]
    pub const fn bold(self) -> Self {
        self.weight(Weight::BOLD)
    }

    /// The same font slanted, in its italic.
    #[must_use]
    pub const fn italic(mut self) -> Self {
        self.style = FontStyle::Italic;
        self
    }

    /// The same font with every digit as wide, for figures that change in
    /// place, as a clock's or a counter's.
    #[must_use]
    pub const fn tabular(mut self) -> Self {
        self.tabular = true;
        self
    }

    fn features(&self) -> Cow<'_, [FontFeature]> {
        match (self.tabular, self.features.is_empty()) {
            (false, _) => Cow::Borrowed(&self.features),
            (true, true) => Cow::Borrowed(&[TABULAR]),
            (true, false) => Cow::Owned([&self.features[..], &[TABULAR]].concat()),
        }
    }

    /// What a description names, as it is written: its families, its style
    /// words, and its size as written, if it has one, as "11" or "14px".
    pub fn parts(description: &str) -> (String, Vec<String>, Option<String>) {
        let mut words: Vec<&str> = description
            .split_whitespace()
            .filter(|word| !word.starts_with('@') && !word.starts_with('#'))
            .collect();
        let size = words
            .last()
            .filter(|word| size(word).is_some())
            .map(|word| (*word).to_owned());
        if size.is_some() {
            words.pop();
        }
        let mut styles = Vec::new();
        let mut font = Self::from_description("");
        while let Some(word) = words.last()
            && font.style_word(word)
        {
            styles.insert(0, (*word).to_owned());
            words.pop();
        }
        (words.join(" "), styles, size)
    }

    /// Its size in logical pixels, before the session sets it larger.
    pub fn pixels(&self) -> f32 {
        self.size
    }

    fn style_word(&mut self, word: &str) -> bool {
        let word = word.replace('-', "").to_ascii_lowercase();
        let weight = match word.as_str() {
            "thin" => Some(FontWeight::THIN),
            "ultralight" | "extralight" => Some(FontWeight::EXTRA_LIGHT),
            "light" => Some(FontWeight::LIGHT),
            "semilight" | "demilight" => Some(FontWeight::SEMI_LIGHT),
            "book" => Some(FontWeight::new(380.0)),
            "regular" => Some(FontWeight::NORMAL),
            "medium" => Some(FontWeight::MEDIUM),
            "semibold" | "demibold" => Some(FontWeight::SEMI_BOLD),
            "bold" => Some(FontWeight::BOLD),
            "ultrabold" | "extrabold" => Some(FontWeight::EXTRA_BOLD),
            "heavy" | "black" => Some(FontWeight::BLACK),
            "ultrablack" | "extrablack" => Some(FontWeight::EXTRA_BLACK),
            _ => None,
        };
        let width = match word.as_str() {
            "ultracondensed" => Some(FontWidth::ULTRA_CONDENSED),
            "extracondensed" => Some(FontWidth::EXTRA_CONDENSED),
            "condensed" => Some(FontWidth::CONDENSED),
            "semicondensed" => Some(FontWidth::SEMI_CONDENSED),
            "semiexpanded" => Some(FontWidth::SEMI_EXPANDED),
            "expanded" => Some(FontWidth::EXPANDED),
            "extraexpanded" => Some(FontWidth::EXTRA_EXPANDED),
            "ultraexpanded" => Some(FontWidth::ULTRA_EXPANDED),
            _ => None,
        };
        let style = match word.as_str() {
            "roman" => Some(FontStyle::Normal),
            "italic" => Some(FontStyle::Italic),
            "oblique" => Some(FontStyle::Oblique(None)),
            _ => None,
        };
        if let Some(weight) = weight {
            self.weight = weight;
        } else if let Some(width) = width {
            self.width = width;
        } else if let Some(style) = style {
            self.style = style;
        } else {
            // Words for small capitals and for which way text is turned
            // are taken but change nothing drawn here.
            return matches!(
                word.as_str(),
                "normal"
                    | "smallcaps"
                    | "allsmallcaps"
                    | "petitecaps"
                    | "allpetitecaps"
                    | "unicase"
                    | "titlecaps"
                    | "notrotated"
                    | "south"
                    | "upsidedown"
                    | "north"
                    | "rotatedleft"
                    | "east"
                    | "rotatedright"
                    | "west"
            );
        }
        true
    }
}

impl std::fmt::Display for Font {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let families: Vec<String> = self
            .families
            .iter()
            .map(|family| match family {
                FontFamilyName::Named(name) => name.to_string(),
                FontFamilyName::Generic(generic) => generic.to_string(),
            })
            .collect();
        let weight = match self.weight.value() {
            100.0 => Some("Thin"),
            200.0 => Some("ExtraLight"),
            300.0 => Some("Light"),
            350.0 => Some("SemiLight"),
            500.0 => Some("Medium"),
            600.0 => Some("SemiBold"),
            700.0 => Some("Bold"),
            800.0 => Some("ExtraBold"),
            900.0 => Some("Black"),
            950.0 => Some("ExtraBlack"),
            _ => None,
        };
        let points = (self.size / PIXELS_A_POINT * 100.0).round() / 100.0;
        let mut words = vec![families.join(", ")];
        words.extend(weight.map(str::to_owned));
        if self.style == FontStyle::Italic {
            words.push("Italic".to_owned());
        }
        words.push(points.to_string());
        if self.tabular {
            words.push("#tnum=1".to_owned());
        }
        words.retain(|word| !word.is_empty());
        formatter.write_str(&words.join(" "))
    }
}

fn size(word: &str) -> Option<f32> {
    let (number, scale) = match word.strip_suffix("px") {
        Some(pixels) => (pixels, 1.0),
        None => (word, PIXELS_A_POINT),
    };
    let size: f32 = number.parse().ok()?;
    (size.is_finite() && size > 0.0).then_some(size * scale)
}

fn variation(axis: &str) -> Option<FontVariation> {
    let (tag, value) = axis.split_once('=')?;
    let tag: [u8; 4] = tag.as_bytes().try_into().ok()?;
    let value: f32 = value.parse().ok()?;
    value
        .is_finite()
        .then(|| FontVariation::new(Tag::new(&tag), value))
}

fn feature(setting: &str) -> Option<FontFeature> {
    let (tag, value) = setting.split_once('=').unwrap_or((setting, "1"));
    let tag: [u8; 4] = tag.as_bytes().try_into().ok()?;
    Some(FontFeature::new(Tag::new(&tag), value.parse().ok()?))
}

fn family(name: &str) -> FontFamilyName<'static> {
    let generic = match name.to_ascii_lowercase().as_str() {
        "sans" | "sans-serif" => Some(GenericFamily::SansSerif),
        "serif" => Some(GenericFamily::Serif),
        "monospace" | "mono" => Some(GenericFamily::Monospace),
        "system-ui" => Some(GenericFamily::SystemUi),
        "cursive" => Some(GenericFamily::Cursive),
        "fantasy" => Some(GenericFamily::Fantasy),
        "emoji" => Some(GenericFamily::Emoji),
        _ => None,
    };
    generic.map_or_else(
        || FontFamilyName::Named(Cow::Owned(name.to_owned())),
        FontFamilyName::Generic,
    )
}

/// Glyphs of one face at one size, at a point in its variation space.
#[derive(Debug, Clone)]
pub struct Run {
    pub font: FontData,
    /// The face's variation coordinates, normalized, as 2.14 fixed.
    pub coords: Vec<i16>,
    /// In logical pixels.
    pub size: f32,
    pub glyphs: Vec<Glyph>,
}

/// A glyph and where its pen is, its baseline down from the top of the
/// text, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glyph {
    pub id: u32,
    pub x: f32,
    pub y: f32,
}

/// Text set: how much room it takes, in logical pixels, its glyphs, and
/// where each cluster of them is.
#[derive(Debug, Clone, Default)]
pub struct Set {
    pub width: f32,
    pub height: f32,
    pub runs: Vec<Run>,
    pub spots: Vec<Spot>,
}

/// Where a cluster of glyphs is drawn, in logical pixels from the top left
/// of the text, and the bytes of the text set it stands for: none, at the
/// cut, for an ellipsis put in. Its underline is where its font has one.
#[derive(Debug, Clone, PartialEq)]
pub struct Spot {
    pub text: Range<usize>,
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
    pub underline: f32,
    pub underline_size: f32,
}

#[derive(Debug, Clone, Copy)]
enum Kept {
    Whole,
    Start(usize),
    Ends(usize, usize),
}

impl Kept {
    fn of(self, range: Range<usize>, at: usize) -> Range<usize> {
        let line = match self {
            Self::Whole => range,
            Self::Start(kept) if range.start >= kept => kept..kept,
            Self::Start(kept) => range.start..range.end.min(kept),
            Self::Ends(start, _) if range.start < start => range.start..range.end.min(start),
            Self::Ends(start, _) if range.start < start + ELLIPSIS.len() => start..start,
            Self::Ends(start, end) => {
                let after = start + ELLIPSIS.len();
                (end + (range.start - after))..(end + range.end.saturating_sub(after))
            }
        };
        at + line.start..at + line.end
    }
}

/// Sets text in the session's fonts, found through its font
/// configuration, falling back to whichever has a character the font asked
/// for lacks.
pub struct Typesetter {
    fonts: FontContext,
    layouts: LayoutContext<()>,
    sources: HashMap<u64, Option<(PathBuf, u32)>>,
    session: SessionFonts,
}

#[derive(Debug, Clone, PartialEq)]
struct SessionFonts {
    interface: Cow<'static, [FontFamilyName<'static>]>,
    ratio: f32,
    scale: f32,
}

impl Default for SessionFonts {
    fn default() -> Self {
        Self {
            interface: Cow::Borrowed(SANS),
            ratio: 1.0,
            scale: 1.0,
        }
    }
}

impl SessionFonts {
    fn of<'a>(&'a self, font: &'a Font) -> (&'a [FontFamilyName<'static>], f32) {
        if font.interface {
            (&self.interface, font.size * self.ratio * self.scale)
        } else {
            (&font.stack, font.size * self.scale)
        }
    }
}

impl std::fmt::Debug for Typesetter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Typesetter").finish_non_exhaustive()
    }
}

impl Default for Typesetter {
    fn default() -> Self {
        let mut fonts = FontContext::new();
        for (_, data) in REGISTERED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            fonts.collection.register_fonts(data.clone(), None);
        }
        Self {
            fonts,
            layouts: LayoutContext::new(),
            sources: HashMap::new(),
            session: SessionFonts::default(),
        }
    }
}

static REGISTERED: Mutex<Vec<(PathBuf, Blob<u8>)>> = Mutex::new(Vec::new());

/// Has every typesetter made from now on in this process set text in the
/// fonts of the file at `path`, ahead of installed fonts of their families:
/// how tests set text in a font of their own, the same on every machine.
///
/// # Errors
/// When the file cannot be read.
pub fn register_font_file(path: &Path) -> std::io::Result<()> {
    let mut registered = REGISTERED.lock().unwrap_or_else(PoisonError::into_inner);
    if !registered.iter().any(|(file, _)| file == path) {
        let data = std::fs::read(path)?;
        registered.push((path.to_owned(), Blob::from(data)));
    }
    Ok(())
}

/// The font files registered with [`register_font_file`].
pub fn registered_font_files() -> Vec<PathBuf> {
    REGISTERED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|(file, _)| file.clone())
        .collect()
}

/// The names of the font families the session has, in order, each once.
pub fn families() -> Vec<String> {
    let mut fonts = FontContext::new();
    let mut names: Vec<String> = fonts
        .collection
        .family_names()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup();
    names
}

impl Typesetter {
    /// Sets text in the interface font in `interface`, a description as
    /// "Cantarell 12", and all text `scale` times as large, as the session
    /// asks: whether that changed what text is set in. With no family named
    /// the interface font is the session's sans-serif.
    pub fn follow_session(&mut self, interface: &str, scale: f64) -> bool {
        let chosen = Font::from_description(interface);
        let scale = if scale.is_finite() && scale > 0.0 {
            scale as f32
        } else {
            1.0
        };
        let session = if chosen.families.is_empty() {
            SessionFonts {
                scale,
                ..SessionFonts::default()
            }
        } else {
            SessionFonts {
                ratio: chosen.size / Font::BODY.size,
                interface: chosen.stack,
                scale,
            }
        };
        if session == self.session {
            return false;
        }
        self.session = session;
        true
    }

    /// `text` in `font`, a line for each of its lines, none wrapped: a
    /// line wider than `width` is cut at the end and ends in an ellipsis.
    pub fn set(&mut self, text: &str, font: &Font, width: Option<f32>) -> Set {
        let mut set = Set::default();
        let mut at = 0;
        for line in text.split('\n') {
            let (laid, kept) = match width {
                Some(width) => self.fitted(line, font, width, false),
                None => (self.lay_out(line, font, None), Kept::Whole),
            };
            set.add(&laid, kept, at);
            at += line.len() + 1;
        }
        set
    }

    /// `text` in `font` as [`Typesetter::set`] sets it, but for a line
    /// wider than `width` cut in its middle, its start and its end kept
    /// about as long either side of an ellipsis, as a file's name keeps its
    /// extension.
    pub fn set_cut_in_middle(&mut self, text: &str, font: &Font, width: f32) -> Set {
        let mut set = Set::default();
        let mut at = 0;
        for line in text.split('\n') {
            let (laid, kept) = self.fitted_in_middle(line, font, width);
            set.add(&laid, kept, at);
            at += line.len() + 1;
        }
        set
    }

    /// `text` in `font`, its lines wrapped to `width` where `breaks` lets
    /// them break, each put along the widest as `justify` says: at most
    /// `lines` of them, the last cut short with an ellipsis when text is
    /// left over.
    pub fn wrapped(
        &mut self,
        text: &str,
        font: &Font,
        width: f32,
        lines: Option<usize>,
        laid: (Justify, Breaks),
    ) -> Set {
        self.wrap(text, font, width, lines, laid, false)
    }

    /// `text` wrapped as [`Typesetter::wrapped`] wraps it, but with text
    /// left over the last line takes the rest of its paragraph, cut in its
    /// middle, as a file's name keeps its extension.
    pub fn wrapped_cut_in_middle(
        &mut self,
        text: &str,
        font: &Font,
        width: f32,
        lines: Option<usize>,
        laid: (Justify, Breaks),
    ) -> Set {
        self.wrap(text, font, width, lines, laid, true)
    }

    fn wrap(
        &mut self,
        text: &str,
        font: &Font,
        width: f32,
        lines: Option<usize>,
        (justify, breaks): (Justify, Breaks),
        in_middle: bool,
    ) -> Set {
        // Lines are centered along the widest of them, which re-breaking them
        // to that width aligns without re-shaping.
        let (align_width, prelaid) = match justify {
            Justify::Start => (width, Vec::new()),
            Justify::Centre => self.prelay_centered(text, font, width, lines, breaks),
        };
        let wrapping = Wrapping {
            font,
            width,
            align_width,
            justify,
            breaks,
            in_middle,
        };
        let mut set = Set::default();
        let mut left = lines.unwrap_or(usize::MAX);
        let mut at = 0;
        let mut paragraphs = text.split('\n').peekable();
        let mut prelaid = prelaid.into_iter();
        while let Some(paragraph) = paragraphs.next() {
            let more = paragraphs.peek().is_some();
            if !self.wrap_paragraph(
                &mut set,
                (paragraph, at),
                prelaid.next(),
                &wrapping,
                &mut left,
                more,
            ) {
                break;
            }
            at += paragraph.len() + 1;
        }
        set
    }

    fn prelay_centered(
        &mut self,
        text: &str,
        font: &Font,
        width: f32,
        lines: Option<usize>,
        breaks: Breaks,
    ) -> (f32, Vec<Prelaid>) {
        let mut prelaid = Vec::new();
        let mut widest_all = 0.0_f32;
        let mut left = lines.unwrap_or(usize::MAX);
        let mut paragraphs = text.split('\n').peekable();
        while let Some(paragraph) = paragraphs.next() {
            let more = paragraphs.peek().is_some();
            let laid =
                self.lay_out_breaking(paragraph, font, Some(width), breaks, Alignment::Start);
            let fits_width = !laid.lines().any(|line| line_overhangs(&line, width));
            let fits_whole = fits_width && fits_within_lines(laid.len(), left, more);
            let rebalanced = (breaks == Breaks::Anywhere && fits_whole)
                .then(|| self.rebalanced_split(paragraph, &laid, font, width))
                .flatten();
            let para_width = if let Some((ref prev_slice, new_split, last_end)) = rebalanced {
                self.rebalanced_width(
                    paragraph,
                    &laid,
                    (prev_slice.clone(), new_split, last_end),
                    font,
                )
                .min(width)
            } else {
                laid.width().min(width)
            };
            widest_all = widest_all.max(para_width);
            let count = laid.len();
            prelaid.push((laid, rebalanced));
            if !fits_whole {
                break;
            }
            left -= count;
            if left == 0 {
                break;
            }
        }
        (widest_all, prelaid)
    }

    fn rebalanced_width(
        &mut self,
        paragraph: &str,
        laid: &Layout<()>,
        (prev_slice, new_split, last_end): RebalancedSplit,
        font: &Font,
    ) -> f32 {
        let prefix_widest = laid
            .lines()
            .take(laid.len().saturating_sub(2))
            .map(|line| {
                let metrics = line.metrics();
                metrics.advance - metrics.hanging_advance
            })
            .fold(0.0_f32, f32::max);
        let prev_width = self.lay_out(&paragraph[prev_slice], font, None).width();
        let last_width = self
            .lay_out(&paragraph[new_split..last_end], font, None)
            .width();
        prefix_widest.max(prev_width).max(last_width)
    }

    fn wrap_paragraph(
        &mut self,
        set: &mut Set,
        (paragraph, at): (&str, usize),
        mut prelaid: Option<Prelaid>,
        wrapping: &Wrapping,
        left: &mut usize,
        more: bool,
    ) -> bool {
        let Wrapping {
            font,
            width,
            align_width,
            justify,
            breaks,
            in_middle: _,
        } = *wrapping;
        let (mut rest, mut from) = (paragraph, at);
        loop {
            let (mut laid, rebalance) = match prelaid.take() {
                Some((laid, rebalanced)) => (laid, Rebalance::Cached(rebalanced)),
                None => (
                    self.lay_out_breaking(rest, font, Some(width), breaks, Alignment::Start),
                    Rebalance::Compute,
                ),
            };
            // A word kept whole that is wider than its line overhangs it.
            let over = laid.lines().position(|line| line_overhangs(&line, width));
            let Some(over) = over.filter(|&over| over < *left) else {
                return self.finish_paragraph(
                    set,
                    (rest, from),
                    (laid, rebalance, over.is_none()),
                    wrapping,
                    left,
                    more,
                );
            };
            align_in_place(&mut laid, align_width, justify);
            set.add_lines(laid.lines().take(over), from);
            let range = line_range(&laid.get(over).expect("the line overhanging"), rest);
            let (cut, cut_kept) = self.fitted(rest[range.clone()].trim_end(), font, width, false);
            set.add(&cut, cut_kept, from + range.start);
            *left -= over + 1;
            rest = &rest[range.end..];
            from += range.end;
            if rest.trim().is_empty() {
                return *left > 0;
            }
            if *left == 0 {
                return false;
            }
        }
    }

    fn finish_paragraph(
        &mut self,
        set: &mut Set,
        (rest, from): (&str, usize),
        (mut laid, rebalance, fits_width): (Layout<()>, Rebalance, bool),
        wrapping: &Wrapping,
        left: &mut usize,
        more: bool,
    ) -> bool {
        let Wrapping {
            font,
            width,
            align_width,
            justify,
            breaks,
            in_middle,
        } = *wrapping;
        if fits_width && fits_within_lines(laid.len(), *left, more) {
            let rebalanced = match rebalance {
                Rebalance::Cached(cached) => cached,
                Rebalance::Compute if breaks == Breaks::Anywhere => {
                    self.rebalanced_split(rest, &laid, font, width)
                }
                Rebalance::Compute => None,
            };
            if let Some(rebalanced) = rebalanced {
                *left -= self.add_rebalanced_lines(set, rest, from, laid, rebalanced, wrapping);
                return true;
            }
            align_in_place(&mut laid, align_width, justify);
            *left -= laid.len();
            set.add(&laid, Kept::Whole, from);
            return true;
        }
        align_in_place(&mut laid, align_width, justify);
        let kept = left.saturating_sub(1);
        set.add_lines(laid.lines().take(kept), from);
        if let Some(last) = laid.get(kept) {
            let range = line_range(&last, rest);
            let (cut, cut_kept) = if in_middle && laid.len() > kept + 1 {
                self.fitted_in_middle(rest[range.start..].trim_end(), font, width)
            } else {
                self.fitted(rest[range.clone()].trim_end(), font, width, true)
            };
            set.add(&cut, cut_kept, from + range.start);
        }
        false
    }

    fn lay_out_single_line(
        &mut self,
        slice: &str,
        font: &Font,
        align_width: f32,
        justify: Justify,
    ) -> Layout<()> {
        let mut laid = self.lay_out(slice, font, None);
        if justify == Justify::Centre {
            let target = align_width.max(laid.width());
            laid.set_alignment(Alignment::Center, AlignmentOptions::default());
            laid.break_all_lines(Some(target));
            if laid.len() > 1 {
                laid.break_all_lines(None);
            }
        }
        laid
    }

    fn add_rebalanced_lines(
        &mut self,
        set: &mut Set,
        rest: &str,
        from: usize,
        mut laid: Layout<()>,
        (prev_slice, new_split, last_end): RebalancedSplit,
        wrapping: &Wrapping,
    ) -> usize {
        let line_count = laid.len();
        if line_count > 2 {
            align_in_place(&mut laid, wrapping.align_width, wrapping.justify);
            set.add_lines(laid.lines().take(line_count - 2), from);
        }
        let prev_laid = self.lay_out_single_line(
            &rest[prev_slice.clone()],
            wrapping.font,
            wrapping.align_width,
            wrapping.justify,
        );
        set.add(&prev_laid, Kept::Whole, from + prev_slice.start);
        let last_laid = self.lay_out_single_line(
            &rest[new_split..last_end],
            wrapping.font,
            wrapping.align_width,
            wrapping.justify,
        );
        set.add(&last_laid, Kept::Whole, from + new_split);
        line_count
    }

    fn rebalanced_split(
        &mut self,
        rest: &str,
        laid: &Layout<()>,
        font: &Font,
        width: f32,
    ) -> Option<RebalancedSplit> {
        let count = laid.len();
        if count < 2 {
            return None;
        }
        let prev_range = line_range(&laid.get(count - 2)?, rest);
        let last_range = line_range(&laid.get(count - 1)?, rest);
        let split_at = last_range.start;
        if prev_range.end != split_at || prev_range.start >= split_at || split_at >= last_range.end
        {
            return None;
        }
        let before = rest[prev_range.start..split_at].chars().next_back()?;
        let after = rest[split_at..last_range.end].chars().next()?;
        if before.is_whitespace() || after.is_whitespace() {
            return None;
        }
        let word_start = word_start_before(rest, prev_range.start, split_at);
        let prefix = &rest[word_start..split_at];
        let tail_chars = rest[split_at..last_range.end].trim_end().chars().count();
        let split_extension = before == '.'
            || prefix
                .rfind('.')
                .is_some_and(|dot| dot > 0 && prefix[dot + 1..].chars().count() <= 4);
        if tail_chars >= MIN_BROKEN_TAIL && !split_extension {
            return None;
        }
        if let Some(cand) =
            self.delimiter_split(rest, word_start..split_at, last_range.end, font, width)
        {
            return Some((prev_range.start..cand, cand, last_range.end));
        }
        if tail_chars >= MIN_BROKEN_TAIL {
            return None;
        }
        let cand = self.character_pullback_split(
            rest,
            word_start..split_at,
            last_range.end,
            tail_chars,
            font,
            width,
        )?;
        Some((prev_range.start..cand, cand, last_range.end))
    }

    fn delimiter_split(
        &mut self,
        rest: &str,
        prefix_range: Range<usize>,
        last_end: usize,
        font: &Font,
        width: f32,
    ) -> Option<usize> {
        let mut delimiters = Vec::new();
        for (idx, ch) in rest[prefix_range.clone()].char_indices() {
            let cand = match ch {
                '.' => prefix_range.start + idx,
                '_' | '-' | '/' => prefix_range.start + idx + ch.len_utf8(),
                _ => continue,
            };
            if cand > prefix_range.start && cand < prefix_range.end {
                delimiters.push(cand);
            }
        }
        delimiters.into_iter().rev().find(|&cand| {
            let new_tail = rest[cand..last_end].trim_end();
            new_tail.chars().count() >= MIN_BROKEN_TAIL
                && self.lay_out(new_tail, font, None).width() <= width
        })
    }

    fn character_pullback_split(
        &mut self,
        rest: &str,
        prefix_range: Range<usize>,
        last_end: usize,
        tail_chars: usize,
        font: &Font,
        width: f32,
    ) -> Option<usize> {
        let char_starts: Vec<usize> = rest[prefix_range.clone()]
            .char_indices()
            .map(|(idx, _)| prefix_range.start + idx)
            .collect();
        for target_tail in (tail_chars + 1..=MIN_BROKEN_TAIL).rev() {
            let pull = target_tail - tail_chars;
            if char_starts.len() < pull + 2 {
                continue;
            }
            let cand = char_starts[char_starts.len() - pull];
            let new_tail = rest[cand..last_end].trim_end();
            if self.lay_out(new_tail, font, None).width() <= width {
                return Some(cand);
            }
        }
        None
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

    /// `text` wrapped to `width` with inline `spans`.
    pub fn wrapped_styled(
        &mut self,
        text: &str,
        font: &Font,
        width: f32,
        lines: Option<usize>,
        (justify, breaks): (Justify, Breaks),
        spans: &[StyleSpan],
    ) -> Set {
        let alignment = match justify {
            Justify::Start => Alignment::Start,
            Justify::Centre => Alignment::Center,
        };
        let laid = self.lay_out_styled(text, font, Some(width), breaks, alignment, spans);
        let mut set = Set::default();
        if let Some(limit) = lines {
            set.add_lines(laid.lines().take(limit), 0);
        } else {
            set.add(&laid, Kept::Whole, 0);
        }
        set
    }

    /// `text` in `font` on one line, to be edited.
    pub fn editable(&mut self, text: &str, font: &Font) -> Editable {
        self.editable_in(text, font, None)
    }

    /// `text` in `font` to be edited, its lines broken where they would be
    /// wider than `width` when it is given, and at each of its newlines.
    pub fn editable_in(&mut self, text: &str, font: &Font, width: Option<f32>) -> Editable {
        self.editable_in_styled(text, font, width, &[])
    }

    /// Like [`Self::editable_in`], applying inline typographic `spans` (weight,
    /// italic, monospace) to their byte ranges across paragraphs.
    pub fn editable_in_styled(
        &mut self,
        text: &str,
        font: &Font,
        width: Option<f32>,
        spans: &[StyleSpan],
    ) -> Editable {
        let line_height = self.lay_out(" ", font, None).height();
        let slices: Vec<&str> = text.split('\n').collect();
        let local_spans = partition_paragraph_spans(&slices, spans);
        let paragraphs: Vec<Paragraph> = slices
            .into_iter()
            .zip(local_spans)
            .map(|(slice, para_spans)| {
                self.shape_paragraph(slice, font, width, line_height, para_spans)
            })
            .collect();
        let mut editable = Editable {
            paragraphs,
            text: text.to_owned(),
            font: font.clone(),
            width,
            line_height,
            content_width: 0.0,
            content_height: 0.0,
        };
        editable.recompute_layout();
        editable
    }

    fn shape_paragraph(
        &mut self,
        slice: &str,
        font: &Font,
        width: Option<f32>,
        line_height: f32,
        spans: Vec<StyleSpan>,
    ) -> Paragraph {
        let layout = if spans.is_empty() {
            self.lay_out(slice, font, width)
        } else {
            self.lay_out_styled(
                slice,
                font,
                width,
                Breaks::Anywhere,
                Alignment::Start,
                &spans,
            )
        };
        let mut set = Set::default();
        set.add(&layout, Kept::Whole, 0);
        let height = if slice.is_empty() {
            line_height
        } else {
            set.height.max(line_height)
        };
        Paragraph {
            text: slice.to_owned(),
            spans,
            byte_start: 0,
            y_top: 0.0,
            height,
            layout,
            set,
        }
    }

    /// Whether `font`, or the fonts falling back for it, have glyphs for
    /// all of `text`.
    pub fn draws(&mut self, text: &str, font: &Font) -> bool {
        let mut set = Set::default();
        set.add(&self.lay_out(text, font, None), Kept::Whole, 0);
        let mut glyphs = set.runs.iter().flat_map(|run| &run.glyphs).peekable();
        glyphs.peek().is_some() && glyphs.all(|glyph| glyph.id != 0)
    }

    /// The least room `text` wraps in where it breaks as `breaks` says, as
    /// wide as the widest of what it cannot be broken between: a glyph
    /// where it breaks anywhere, a word where only between words.
    pub fn narrowest(&mut self, text: &str, font: &Font, breaks: Breaks) -> f32 {
        text.split('\n')
            .map(|paragraph| {
                self.lay_out_breaking(paragraph, font, None, breaks, Alignment::Start)
                    .calculate_content_widths()
                    .min
            })
            .fold(0.0, f32::max)
    }

    fn fitted(&mut self, line: &str, font: &Font, width: f32, more: bool) -> (Layout<()>, Kept) {
        let whole = self.lay_out(line, font, None);
        if !more && whole.width() <= width {
            return (whole, Kept::Whole);
        }
        // Where each cluster ends, in order, and how wide the line is up to
        // there.
        let mut ends: Vec<(usize, f32)> = whole
            .lines()
            .flat_map(|laid| laid.runs().collect::<Vec<_>>())
            .flat_map(|run| {
                run.clusters()
                    .map(|cluster| (cluster.text_range().end, cluster.advance()))
                    .collect::<Vec<_>>()
            })
            .collect();
        ends.sort_unstable_by_key(|&(end, _)| end);
        let mut wide = 0.0;
        for (_, advance) in &mut ends {
            wide += *advance;
            *advance = wide;
        }
        let mut cuts: Vec<usize> = ends.iter().map(|&(end, _)| end).collect();
        cuts.retain(|&at| at > 0 && (more || at < line.len()));
        if more {
            cuts.push(line.len());
        }
        cuts.dedup();
        let at = |fits: usize| if fits == 0 { 0 } else { cuts[fits - 1] };
        let cut = |typesetter: &mut Self, fits: usize| {
            let start = line[..at(fits)].trim_end();
            let kept = format!("{start}{ELLIPSIS}");
            (
                typesetter.lay_out(&kept, font, None),
                Kept::Start(start.len()),
            )
        };
        // The longest cut the whole line's clusters leave room for: set on
        // its own, a cut is a little narrower or wider where shaping joins
        // its last cluster to the ellipsis, so it is set and the cuts on
        // either side tried until the longest that fits is found. A longer
        // cut is never narrower.
        let ellipsis = self.ellipsis(font);
        let before = |at: usize| {
            let end = line[..at].trim_end().len();
            let clusters = ends.partition_point(|&(cluster_end, _)| cluster_end <= end);
            clusters.checked_sub(1).map_or(0.0, |last| ends[last].1)
        };
        let mut fits = (1..=cuts.len())
            .rev()
            .find(|&fits| before(at(fits)) + ellipsis <= width)
            .unwrap_or(0);
        let mut set = cut(self, fits);
        let mut shorter = false;
        while fits > 0 && set.0.width() > width {
            fits -= 1;
            set = cut(self, fits);
            shorter = true;
        }
        while !shorter && fits < cuts.len() {
            let longer = cut(self, fits + 1);
            if longer.0.width() > width {
                break;
            }
            fits += 1;
            set = longer;
        }
        set
    }

    /// How wide the ellipsis ending a line cut short is in `font`: all a
    /// line with anything in it takes when it is cut to no room.
    pub fn ellipsis(&mut self, font: &Font) -> f32 {
        self.lay_out(ELLIPSIS, font, None).width()
    }

    fn fitted_in_middle(&mut self, line: &str, font: &Font, width: f32) -> (Layout<()>, Kept) {
        let whole = self.lay_out(line, font, None);
        if whole.width() <= width || line.is_empty() {
            return (whole, Kept::Whole);
        }
        let mut bounds: Vec<usize> = whole
            .lines()
            .flat_map(|laid| laid.runs().collect::<Vec<_>>())
            .flat_map(|run| {
                run.clusters()
                    .map(|cluster| cluster.text_range().start)
                    .collect::<Vec<_>>()
            })
            .chain([0, line.len()])
            .collect();
        bounds.sort_unstable();
        bounds.dedup();
        let clusters = bounds.len() - 1;
        if clusters == 0 {
            return (whole, Kept::Whole);
        }
        let cut = |typesetter: &mut Self, kept: usize| {
            let (start, end) = (bounds[kept.div_ceil(2)], bounds[clusters - kept / 2]);
            let (start, end) = (line[..start].trim_end(), line[end..].trim_start());
            let kept = format!("{start}{ELLIPSIS}{end}");
            (
                typesetter.lay_out(&kept, font, None),
                Kept::Ends(start.len(), line.len() - end.len()),
            )
        };
        // The most clusters kept that fit, found by halving: keeping more
        // is never narrower.
        let (mut fits, mut over) = (0, clusters - 1);
        while fits < over {
            let middle = (fits + over).div_ceil(2);
            if cut(self, middle).0.width() <= width {
                fits = middle;
            } else {
                over = middle - 1;
            }
        }
        cut(self, fits)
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
        let source = self.find_source(font);
        self.sources.insert(id, source.clone());
        source
    }

    fn find_source(&mut self, font: &FontData) -> Option<(PathBuf, u32)> {
        if let Some((path, _)) = REGISTERED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(_, data)| data.id() == font.data.id())
        {
            return Some((path.clone(), font.index));
        }
        let face = FontRef::from_index(font.data.data(), font.index).ok()?;
        let names: Vec<String> = [StringId::TYPOGRAPHIC_FAMILY_NAME, StringId::FAMILY_NAME]
            .into_iter()
            .filter_map(|id| face.localized_strings(id).english_or_first())
            .map(|name| name.chars().collect())
            .collect();
        let mut sized = Vec::new();
        for name in names {
            let Some(family) = self.fonts.collection.family_by_name(&name) else {
                continue;
            };
            for info in family.fonts() {
                let SourceKind::Path(path) = info.source().kind() else {
                    continue;
                };
                if info.index() != font.index {
                    continue;
                }
                // Held by the cache since it was laid out with, as the same
                // bytes.
                if self
                    .fonts
                    .source_cache
                    .get(info.source())
                    .is_some_and(|data| data.id() == font.data.id())
                {
                    return Some((path.to_path_buf(), font.index));
                }
                if file_size(path) == Some(font.data.len() as u64) {
                    sized.push(path.to_path_buf());
                }
            }
        }
        // Read again since, its bytes no longer held: the one file of the
        // family as long.
        sized.dedup();
        match sized.as_slice() {
            [path] => Some((path.clone(), font.index)),
            _ => None,
        }
    }

    fn lay_out(&mut self, line: &str, font: &Font, width: Option<f32>) -> Layout<()> {
        self.lay_out_breaking(line, font, width, Breaks::Anywhere, Alignment::Start)
    }

    fn lay_out_breaking(
        &mut self,
        line: &str,
        font: &Font,
        width: Option<f32>,
        breaks: Breaks,
        alignment: Alignment,
    ) -> Layout<()> {
        self.lay_out_styled(line, font, width, breaks, alignment, &[])
    }

    fn lay_out_styled(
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
        let emoji_ranges = emoji::presentation_ranges(line);
        if !emoji_ranges.is_empty() {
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
        let mut layout = builder.build(line);
        layout.set_alignment(alignment, AlignmentOptions::default());
        layout.break_all_lines(width);
        layout
    }
}

fn line_overhangs(line: &Line<'_, ()>, width: f32) -> bool {
    let metrics = line.metrics();
    metrics.advance - metrics.hanging_advance > width + 0.5
}

fn fits_within_lines(line_count: usize, left: usize, more: bool) -> bool {
    line_count < left || (line_count == left && !more)
}

fn line_range(line: &Line<'_, ()>, text: &str) -> Range<usize> {
    let range = line.text_range();
    range.start.min(text.len())..range.end.min(text.len())
}

fn align_in_place(laid: &mut Layout<()>, align_width: f32, justify: Justify) {
    if justify == Justify::Centre {
        laid.set_alignment(Alignment::Center, AlignmentOptions::default());
        laid.break_all_lines(Some(align_width));
    }
}

fn word_start_before(text: &str, line_start: usize, split_at: usize) -> usize {
    text[line_start..split_at]
        .rfind(char::is_whitespace)
        .map_or(line_start, |idx| {
            let ch_len = text[line_start + idx..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
            line_start + idx + ch_len
        })
}

fn partition_paragraph_spans(slices: &[&str], spans: &[StyleSpan]) -> Vec<Vec<StyleSpan>> {
    let mut out = vec![Vec::new(); slices.len()];
    if spans.is_empty() || slices.is_empty() {
        return out;
    }
    let mut starts = Vec::with_capacity(slices.len());
    let mut offset = 0_usize;
    for slice in slices {
        starts.push(offset);
        offset += slice.len() + 1;
    }
    for span in spans {
        if span.range.start >= span.range.end {
            continue;
        }
        let first = starts
            .partition_point(|&start| start <= span.range.start)
            .saturating_sub(1);
        for idx in first..slices.len() {
            let byte_start = starts[idx];
            if byte_start >= span.range.end {
                break;
            }
            let start = span.range.start.max(byte_start);
            let end = span.range.end.min(byte_start + slices[idx].len());
            if start < end {
                out[idx].push(StyleSpan {
                    range: (start - byte_start)..(end - byte_start),
                    weight: span.weight,
                    italic: span.italic,
                    monospace: span.monospace,
                });
            }
        }
    }
    out
}

struct Paragraph {
    text: String,
    spans: Vec<StyleSpan>,
    byte_start: usize,
    y_top: f32,
    height: f32,
    layout: Layout<()>,
    set: Set,
}

/// Lines of text laid out to be edited: cached per paragraph so edits only
/// re-shape changed paragraphs and drawing only walks visible paragraphs.
/// Places are byte indices into its text.
pub struct Editable {
    paragraphs: Vec<Paragraph>,
    text: String,
    font: Font,
    width: Option<f32>,
    line_height: f32,
    content_width: f32,
    content_height: f32,
}

impl Editable {
    /// Width of the widest shaped line in pixels.
    #[must_use]
    pub const fn width(&self) -> f32 {
        self.content_width
    }

    /// Total laid-out height across all paragraphs in pixels.
    #[must_use]
    pub const fn height(&self) -> f32 {
        self.content_height
    }
    /// Incrementally updates `self` for `text`, `font`, and `width`,
    /// re-shaping only paragraphs whose text changed when `font` and `width`
    /// are unchanged. Returns the number of paragraphs shaped.
    pub fn update(
        &mut self,
        typesetter: &mut Typesetter,
        text: &str,
        font: &Font,
        width: Option<f32>,
    ) -> usize {
        self.update_styled(typesetter, text, font, width, &[])
    }

    /// Incrementally updates `self` for `text`, `font`, `width`, and inline
    /// typographic `spans`, re-shaping only paragraphs whose text or local
    /// spans changed. Returns the number of paragraphs shaped.
    pub fn update_styled(
        &mut self,
        typesetter: &mut Typesetter,
        text: &str,
        font: &Font,
        width: Option<f32>,
        spans: &[StyleSpan],
    ) -> usize {
        if self.font != *font || self.width.map(f32::to_bits) != width.map(f32::to_bits) {
            *self = typesetter.editable_in_styled(text, font, width, spans);
            return self.paragraphs.len();
        }
        if self.text == text
            && spans.is_empty()
            && self.paragraphs.iter().all(|para| para.spans.is_empty())
        {
            return 0;
        }
        let slices: Vec<&str> = text.split('\n').collect();
        let mut local_spans = partition_paragraph_spans(&slices, spans);
        let old_len = self.paragraphs.len();
        let new_len = slices.len();
        let same_para = |old_idx: usize, new_idx: usize| {
            self.paragraphs[old_idx].text == slices[new_idx]
                && self.paragraphs[old_idx].spans == local_spans[new_idx]
        };
        let prefix = (0..old_len.min(new_len))
            .take_while(|&i| same_para(i, i))
            .count();
        if prefix == old_len && prefix == new_len {
            return 0;
        }
        let max_suffix = (old_len - prefix).min(new_len - prefix);
        let suffix = (0..max_suffix)
            .take_while(|&i| same_para(old_len - 1 - i, new_len - 1 - i))
            .count();
        let changed_range = prefix..(new_len - suffix);
        let shaped = changed_range.len();
        let replacement: Vec<Paragraph> = changed_range
            .map(|i| {
                typesetter.shape_paragraph(
                    slices[i],
                    font,
                    width,
                    self.line_height,
                    std::mem::take(&mut local_spans[i]),
                )
            })
            .collect();
        self.paragraphs
            .splice(prefix..old_len - suffix, replacement);
        self.text.clear();
        self.text.push_str(text);
        self.recompute_layout();
        shaped
    }

    fn recompute_layout(&mut self) {
        let mut byte_start = 0_usize;
        let mut y_top = 0.0_f32;
        let mut max_width = 0.0_f32;
        for para in &mut self.paragraphs {
            para.byte_start = byte_start;
            para.y_top = y_top;
            max_width = max_width.max(para.set.width);
            y_top += para.height;
            byte_start += para.text.len() + 1;
        }
        self.content_width = max_width;
        self.content_height = y_top;
    }

    fn paragraph_for_byte(&self, index: usize) -> usize {
        let clamped = index.min(self.text.len());
        self.paragraphs
            .partition_point(|para| para.byte_start <= clamped)
            .saturating_sub(1)
    }

    fn paragraph_for_y(&self, y: f32) -> usize {
        if y <= 0.0 || self.paragraphs.len() <= 1 {
            return 0;
        }
        let idx = self
            .paragraphs
            .partition_point(|para| para.y_top + para.height <= y);
        idx.min(self.paragraphs.len() - 1)
    }

    fn cursor_in(para: &Paragraph, index: usize) -> Cursor {
        let local = index.saturating_sub(para.byte_start).min(para.text.len());
        Cursor::from_byte_index(&para.layout, local, Affinity::Downstream)
    }

    /// How far from the line's start a caret at `index` stands.
    pub fn caret(&self, index: usize) -> f32 {
        self.caret_place(index).0
    }

    /// The place nearest `x` from the line's start.
    pub fn index_at(&self, x: f32) -> usize {
        self.index_at_point(x, 0.0)
    }

    /// Where a caret at `index` stands: across from the start of its line,
    /// down from the top of the first, and how tall it is.
    pub fn caret_place(&self, index: usize) -> (f32, f32, f32) {
        let para = &self.paragraphs[self.paragraph_for_byte(index)];
        if para.text.is_empty() {
            return (0.0, para.y_top, para.height);
        }
        let place = Self::cursor_in(para, index).geometry(&para.layout, 0.0);
        (
            place.x0 as f32,
            para.y_top + place.y0 as f32,
            (place.y1 - place.y0).max(f64::from(self.line_height)) as f32,
        )
    }

    /// The place nearest (`x`, `y`) from the top left of its lines.
    pub fn index_at_point(&self, x: f32, y: f32) -> usize {
        let para = &self.paragraphs[self.paragraph_for_y(y)];
        let local_y = (y - para.y_top).clamp(0.0, para.height);
        para.byte_start + Cursor::from_point(&para.layout, x, local_y).index()
    }

    /// The place nearest `x` on the line above `index`, or below it when
    /// `down`; none from its first line up or its last down.
    pub fn vertical(&self, index: usize, x: f32, down: bool) -> Option<usize> {
        let (_, top, height) = self.caret_place(index);
        let y = if down { top + height + 1.0 } else { top - 1.0 };
        (y >= 0.0 && y < self.content_height).then(|| self.index_at_point(x, y))
    }

    /// Where the line `index` is on starts and ends, as Home and End move.
    pub fn line_ends(&self, index: usize) -> (usize, usize) {
        let para = &self.paragraphs[self.paragraph_for_byte(index)];
        let cursor = Self::cursor_in(para, index);
        let selection = Selection::new(cursor, cursor);
        (
            para.byte_start + selection.line_start(&para.layout, false).focus().index(),
            para.byte_start + selection.line_end(&para.layout, false).focus().index(),
        )
    }

    /// Collects glyph runs from paragraphs intersecting `band` (`Some((min_y, max_y))`)
    /// or from all paragraphs when `band` is `None`.
    pub fn runs_in_band(&self, band: Option<(f32, f32)>) -> Set {
        let range = self.paragraph_band(band);
        let mut runs = Vec::new();
        let mut spots = Vec::new();
        for para in &self.paragraphs[range] {
            for run in &para.set.runs {
                let mut shifted = run.clone();
                if para.y_top != 0.0 {
                    for glyph in &mut shifted.glyphs {
                        glyph.y += para.y_top;
                    }
                }
                if let Some((min_y, max_y)) = band {
                    shifted
                        .glyphs
                        .retain(|glyph| glyph.y >= min_y && glyph.y <= max_y);
                }
                if !shifted.glyphs.is_empty() {
                    runs.push(shifted);
                }
            }
            for spot in &para.set.spots {
                let top = spot.top + para.y_top;
                let bottom = spot.bottom + para.y_top;
                if band.is_none_or(|(min_y, max_y)| bottom >= min_y && top <= max_y) {
                    spots.push(Spot {
                        left: spot.left,
                        top,
                        right: spot.right,
                        bottom,
                        text: (spot.text.start + para.byte_start)
                            ..(spot.text.end + para.byte_start),
                        underline: spot.underline + para.y_top,
                        underline_size: spot.underline_size,
                    });
                }
            }
        }
        Set {
            width: self.content_width,
            height: self.content_height,
            runs,
            spots,
        }
    }

    fn paragraph_band(&self, band: Option<(f32, f32)>) -> Range<usize> {
        let Some((min_y, max_y)) = band else {
            return 0..self.paragraphs.len();
        };
        let first = self
            .paragraphs
            .partition_point(|para| para.y_top + para.height < min_y);
        let last = self.paragraphs.partition_point(|para| para.y_top <= max_y);
        first..last
    }

    /// 1-based line number, top, and bottom of the first visual line of each
    /// newline-delimited logical line in the text.
    pub fn logical_line_tops(&self) -> Vec<(usize, f32, f32)> {
        self.logical_line_tops_in_band(None)
    }

    /// Same as [`Self::logical_line_tops`], restricted to logical lines
    /// intersecting `band`.
    pub fn logical_line_tops_in_band(&self, band: Option<(f32, f32)>) -> Vec<(usize, f32, f32)> {
        let range = self.paragraph_band(band);
        let mut out = Vec::with_capacity(range.len());
        for (offset, para) in self.paragraphs[range.clone()].iter().enumerate() {
            let line_no = range.start + offset + 1;
            let first_height = if para.text.is_empty() {
                para.height
            } else {
                para.layout
                    .get(0)
                    .map(|line| line.metrics().line_height)
                    .filter(|&height| height > 0.0)
                    .unwrap_or(para.height)
            };
            out.push((line_no, para.y_top, para.y_top + first_height));
        }
        out
    }

    /// Where `range` is drawn: each span's left, top, right and bottom from
    /// the top left of its lines.
    pub fn boxes(&self, range: Range<usize>) -> Vec<[f32; 4]> {
        if range.start >= range.end {
            return Vec::new();
        }
        let first = self.paragraph_for_byte(range.start);
        let last = self.paragraph_for_byte(range.end);
        let mut out = Vec::new();
        for para in &self.paragraphs[first..=last] {
            let para_end = para.byte_start + para.text.len();
            let local_start = range
                .start
                .saturating_sub(para.byte_start)
                .min(para.text.len());
            let local_end = range
                .end
                .saturating_sub(para.byte_start)
                .min(para.text.len());
            if local_start < local_end {
                let selection = Selection::new(
                    Cursor::from_byte_index(&para.layout, local_start, Affinity::Downstream),
                    Cursor::from_byte_index(&para.layout, local_end, Affinity::Downstream),
                );
                for (rect, _) in selection.geometry(&para.layout) {
                    out.push([
                        rect.x0 as f32,
                        para.y_top + rect.y0 as f32,
                        rect.x1 as f32,
                        para.y_top + rect.y1 as f32,
                    ]);
                }
            } else if para.text.is_empty() && range.start <= para.byte_start && range.end > para_end
            {
                out.push([0.0, para.y_top, 4.0, para.y_top + para.height]);
            }
        }
        out
    }

    /// The place a character or cluster right of `index`, as the right
    /// arrow moves.
    pub fn right(&self, index: usize) -> usize {
        let p_idx = self.paragraph_for_byte(index);
        let para = &self.paragraphs[p_idx];
        let para_end = para.byte_start + para.text.len();
        if index >= para_end {
            return if p_idx + 1 < self.paragraphs.len() {
                para_end + 1
            } else {
                para_end
            };
        }
        para.byte_start
            + Self::cursor_in(para, index)
                .next_visual(&para.layout)
                .index()
    }

    pub fn left(&self, index: usize) -> usize {
        let p_idx = self.paragraph_for_byte(index);
        let para = &self.paragraphs[p_idx];
        if index <= para.byte_start {
            return if p_idx > 0 {
                let prev = &self.paragraphs[p_idx - 1];
                prev.byte_start + prev.text.len()
            } else {
                0
            };
        }
        para.byte_start
            + Self::cursor_in(para, index)
                .previous_visual(&para.layout)
                .index()
    }

    /// Where the word after `index` ends, past what is no word before
    /// it, as Ctrl with the right arrow moves and with Delete deletes.
    pub fn next_word(&self, index: usize) -> usize {
        let rest = &self.text[index..];
        let start = rest.find(is_word).unwrap_or(rest.len());
        let end = rest[start..]
            .find(|character| !is_word(character))
            .map_or(rest.len(), |end| start + end);
        index + end
    }

    /// Where the word before `index` starts, past what is no word after
    /// it, as Ctrl with the left arrow moves and with Backspace deletes.
    pub fn previous_word(&self, index: usize) -> usize {
        let before = &self.text[..index];
        let end = before
            .rfind(is_word)
            .map_or(0, |at| at + next_len(before, at));
        before[..end]
            .rfind(|character| !is_word(character))
            .map_or(0, |at| at + next_len(before, at))
    }

    /// What Backspace at `index` deletes of `text`, the text laid out: the
    /// character before it, or the whole emoji.
    pub fn before(&self, text: &str, index: usize) -> Range<usize> {
        let Some(prev) = index.checked_sub(1) else {
            return index..index;
        };
        if text.as_bytes().get(prev) == Some(&b'\n') {
            return prev..index;
        }
        let para = &self.paragraphs[self.paragraph_for_byte(prev)];
        let local_prev = prev.saturating_sub(para.byte_start);
        let Some(cluster) = Cluster::from_byte_index(&para.layout, local_prev) else {
            return index..index;
        };
        let end = para.byte_start + cluster.text_range().end;
        let start = if cluster.is_emoji() {
            para.byte_start + cluster.text_range().start
        } else {
            text.get(..end)
                .and_then(|text| text.char_indices().next_back())
                .map_or(end, |(start, _)| start)
        };
        start..end
    }

    /// What Delete at `index` deletes: the cluster after it.
    pub fn after(&self, index: usize) -> Range<usize> {
        if self.text.as_bytes().get(index) == Some(&b'\n') {
            return index..(index + 1);
        }
        let para = &self.paragraphs[self.paragraph_for_byte(index)];
        let local = index.saturating_sub(para.byte_start);
        Cluster::from_byte_index(&para.layout, local).map_or(index..index, |cluster| {
            let range = cluster.text_range();
            (para.byte_start + range.start)..(para.byte_start + range.end)
        })
    }

    /// The word around `index`, as a double click picks; none where there
    /// is no word.
    pub fn word_at(&self, index: usize) -> Range<usize> {
        let start = self.text[..index]
            .rfind(|character| !is_word(character))
            .map_or(0, |at| at + next_len(&self.text, at));
        let end = self.text[index..]
            .find(|character| !is_word(character))
            .map_or(self.text.len(), |end| index + end);
        start..end
    }

    /// Where `range` is drawn, from the line's start: each span's start and
    /// end, left to right.
    pub fn spans(&self, range: Range<usize>) -> Vec<(f32, f32)> {
        self.boxes(range)
            .into_iter()
            .map(|[x0, _, x1, _]| (x0, x1))
            .collect()
    }
}

fn is_word(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

fn next_len(text: &str, at: usize) -> usize {
    text[at..].chars().next().map_or(0, char::len_utf8)
}

fn file_size(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|metadata| metadata.len())
}

impl Set {
    fn add(&mut self, laid: &Layout<()>, kept: Kept, at: usize) {
        self.width = self.width.max(laid.width());
        self.runs(laid.lines(), kept, at);
        self.height += laid.height();
    }

    fn add_lines<'a>(&mut self, lines: impl Iterator<Item = Line<'a, ()>> + Clone, at: usize) {
        for line in lines.clone() {
            let metrics = line.metrics();
            self.width = self.width.max(metrics.advance - metrics.hanging_advance);
        }
        self.runs(lines.clone(), Kept::Whole, at);
        self.height += lines
            .last()
            .map_or(0.0, |line| line.metrics().block_max_coord);
    }

    fn runs<'a>(&mut self, lines: impl Iterator<Item = Line<'a, ()>>, kept: Kept, at: usize) {
        let top = self.height;
        for line in lines {
            let metrics = line.metrics();
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                    continue;
                };
                let run = glyphs.run();
                let font_metrics = run.font_metrics();
                let mut x = glyphs.offset();
                for cluster in run.visual_clusters() {
                    let right = x + cluster.advance();
                    self.spots.push(Spot {
                        text: kept.of(cluster.text_range(), at),
                        left: x,
                        right,
                        top: top + metrics.block_min_coord,
                        bottom: top + metrics.block_max_coord,
                        underline: top + glyphs.baseline() - font_metrics.underline_offset,
                        underline_size: font_metrics.underline_size,
                    });
                    x = right;
                }
                self.runs.push(Run {
                    font: run.font().clone(),
                    coords: run
                        .normalized_coords()
                        .iter()
                        .map(|coord| coord.to_bits())
                        .collect(),
                    size: run.font_size(),
                    glyphs: glyphs
                        .positioned_glyphs()
                        .map(|glyph| Glyph {
                            id: glyph.id,
                            x: glyph.x,
                            y: top + glyph.y,
                        })
                        .collect(),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TESTS_FONT: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../meridian-testing/fonts/InterVariable.ttf"
    );

    #[test]
    fn a_font_registered_from_a_file_sets_text_and_is_named_by_it() {
        register_font_file(Path::new(TESTS_FONT)).expect("the tests' font");
        let mut typesetter = Typesetter::default();
        let set = typesetter.set("Keyboard", &Font::BODY.family("Inter Variable"), None);
        let sources: Vec<_> = set
            .runs
            .iter()
            .map(|run| typesetter.source(&run.font))
            .collect();
        assert_eq!(sources, [Some((PathBuf::from(TESTS_FONT), 0))]);
    }

    #[test]
    fn a_family_not_installed_sets_digits_and_spaces_as_its_letters() {
        let mut typesetter = Typesetter::default();
        let font = Font::from_description("No Such Family At All 11");
        let set = typesetter.set("Mono 11", &font, None);
        let sources: Vec<_> = set
            .runs
            .iter()
            .map(|run| typesetter.source(&run.font))
            .collect();
        assert!(
            sources.windows(2).all(|pair| pair[0] == pair[1]),
            "{sources:?}"
        );
    }

    #[test]
    fn text_is_set_as_much_larger_as_the_session_asks() {
        let mut typesetter = Typesetter::default();
        let interface = Font::BODY;
        let other = Font::from_description("DejaVu Serif 11");
        let size = |typesetter: &mut Typesetter, font: &Font| {
            let set = typesetter.set("Mg", font, None);
            set.runs[0].size
        };
        assert!(!typesetter.follow_session("", 1.0));
        assert!((size(&mut typesetter, &interface) - interface.pixels()).abs() < 0.01);
        assert!(typesetter.follow_session("Noto Sans 22", 1.0));
        assert!((size(&mut typesetter, &interface) - 2.0 * interface.pixels()).abs() < 0.01);
        let heading = Font::HEADING;
        assert!((size(&mut typesetter, &heading) - 2.0 * heading.pixels()).abs() < 0.01);
        assert!((size(&mut typesetter, &other) - other.pixels()).abs() < 0.01);
        assert!(typesetter.follow_session("Noto Sans 11", 1.5));
        assert!((size(&mut typesetter, &other) - 1.5 * other.pixels()).abs() < 0.01);
        assert!(!typesetter.follow_session("Noto Sans 11", 1.5));
    }

    #[test]
    fn a_description_parts_into_its_family_styles_and_size() {
        assert_eq!(
            Font::parts("Noto Sans Bold Italic 11"),
            (
                "Noto Sans".to_owned(),
                vec!["Bold".to_owned(), "Italic".to_owned()],
                Some("11".to_owned())
            )
        );
        assert_eq!(
            Font::parts("Monospace"),
            ("Monospace".to_owned(), Vec::new(), None)
        );
    }

    #[test]
    fn a_description_names_families_style_and_size() {
        let font = Font::from_description("Noto Sans Semi-Bold Italic 11");
        assert_eq!(
            font.families[..],
            [FontFamilyName::Named("Noto Sans".into())]
        );
        assert_eq!(font.weight, FontWeight::SEMI_BOLD);
        assert_eq!(font.style, FontStyle::Italic);
        assert!((font.size - 11.0 * 96.0 / 72.0).abs() < 1e-4);

        let font =
            Font::from_description("Cantarell, monospace Condensed 14px @wght=650 #tnum=1,zero");
        assert_eq!(
            font.families[..],
            [
                FontFamilyName::Named("Cantarell".into()),
                FontFamilyName::Generic(GenericFamily::Monospace)
            ]
        );
        assert_eq!(font.width, FontWidth::CONDENSED);
        assert!((font.size - 14.0).abs() < 1e-4);
        assert_eq!(
            font.variations,
            [FontVariation::new(Tag::new(b"wght"), 650.0)]
        );
        assert_eq!(
            font.features,
            [
                FontFeature::new(Tag::new(b"tnum"), 1),
                FontFeature::new(Tag::new(b"zero"), 1)
            ]
        );
    }

    #[test]
    fn a_description_leaving_things_out_is_the_regular_face_at_ten_points() {
        let font = Font::from_description("Sans");
        assert_eq!(
            font.families[..],
            [FontFamilyName::Generic(GenericFamily::SansSerif)]
        );
        assert_eq!(font.weight, FontWeight::NORMAL);
        assert!((font.size - 10.0 * 96.0 / 72.0).abs() < 1e-4);
        assert!(Font::from_description("").families.is_empty());
        // A family whose name ends in a style word keeps the rest.
        let font = Font::from_description("Noto Sans Bold");
        assert_eq!(
            font.families[..],
            [FontFamilyName::Named("Noto Sans".into())]
        );
        assert_eq!(font.weight, FontWeight::BOLD);
    }

    #[test]
    fn a_font_is_written_as_the_description_it_would_be_read_from() {
        assert_eq!(Font::BODY.to_string(), "11");
        assert_eq!(Font::HEADING.to_string(), "Bold 11");
        assert_eq!(Font::LARGE_TITLE.to_string(), "ExtraBold 26");
        assert_eq!(
            Font::MONOSPACE.size(9.0).tabular().to_string(),
            "monospace 9 #tnum=1"
        );
        let font = Font::from_description("Noto Sans Semi-Bold Italic 9.5");
        assert_eq!(font.to_string(), "Noto Sans SemiBold Italic 9.5");
        assert_eq!(Font::from_description(&font.to_string()), font);
    }

    fn sans() -> Font {
        Font::from_description("Sans 11")
    }

    #[test]
    fn text_is_set_as_glyphs_along_its_baseline() {
        let set = Typesetter::default().set("Meridian", &sans(), None);
        let glyphs: Vec<Glyph> = set.runs.iter().flat_map(|run| run.glyphs.clone()).collect();
        assert_eq!(glyphs.len(), 8);
        assert!(glyphs.windows(2).all(|pair| pair[1].x > pair[0].x));
        assert!(
            glyphs
                .iter()
                .all(|glyph| (glyph.y - glyphs[0].y).abs() < 1e-4)
        );
        assert!(glyphs[0].y > 0.0 && glyphs[0].y < set.height);
        assert!(set.width > 0.0);
    }

    #[test]
    fn each_cluster_is_spotted_by_the_bytes_it_stands_for() {
        let mut typesetter = Typesetter::default();
        let set = typesetter.set("ab\ncd", &sans(), None);
        let texts: Vec<_> = set.spots.iter().map(|spot| spot.text.clone()).collect();
        assert_eq!(texts, [0..1, 1..2, 3..4, 4..5]);
        assert!(set.spots[1].left >= set.spots[0].right - 1e-4);
        assert!(set.spots[2].top >= set.spots[0].bottom - 1e-4);
        let spot = &set.spots[0];
        assert!(spot.underline > spot.top && spot.underline < spot.bottom);

        let wide = typesetter.set("Meridian", &sans(), None).width;
        let cut = typesetter.set("Meridian", &sans(), Some(wide / 2.0));
        let last = cut.spots.last().expect("the ellipsis");
        assert!(last.text.is_empty() && last.text.start < 8);
        assert!(
            cut.spots
                .iter()
                .all(|spot| spot.text.end <= last.text.start)
        );

        let middle = typesetter.set_cut_in_middle("Meridian", &sans(), wide * 0.7);
        let texts: Vec<_> = middle.spots.iter().map(|spot| spot.text.clone()).collect();
        assert_eq!(texts.last(), Some(&(7..8)));
        assert!(texts.iter().any(Range::is_empty));
    }

    #[test]
    fn features_a_description_turns_on_change_the_glyphs() {
        // A family whose digits are as wide as their shapes unless asked.
        register_font_file(Path::new(TESTS_FONT)).expect("the tests' font");
        let proportional = "Inter Variable 11";
        let mut typesetter = Typesetter::default();
        let widths = |typesetter: &mut Typesetter, font: &Font| {
            ["1111", "0000"].map(|digits| typesetter.set(digits, font, None).width)
        };
        let [ones, zeros] = widths(&mut typesetter, &Font::from_description(proportional));
        assert!(ones < zeros - 1.0, "{ones} and {zeros}");
        let tabular = Font::from_description(&format!("{proportional} #tnum=1"));
        let [ones, zeros] = widths(&mut typesetter, &tabular);
        assert!((ones - zeros).abs() < 1e-3, "{ones} and {zeros}");
        let tabular = Font::from_description(&format!("{proportional} #zero")).tabular();
        let [ones, zeros] = widths(&mut typesetter, &tabular);
        assert!((ones - zeros).abs() < 1e-3, "{ones} and {zeros}");
        typesetter.follow_session(proportional, 1.0);
        let [ones, zeros] = widths(&mut typesetter, &Font::BODY);
        assert!(ones < zeros - 1.0, "{ones} and {zeros}");
        let [ones, zeros] = widths(&mut typesetter, &Font::BODY.tabular());
        assert!((ones - zeros).abs() < 1e-3, "{ones} and {zeros}");
    }

    #[test]
    fn each_line_of_text_goes_under_the_last() {
        let mut typesetter = Typesetter::default();
        let one = typesetter.set("one", &sans(), None);
        let two = typesetter.set("one\ntwo", &sans(), None);
        assert!((two.height - 2.0 * one.height).abs() < 1e-3);
        let baselines: Vec<f32> = two.runs.iter().map(|run| run.glyphs[0].y).collect();
        assert!((baselines[1] - baselines[0] - one.height).abs() < 1e-3);
    }

    #[test]
    fn a_line_too_wide_is_cut_and_ends_in_an_ellipsis() {
        let mut typesetter = Typesetter::default();
        let text = "A title much too long for the room it is given";
        let whole = typesetter.set(text, &sans(), None);
        let room = whole.width / 2.0;
        let cut = typesetter.set(text, &sans(), Some(room));
        assert!(cut.width <= room, "{} over {room}", cut.width);
        let kept: usize = cut.runs.iter().map(|run| run.glyphs.len()).sum::<usize>() - 1;
        let longer = (kept + 1..=text.len())
            .map(|end| text[..end].trim_end())
            .find(|longer| longer.len() > kept)
            .expect("more of the text");
        let over = typesetter.set(&format!("{longer}{ELLIPSIS}"), &sans(), None);
        assert!(over.width > room, "{longer:?} fits too");
        let ellipsis = typesetter.set(ELLIPSIS, &sans(), None);
        let last = cut.runs.last().and_then(|run| run.glyphs.last());
        let ends = ellipsis.runs[0].glyphs[0].id;
        assert_eq!(last.map(|glyph| glyph.id), Some(ends));

        let fits = typesetter.set(text, &sans(), Some(whole.width));
        assert!(
            (fits.width - whole.width).abs() < 1e-4,
            "left whole where it fits"
        );
        let none = typesetter.set(text, &sans(), Some(1.0));
        let glyphs: usize = none.runs.iter().map(|run| run.glyphs.len()).sum();
        assert_eq!(glyphs, 1, "the ellipsis alone");
    }

    #[test]
    fn lines_cut_to_no_room_are_as_wide_as_their_ellipsis() {
        let mut typesetter = Typesetter::default();
        let ellipsis = typesetter.ellipsis(&sans());
        assert!(ellipsis > 0.0);
        let none = typesetter.set("Meridian\nand more", &sans(), Some(0.0));
        assert!((none.width - ellipsis).abs() < 1e-4, "{}", none.width);
    }

    #[test]
    fn a_line_cut_in_its_middle_keeps_its_start_and_its_end() {
        let mut typesetter = Typesetter::default();
        let text = "a-file-whose-name-is-much-too-long-for-its-room.pdf";
        let whole = typesetter.set(text, &sans(), None);
        let room = whole.width / 2.0;
        let cut = typesetter.set_cut_in_middle(text, &sans(), room);
        assert!(cut.width <= room, "{} over {room}", cut.width);
        assert!(cut.width > room * 0.8, "{} well short of {room}", cut.width);
        let ids = |set: &Set| -> Vec<u32> {
            set.runs
                .iter()
                .flat_map(|run| run.glyphs.iter().map(|glyph| glyph.id))
                .collect()
        };
        let (cut, whole) = (ids(&cut), ids(&whole));
        let ellipsis = ids(&typesetter.set(ELLIPSIS, &sans(), None))[0];
        let at = cut
            .iter()
            .position(|&id| id == ellipsis)
            .expect("an ellipsis");
        let (start, end) = (&cut[..at], &cut[at + 1..]);
        assert!(whole.starts_with(start) && whole.ends_with(end));
        assert!(end.len() >= 4, "the extension kept");
        assert!(start.len().abs_diff(end.len()) <= 1, "{start:?} {end:?}");

        let fits = typesetter.set_cut_in_middle(text, &sans(), room * 2.0);
        assert_eq!(ids(&fits), whole, "left whole where it fits");
        let none = typesetter.set_cut_in_middle(text, &sans(), 1.0);
        assert_eq!(ids(&none), [ellipsis], "the ellipsis alone");
    }

    fn lines_of(set: &Set) -> Vec<f32> {
        let mut baselines: Vec<f32> = set.runs.iter().map(|run| run.glyphs[0].y).collect();
        baselines.dedup_by(|one, other| (*one - *other).abs() < 1e-3);
        baselines
    }

    #[test]
    fn text_wraps_between_words_to_its_width() {
        let mut typesetter = Typesetter::default();
        let line = typesetter.set("one one", &sans(), None);
        let one = typesetter.set("one", &sans(), None);
        let set = typesetter.wrapped(
            "one one\none",
            &sans(),
            one.width + 1.0,
            None,
            (Justify::Start, Breaks::Anywhere),
        );
        assert_eq!(lines_of(&set).len(), 3);
        assert!((set.height - 3.0 * line.height).abs() < 1e-3);
        assert!(set.width <= one.width + 1.0);
        let wide = typesetter.wrapped(
            "one one",
            &sans(),
            1000.0,
            None,
            (Justify::Start, Breaks::Anywhere),
        );
        assert!(
            (wide.width - line.width).abs() < 1e-4,
            "one line where it fits"
        );
        let word = typesetter.wrapped(
            "unbreakable",
            &sans(),
            one.width,
            None,
            (Justify::Start, Breaks::Anywhere),
        );
        assert!(
            lines_of(&word).len() > 1,
            "a word wider than the room is broken"
        );
        assert!(word.width <= one.width);
    }

    #[test]
    fn a_title_keeps_its_words_whole_and_cuts_one_too_wide_for_its_line() {
        let mut typesetter = Typesetter::default();
        let one = typesetter.set("one", &sans(), None);
        let ellipsis = typesetter.set(ELLIPSIS, &sans(), None).runs[0].glyphs[0].id;
        let width = one.width + 1.0;
        let title = (Justify::Start, Breaks::BetweenWords);
        let set = typesetter.wrapped("unbreakable one", &sans(), width, Some(3), title);
        let lines = lines_of(&set);
        assert_eq!(lines.len(), 2, "the word broken across lines");
        let last_on = |baseline: f32| {
            set.runs
                .iter()
                .filter(|run| (run.glyphs[0].y - baseline).abs() < 1e-3)
                .flat_map(|run| &run.glyphs)
                .last()
                .map(|glyph| glyph.id)
        };
        assert_eq!(last_on(lines[0]), Some(ellipsis), "the word not cut short");
        assert_ne!(last_on(lines[1]), Some(ellipsis), "the word after it cut");
        assert!(set.width <= width, "{} wide for {width}", set.width);
        let after: Vec<_> = set
            .spots
            .iter()
            .filter(|spot| spot.text.start >= 12)
            .collect();
        assert_eq!(
            (
                after.first().map(|spot| spot.text.start),
                after.last().map(|spot| spot.text.end)
            ),
            (Some(12), Some(15)),
            "the word after it whole"
        );
    }

    #[test]
    fn centred_lines_go_along_the_middle_of_the_widest() {
        let mut typesetter = Typesetter::default();
        let two = typesetter.set("one one", &sans(), None);
        let one = typesetter.set("one", &sans(), None);
        let set = typesetter.wrapped(
            "one one one",
            &sans(),
            two.width + 1.0,
            None,
            (Justify::Centre, Breaks::Anywhere),
        );
        assert!((set.width - two.width).abs() < 1e-3, "{}", set.width);
        let last = set.runs.last().expect("a run").glyphs[0].y;
        let left = set
            .runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .filter(|glyph| (glyph.y - last).abs() < 1e-3)
            .map(|glyph| glyph.x)
            .fold(f32::INFINITY, f32::min);
        assert!(
            (left - (two.width - one.width) / 2.0).abs() < 1.0,
            "the last line starts at {left}"
        );
        let start = typesetter.wrapped(
            "one one one",
            &sans(),
            two.width + 1.0,
            None,
            (Justify::Start, Breaks::Anywhere),
        );
        assert!(start.runs.last().expect("a run").glyphs[0].x.abs() < 1.0);
    }

    #[test]
    fn wrapped_text_left_over_past_its_last_line_ends_in_an_ellipsis() {
        let mut typesetter = Typesetter::default();
        let one = typesetter.set("one", &sans(), None);
        let ellipsis = typesetter.set(ELLIPSIS, &sans(), None).runs[0].glyphs[0].id;
        let ends = |set: &Set| {
            set.runs
                .last()
                .and_then(|run| run.glyphs.last())
                .map(|glyph| glyph.id)
        };
        let width = one.width + 1.0;
        let cut = typesetter.wrapped(
            "one one one",
            &sans(),
            width,
            Some(2),
            (Justify::Start, Breaks::Anywhere),
        );
        assert_eq!(lines_of(&cut).len(), 2);
        assert!((cut.height - 2.0 * one.height).abs() < 1e-3);
        assert!(cut.width <= width);
        assert_eq!(ends(&cut), Some(ellipsis));
        let paragraphs = typesetter.wrapped(
            "one\none\none",
            &sans(),
            width,
            Some(2),
            (Justify::Start, Breaks::Anywhere),
        );
        assert_eq!(lines_of(&paragraphs).len(), 2);
        assert_eq!(
            ends(&paragraphs),
            Some(ellipsis),
            "a paragraph left over too"
        );
        let all = typesetter.wrapped(
            "one one",
            &sans(),
            width,
            Some(2),
            (Justify::Start, Breaks::Anywhere),
        );
        assert_ne!(ends(&all), Some(ellipsis), "nothing left over");
        let blank = typesetter.wrapped(
            "one\n\none",
            &sans(),
            width,
            Some(2),
            (Justify::Start, Breaks::Anywhere),
        );
        assert_eq!(lines_of(&blank).len(), 2, "cut on the blank line");
    }

    #[test]
    fn a_name_wrapped_short_of_lines_keeps_its_end_on_its_last() {
        let mut typesetter = Typesetter::default();
        let name = "holiday photos from the long summer trip.png";
        let width = typesetter.set("holiday photos", &sans(), None).width + 1.0;
        let laid = (Justify::Centre, Breaks::Anywhere);
        let set = typesetter.wrapped_cut_in_middle(name, &sans(), width, Some(2), laid);
        assert_eq!(lines_of(&set).len(), 2);
        assert!(set.width <= width, "{} wide for {width}", set.width);
        let last = set.spots.iter().map(|spot| spot.text.end).max();
        assert_eq!(last, Some(name.len()), "the extension kept");
        let first_line = typesetter.wrapped(name, &sans(), width, Some(1), laid);
        let first_end = first_line.spots.iter().map(|spot| spot.text.end).max();
        assert!(
            set.spots
                .iter()
                .any(|spot| Some(spot.text.start) >= first_end && spot.text.end < name.len() - 4),
            "the second line starts where the first ends"
        );
        let cut = typesetter.wrapped(name, &sans(), width, Some(2), laid);
        assert_ne!(
            cut.spots.iter().map(|spot| spot.text.end).max(),
            Some(name.len()),
            "cut at its end without"
        );
    }

    #[test]
    fn unbroken_filenames_avoid_single_character_orphan_second_lines() {
        let mut typesetter = Typesetter::default();
        let line_texts = |text: &str, set: &Set| -> Vec<String> {
            let mut lines: Vec<(f32, usize, usize)> = Vec::new();
            for spot in &set.spots {
                if spot.text.is_empty() {
                    continue;
                }
                if let Some(last) = lines
                    .last_mut()
                    .filter(|(top, _, _)| (*top - spot.top).abs() < 1.0)
                {
                    last.1 = last.1.min(spot.text.start);
                    last.2 = last.2.max(spot.text.end);
                } else {
                    lines.push((spot.top, spot.text.start, spot.text.end));
                }
            }
            lines
                .into_iter()
                .map(|(_, start, end)| text[start..end].to_owned())
                .collect()
        };

        for (name, prefix) in [
            ("portrait_photo.jpg", "portrait_photo.jp"),
            ("archive_sample.tar.gz", "archive_sample.tar.g"),
            ("abcdefghijklmnopq", "abcdefghijklmnop"),
        ] {
            let width = typesetter.set(prefix, &sans(), None).width + 0.5;
            for justify in [Justify::Start, Justify::Centre] {
                let set = typesetter.wrapped_cut_in_middle(
                    name,
                    &sans(),
                    width,
                    Some(2),
                    (justify, Breaks::Anywhere),
                );
                assert!(set.width <= width + 0.01, "{name}: {} > {width}", set.width);
                let lines = line_texts(name, &set);
                assert_eq!(lines.len(), 2, "{name} ({justify:?}): {lines:?}");
                assert!(
                    lines[1].chars().count() >= MIN_BROKEN_TAIL,
                    "{name} ({justify:?}) produced orphan second line: {lines:?}"
                );
                assert_eq!(format!("{}{}", lines[0], lines[1]), name);
            }
        }
    }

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
    fn a_run_s_font_is_found_back_by_its_file() {
        let mut typesetter = Typesetter::default();
        let set = typesetter.set("Meridian", &sans(), None);
        let run = &set.runs[0];
        let (path, index) = typesetter.source(&run.font).expect("a file");
        let data = std::fs::read(&path).expect("the file");
        assert_eq!(index, run.font.index);
        assert_eq!(data, run.font.data.data(), "the bytes laid out with");
        assert_eq!(typesetter.source(&run.font), Some((path, index)), "kept");
    }

    #[test]
    fn a_caret_moves_by_characters_and_words_and_stands_between_glyphs() {
        let mut typesetter = Typesetter::default();
        let line = typesetter.editable("one two", &sans());
        assert!(line.caret(0).abs() < f32::EPSILON);
        let after_one = line.caret(3);
        assert!(after_one > 0.0 && after_one < line.caret(7));
        assert!((line.caret(7) - line.width()).abs() < 0.5);
        assert_eq!(line.index_at(after_one + 0.4), 3);
        assert_eq!(line.index_at(-10.0), 0);
        assert_eq!(line.index_at(1000.0), 7);
        assert_eq!(line.right(0), 1);
        assert_eq!(line.left(7), 6);
        assert_eq!(line.next_word(0), 3);
        assert_eq!(line.next_word(3), 7);
        assert_eq!(line.previous_word(7), 4);
        assert_eq!(line.previous_word(4), 0);
        assert_eq!(line.word_at(5), 4..7);
        let punctuated = typesetter.editable("one two!", &sans());
        assert_eq!(punctuated.previous_word(8), 4, "past what is no word");
        assert_eq!(punctuated.next_word(7), 8);
        let spans = line.spans(4..7);
        assert_eq!(spans.len(), 1);
        assert!(
            (spans[0].0 - line.caret(4)).abs() < 0.5 && (spans[0].1 - line.caret(7)).abs() < 0.5
        );
    }

    #[test]
    fn backspace_deletes_a_character_or_a_whole_emoji() {
        let mut typesetter = Typesetter::default();
        // An e and a combining acute, then a family made of four people.
        let text = "e\u{301}\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";
        let line = typesetter.editable(text, &sans());
        let accent = "e\u{301}".len();
        assert_eq!(line.before(text, text.len()), accent..text.len());
        assert_eq!(line.before(text, accent), 1..accent);
        assert_eq!(line.after(0), 0..accent);
        assert_eq!(line.before(text, 0), 0..0);
    }

    #[test]
    fn an_empty_line_is_as_tall_as_one_with_text() {
        let mut typesetter = Typesetter::default();
        let empty = typesetter.editable("", &sans());
        let full = typesetter.editable("Meridian", &sans());
        assert!(empty.height() > 0.0);
        assert!((empty.height() - full.height()).abs() < 0.5);
        assert!(empty.caret(0).abs() < f32::EPSILON);
    }

    #[test]
    fn lines_of_an_editable_are_moved_between_and_ended() {
        let mut typesetter = Typesetter::default();
        let font = Font::BODY;
        let one = typesetter.editable_in("ab", &font, Some(200.0));
        let lines = typesetter.editable_in("ab\ncd", &font, Some(200.0));
        let (_, first, height) = lines.caret_place(1);
        let (_, second, _) = lines.caret_place(4);
        assert!(second >= first + height - 0.5, "{first} {second}");
        let x = lines.caret_place(1).0;
        assert_eq!(lines.vertical(1, x, true), Some(4));
        assert_eq!(lines.vertical(4, x, false), Some(1));
        assert_eq!(lines.vertical(1, x, false), None);
        assert_eq!(lines.vertical(4, x, true), None);
        assert_eq!(lines.line_ends(4), (3, 5));
        assert_eq!(lines.index_at_point(0.0, second + 1.0), 3);
        assert!((lines.height() - 2.0 * one.height()).abs() < 1.0);
        let open = typesetter.editable_in("ab\n", &font, Some(200.0));
        assert!((open.height() - lines.height()).abs() < 1.0);
        let wrapped = typesetter.editable_in("word word word word", &font, Some(40.0));
        assert!(wrapped.height() > 2.0 * one.height());
        assert_eq!(lines.boxes(0..5).len(), 2);
    }

    #[test]
    fn editable_update_reshapes_only_changed_paragraphs_and_slices_visible_band() {
        let mut typesetter = Typesetter::default();
        let font = Font::MONOSPACE;
        let mut lines: Vec<String> = (0..100).map(|i| format!("log line {i:04}")).collect();
        let initial = lines.join("\n");
        let mut editable = typesetter.editable_in(&initial, &font, Some(400.0));
        let line_h = editable.height() / 100.0;

        // Editing one paragraph in the middle reshapes only that single paragraph.
        lines[50] = "log line 0050 edited".to_owned();
        let edited = lines.join("\n");
        assert_eq!(
            editable.update(&mut typesetter, &edited, &font, Some(400.0)),
            1
        );

        // Appending two lines reshapes only the two new paragraphs.
        lines.push("log line 0100".to_owned());
        lines.push("log line 0101".to_owned());
        let appended = lines.join("\n");
        assert_eq!(
            editable.update(&mut typesetter, &appended, &font, Some(400.0)),
            2
        );
        assert_eq!(editable.logical_line_tops().len(), 102);

        // Viewport band slices only the paragraphs inside the band.
        let band_top = 40.0 * line_h;
        let band_bot = 45.0 * line_h;
        let band_lines = editable.logical_line_tops_in_band(Some((band_top, band_bot)));
        assert!(band_lines.len() <= 7, "got {} lines", band_lines.len());
        let band_set = editable.runs_in_band(Some((band_top, band_bot)));
        assert!(!band_set.runs.is_empty());
        assert!(band_set.runs.iter().all(|run| {
            run.glyphs
                .iter()
                .all(|glyph| glyph.y >= band_top && glyph.y <= band_bot)
        }));

        // Empty paragraphs report the full line height instead of a 1 px floor.
        let with_blank = typesetter.editable_in("first\n\nthird", &font, Some(400.0));
        let tops = with_blank.logical_line_tops();
        assert_eq!(tops.len(), 3);
        let blank_height = tops[1].2 - tops[1].1;
        let first_height = tops[0].2 - tops[0].1;
        assert!(
            (blank_height - first_height).abs() < 1.0,
            "blank line height {blank_height} vs first line {first_height}"
        );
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

    #[test]
    fn editable_styled_shapes_spans_incrementally_and_shifts_spots() {
        let mut typesetter = Typesetter::default();
        let text = "plain line\nbold word";
        let bold_start = "plain line\n".len();
        let span = StyleSpan {
            range: bold_start..(bold_start + 4),
            weight: Some(Weight::BOLD),
            italic: false,
            monospace: false,
        };
        let mut editable =
            typesetter.editable_in_styled(text, &Font::BODY, None, std::slice::from_ref(&span));
        let set = editable.runs_in_band(None);
        assert!(
            set.spots
                .iter()
                .any(|spot| spot.text.start >= bold_start && spot.text.end <= bold_start + 4),
            "runs_in_band must expose byte-shifted spots for second paragraph"
        );
        // Updating with identical text and spans reshapes 0 paragraphs.
        assert_eq!(
            editable.update_styled(&mut typesetter, text, &Font::BODY, None, &[span]),
            0
        );
        // Changing only the second paragraph's span reshapes only 1 paragraph.
        let mono_span = StyleSpan {
            range: bold_start..(bold_start + 4),
            weight: None,
            italic: false,
            monospace: true,
        };
        assert_eq!(
            editable.update_styled(&mut typesetter, text, &Font::BODY, None, &[mono_span]),
            1
        );
    }

    #[test]
    fn middle_elision_maps_suffix_spots_when_removing_fewer_bytes_than_ellipsis() {
        assert_eq!(Kept::Ends(2, 3).of(5..6, 0), 3..4);
        assert_eq!(Kept::Ends(2, 4).of(5..6, 0), 4..5);

        let mut typesetter = Typesetter::default();
        let font = sans();
        let whole = typesetter.set("WWWWWW", &font, None).width;
        let elided = typesetter.set("WW\u{2026}WW", &font, None).width;
        assert!(elided < whole, "expected {elided} < {whole}");
        let set = typesetter.set_cut_in_middle("WWWWWW", &font, f32::midpoint(elided, whole));
        let texts: Vec<_> = set.spots.iter().map(|spot| spot.text.clone()).collect();
        assert_eq!(texts, vec![0..1, 1..2, 2..2, 4..5, 5..6]);
    }

    #[test]
    fn middle_elision_of_empty_text_handles_negative_and_nan_width() {
        let mut typesetter = Typesetter::default();
        let font = sans();
        for width in [-1.0, f32::NAN] {
            let cut = typesetter.set_cut_in_middle("", &font, width);
            assert!(cut.spots.is_empty());
        }
        let wrapped = typesetter.wrapped_cut_in_middle(
            "",
            &font,
            -1.0,
            Some(1),
            (Justify::Start, Breaks::BetweenWords),
        );
        assert!(wrapped.spots.iter().all(|spot| spot.text == (0..0)));
    }

    #[test]
    fn centered_wrap_ignores_hidden_paragraphs_past_line_limit() {
        let mut typesetter = Typesetter::default();
        let font = sans();
        let short_hidden = typesetter.wrapped(
            "hi\nbb\nx",
            &font,
            300.0,
            Some(2),
            (Justify::Centre, Breaks::BetweenWords),
        );
        let wide_hidden = typesetter.wrapped(
            "hi\nbb\nWWWWWWWWWWWWWWWWWWWWWW",
            &font,
            300.0,
            Some(2),
            (Justify::Centre, Breaks::BetweenWords),
        );
        let first_line_left = |set: &Set| {
            set.spots
                .iter()
                .find(|spot| spot.text.start == 0 && !spot.text.is_empty())
                .expect("first line spot")
                .left
        };
        assert!(
            (first_line_left(&wide_hidden) - first_line_left(&short_hidden)).abs() < 0.01,
            "hidden third paragraph shifted centered first line: {} vs {}",
            first_line_left(&wide_hidden),
            first_line_left(&short_hidden),
        );
        assert!(
            (wide_hidden.width - short_hidden.width).abs() < 0.01,
            "hidden third paragraph inflated width: {} vs {}",
            wide_hidden.width,
            short_hidden.width,
        );
    }

    #[test]
    fn centered_anywhere_at_exact_line_limit_with_more_paragraphs_does_not_rewrap() {
        let mut typesetter = Typesetter::default();
        let font = sans();
        let with_dot = typesetter.set("abcdefghijklm.", &font, None).width;
        let with_r = typesetter.set("abcdefghijklm.r", &font, None).width;
        let width = f32::midpoint(with_dot, with_r);
        let text = "abcdefghijklm.rs\nnext";

        let start = typesetter.wrapped(
            text,
            &font,
            width,
            Some(2),
            (Justify::Start, Breaks::Anywhere),
        );
        let centered = typesetter.wrapped(
            text,
            &font,
            width,
            Some(2),
            (Justify::Centre, Breaks::Anywhere),
        );
        let first_line_end = |set: &Set| {
            let first_top = set.spots.first().expect("first spot").top;
            set.spots
                .iter()
                .filter(|spot| (spot.top - first_top).abs() < 0.5)
                .map(|spot| spot.text.end)
                .max()
                .expect("first line end")
        };
        assert_eq!(
            first_line_end(&centered),
            first_line_end(&start),
            "centered wrap must not re-break line 0 at a narrower rebalanced width when rebalancing is skipped"
        );
    }
}

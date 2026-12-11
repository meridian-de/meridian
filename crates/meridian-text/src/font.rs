use std::{
    borrow::Cow,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use parley::{
    FontContext, FontData, FontFamilyName, FontFeature, FontStyle, FontVariation, FontWeight,
    FontWidth, GenericFamily,
    fontique::{Blob, SourceKind},
    setting::Tag,
};
use skrifa::{FontRef, MetadataProvider, string::StringId};

use crate::Weight;

const PIXELS_A_POINT: f32 = 96.0 / 72.0;

const INTERFACE_POINTS: f32 = 11.0;

const SANS: &[FontFamilyName<'static>] = &[
    FontFamilyName::Generic(GenericFamily::SansSerif),
    FontFamilyName::Generic(GenericFamily::Emoji),
];

const EMOJI_SANS: &[FontFamilyName<'static>] = &[
    FontFamilyName::Generic(GenericFamily::Emoji),
    FontFamilyName::Generic(GenericFamily::SansSerif),
];

pub(crate) const MONOSPACE: &[FontFamilyName<'static>] = &[
    FontFamilyName::Generic(GenericFamily::Monospace),
    FontFamilyName::Generic(GenericFamily::SansSerif),
    FontFamilyName::Generic(GenericFamily::Emoji),
];

const EMOJI_MONOSPACE: &[FontFamilyName<'static>] = &[
    FontFamilyName::Generic(GenericFamily::Emoji),
    FontFamilyName::Generic(GenericFamily::Monospace),
    FontFamilyName::Generic(GenericFamily::SansSerif),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Custom,
    Interface,
    Monospace,
}

const TABULAR: FontFeature = FontFeature::new(Tag::new(b"tnum"), 1);

const OVERRIDE_WEIGHT: u8 = 1 << 0;
const OVERRIDE_STYLE: u8 = 1 << 1;
const OVERRIDE_WIDTH: u8 = 1 << 2;

/// Inline typographic style override for a byte range of a text string.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleSpan {
    pub range: Range<usize>,
    pub weight: Option<Weight>,
    pub italic: bool,
    pub monospace: bool,
}

/// A font: the interface font, the session's monospace or families a
/// description names, the first that has a glyph drawing it, its style and
/// its size. The constants are the sizes and weights text takes by what it
/// is, and a font goes from one of them to another weight or size:
/// `Font::HEADING.tabular()`, `Font::SMALL.bold()`, `Font::BODY.size(13.0)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Font {
    families: Cow<'static, [FontFamilyName<'static>]>,
    pub(crate) stack: Cow<'static, [FontFamilyName<'static>]>,
    pub(crate) role: Role,
    pub(crate) weight: FontWeight,
    pub(crate) style: FontStyle,
    pub(crate) width: FontWidth,
    pub(crate) size: f32,
    pub(crate) variations: Vec<FontVariation>,
    pub(crate) features: Vec<FontFeature>,
    pub(crate) tabular: bool,
    pub(crate) overrides: u8,
}

impl Font {
    /// Body text, in the interface font.
    pub const BODY: Self = Self {
        families: Cow::Borrowed(&[]),
        stack: Cow::Borrowed(&[]),
        role: Role::Interface,
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
        width: FontWidth::NORMAL,
        size: INTERFACE_POINTS * PIXELS_A_POINT,
        variations: Vec::new(),
        features: Vec::new(),
        tabular: false,
        overrides: 0,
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
        role: Role::Monospace,
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
        width: FontWidth::NORMAL,
        size: INTERFACE_POINTS * PIXELS_A_POINT,
        variations: Vec::new(),
        features: Vec::new(),
        tabular: false,
        overrides: 0,
    };

    /// The font a description in the session's settings names, as
    /// "Cantarell Bold 11": families, style words, a size in points (or
    /// pixels, ending in "px"), then axes as "@wght=650,wdth=90" and
    /// OpenType features as "#tnum=1,zero". What it leaves out is the
    /// regular face at 10 points.
    pub fn from_description(description: &str) -> Self {
        parse_description(description).0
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
        self.role = Role::Custom;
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
        self.overrides |= OVERRIDE_WEIGHT;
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
        self.overrides |= OVERRIDE_STYLE;
        self
    }

    /// The same font with every digit as wide, for figures that change in
    /// place, as a clock's or a counter's.
    #[must_use]
    pub const fn tabular(mut self) -> Self {
        self.tabular = true;
        self
    }

    pub(crate) fn features(&self) -> Cow<'_, [FontFeature]> {
        if !self.tabular {
            return Cow::Borrowed(&self.features);
        }
        if self.features.is_empty() {
            return Cow::Borrowed(&[TABULAR]);
        }
        let mut merged = self.features.clone();
        if let Some(existing) = merged.iter_mut().find(|item| item.tag == TABULAR.tag) {
            *existing = TABULAR;
        } else {
            merged.push(TABULAR);
        }
        Cow::Owned(merged)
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
        let lower = word.to_ascii_lowercase();
        if let Some(weight) = parse_numeric_weight(&lower) {
            self.weight = weight;
            return true;
        }
        if let Some(style) = parse_angled_style(&lower) {
            self.style = style;
            return true;
        }
        let word = lower.replace('-', "");
        if let Some(weight) = parse_weight(&word) {
            self.weight = weight;
            return true;
        }
        if let Some(width) = parse_width(&word) {
            self.width = width;
            return true;
        }
        if let Some(style) = parse_style(&word) {
            self.style = style;
            return true;
        }
        is_ignored_style_word(&word)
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
        let points = (self.size / PIXELS_A_POINT * 100.0).round() / 100.0;
        let mut words = vec![families.join(", ")];
        if let Some(width) = format_width(self.width) {
            words.push(width.to_owned());
        }
        if let Some(weight) = format_weight(self.weight) {
            words.push(weight);
        }
        if let Some(style) = format_style(self.style) {
            words.push(style);
        }
        words.push(points.to_string());
        if !self.variations.is_empty() {
            let axes: Vec<String> = self
                .variations
                .iter()
                .map(|axis| format!("{}={}", axis.tag, axis.value))
                .collect();
            words.push(format!("@{}", axes.join(",")));
        }
        let features = self.features();
        if !features.is_empty() {
            let settings: Vec<String> = features
                .iter()
                .map(|setting| format!("{}={}", setting.tag, setting.value))
                .collect();
            words.push(format!("#{}", settings.join(",")));
        }
        words.retain(|word| !word.is_empty());
        formatter.write_str(&words.join(" "))
    }
}

fn format_weight(weight: FontWeight) -> Option<String> {
    let value = weight.value();
    let named = match value {
        100.0 => Some("Thin"),
        200.0 => Some("ExtraLight"),
        300.0 => Some("Light"),
        350.0 => Some("SemiLight"),
        380.0 => Some("Book"),
        400.0 => return None,
        500.0 => Some("Medium"),
        600.0 => Some("SemiBold"),
        700.0 => Some("Bold"),
        800.0 => Some("ExtraBold"),
        900.0 => Some("Black"),
        950.0 => Some("ExtraBlack"),
        _ => None,
    };
    Some(named.map_or_else(|| format!("Weight={value}"), str::to_owned))
}

fn format_width(width: FontWidth) -> Option<&'static str> {
    if width == FontWidth::ULTRA_CONDENSED {
        Some("UltraCondensed")
    } else if width == FontWidth::EXTRA_CONDENSED {
        Some("ExtraCondensed")
    } else if width == FontWidth::CONDENSED {
        Some("Condensed")
    } else if width == FontWidth::SEMI_CONDENSED {
        Some("SemiCondensed")
    } else if width == FontWidth::SEMI_EXPANDED {
        Some("SemiExpanded")
    } else if width == FontWidth::EXPANDED {
        Some("Expanded")
    } else if width == FontWidth::EXTRA_EXPANDED {
        Some("ExtraExpanded")
    } else if width == FontWidth::ULTRA_EXPANDED {
        Some("UltraExpanded")
    } else {
        None
    }
}

fn format_style(style: FontStyle) -> Option<String> {
    match style {
        FontStyle::Normal => None,
        FontStyle::Italic => Some("Italic".to_owned()),
        FontStyle::Oblique(None) => Some("Oblique".to_owned()),
        FontStyle::Oblique(Some(angle)) => Some(format!("Oblique={angle}")),
    }
}

fn parse_numeric_weight(word: &str) -> Option<FontWeight> {
    let value: f32 = word.strip_prefix("weight=")?.parse().ok()?;
    (value.is_finite() && (1.0..=1000.0).contains(&value)).then(|| FontWeight::new(value))
}

fn parse_angled_style(word: &str) -> Option<FontStyle> {
    let value: f32 = word.strip_prefix("oblique=")?.parse().ok()?;
    (value.is_finite() && (-90.0..=90.0).contains(&value))
        .then_some(FontStyle::Oblique(Some(value)))
}

fn parse_weight(word: &str) -> Option<FontWeight> {
    match word {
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
    }
}

fn parse_width(word: &str) -> Option<FontWidth> {
    match word {
        "ultracondensed" => Some(FontWidth::ULTRA_CONDENSED),
        "extracondensed" => Some(FontWidth::EXTRA_CONDENSED),
        "condensed" => Some(FontWidth::CONDENSED),
        "semicondensed" => Some(FontWidth::SEMI_CONDENSED),
        "semiexpanded" => Some(FontWidth::SEMI_EXPANDED),
        "expanded" => Some(FontWidth::EXPANDED),
        "extraexpanded" => Some(FontWidth::EXTRA_EXPANDED),
        "ultraexpanded" => Some(FontWidth::ULTRA_EXPANDED),
        _ => None,
    }
}

fn parse_style(word: &str) -> Option<FontStyle> {
    match word {
        "roman" => Some(FontStyle::Normal),
        "italic" => Some(FontStyle::Italic),
        "oblique" => Some(FontStyle::Oblique(None)),
        _ => None,
    }
}

// Words for small capitals and for which way text is turned are taken but
// change nothing drawn here.
fn is_ignored_style_word(word: &str) -> bool {
    matches!(
        word,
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
    )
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

fn emoji_first(stack: &[FontFamilyName<'static>]) -> Vec<FontFamilyName<'static>> {
    let emoji = FontFamilyName::Generic(GenericFamily::Emoji);
    let mut out = Vec::with_capacity(stack.len() + 1);
    out.push(emoji.clone());
    out.extend(stack.iter().filter(|&family| *family != emoji).cloned());
    out
}

fn parse_description(description: &str) -> (Font, bool) {
    let mut font = Font {
        role: Role::Custom,
        size: 10.0 * PIXELS_A_POINT,
        ..Font::BODY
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
    let has_size = if let Some(size) = words.last().and_then(|word| size(word)) {
        font.size = size;
        words.pop();
        true
    } else {
        false
    };
    while let Some(word) = words.last()
        && font.style_word(word)
    {
        words.pop();
    }
    (font.family(&words.join(" ")), has_size)
}

#[derive(Debug, Clone, PartialEq)]
struct SessionFace {
    stack: Cow<'static, [FontFamilyName<'static>]>,
    emoji_stack: Cow<'static, [FontFamilyName<'static>]>,
    ratio: f32,
    weight: FontWeight,
    style: FontStyle,
    width: FontWidth,
    variations: Vec<FontVariation>,
    features: Vec<FontFeature>,
}

impl SessionFace {
    fn from_description(
        description: &str,
        default_stack: &'static [FontFamilyName<'static>],
        default_emoji: &'static [FontFamilyName<'static>],
        fallback_generic: Option<GenericFamily>,
    ) -> Self {
        let (chosen, has_size) = parse_description(description);
        let (stack, emoji_stack) = if chosen.families.is_empty() {
            (Cow::Borrowed(default_stack), Cow::Borrowed(default_emoji))
        } else {
            let mut stack = chosen.stack.into_owned();
            if let Some(generic) = fallback_generic {
                let fallback = FontFamilyName::Generic(generic);
                if !stack.contains(&fallback) {
                    let sans = FontFamilyName::Generic(GenericFamily::SansSerif);
                    let at = stack
                        .iter()
                        .position(|item| *item == sans)
                        .unwrap_or(stack.len());
                    stack.insert(at, fallback);
                }
            }
            let emoji_stack = Cow::Owned(emoji_first(&stack));
            (Cow::Owned(stack), emoji_stack)
        };
        let ratio = if has_size || !chosen.families.is_empty() {
            chosen.size / Font::BODY.size
        } else {
            1.0
        };
        Self {
            stack,
            emoji_stack,
            ratio,
            weight: chosen.weight,
            style: chosen.style,
            width: chosen.width,
            variations: chosen.variations,
            features: chosen.features,
        }
    }

    fn merge_variations<'a>(&'a self, font: &'a Font) -> Cow<'a, [FontVariation]> {
        if self.variations.is_empty() {
            return Cow::Borrowed(&font.variations);
        }
        let overrides = font.overrides & (OVERRIDE_WEIGHT | OVERRIDE_STYLE | OVERRIDE_WIDTH);
        if font.variations.is_empty() && overrides == 0 {
            return Cow::Borrowed(&self.variations);
        }
        let wght = Tag::new(b"wght");
        let ital = Tag::new(b"ital");
        let slnt = Tag::new(b"slnt");
        let wdth = Tag::new(b"wdth");
        let mut merged: Vec<FontVariation> = self
            .variations
            .iter()
            .copied()
            .filter(|axis| {
                !((overrides & OVERRIDE_WEIGHT != 0 && axis.tag == wght)
                    || (overrides & OVERRIDE_STYLE != 0 && (axis.tag == ital || axis.tag == slnt))
                    || (overrides & OVERRIDE_WIDTH != 0 && axis.tag == wdth))
            })
            .collect();
        for &axis in &font.variations {
            if let Some(existing) = merged.iter_mut().find(|item| item.tag == axis.tag) {
                *existing = axis;
            } else {
                merged.push(axis);
            }
        }
        Cow::Owned(merged)
    }

    fn merge_features<'a>(&'a self, font: &'a Font) -> Cow<'a, [FontFeature]> {
        if self.features.is_empty() {
            return font.features();
        }
        if font.features.is_empty() && !font.tabular {
            return Cow::Borrowed(&self.features);
        }
        let mut merged = self.features.clone();
        for &setting in &font.features {
            if let Some(existing) = merged.iter_mut().find(|item| item.tag == setting.tag) {
                *existing = setting;
            } else {
                merged.push(setting);
            }
        }
        if font.tabular {
            if let Some(existing) = merged.iter_mut().find(|item| item.tag == TABULAR.tag) {
                *existing = TABULAR;
            } else {
                merged.push(TABULAR);
            }
        }
        Cow::Owned(merged)
    }
}

pub(crate) struct ResolvedFont<'a> {
    pub(crate) stack: &'a [FontFamilyName<'static>],
    pub(crate) size: f32,
    pub(crate) weight: FontWeight,
    pub(crate) style: FontStyle,
    pub(crate) width: FontWidth,
    pub(crate) variations: Cow<'a, [FontVariation]>,
    pub(crate) features: Cow<'a, [FontFeature]>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SessionFonts {
    interface: SessionFace,
    monospace: SessionFace,
    scale: f32,
}

impl Default for SessionFonts {
    fn default() -> Self {
        Self {
            interface: SessionFace {
                stack: Cow::Borrowed(SANS),
                emoji_stack: Cow::Borrowed(EMOJI_SANS),
                ratio: 1.0,
                weight: FontWeight::NORMAL,
                style: FontStyle::Normal,
                width: FontWidth::NORMAL,
                variations: Vec::new(),
                features: Vec::new(),
            },
            monospace: SessionFace {
                stack: Cow::Borrowed(MONOSPACE),
                emoji_stack: Cow::Borrowed(EMOJI_MONOSPACE),
                ratio: 1.0,
                weight: FontWeight::NORMAL,
                style: FontStyle::Normal,
                width: FontWidth::NORMAL,
                variations: Vec::new(),
                features: Vec::new(),
            },
            scale: 1.0,
        }
    }
}

impl SessionFonts {
    #[cfg(test)]
    pub(crate) fn from_interface(interface: &str, scale: f64) -> Self {
        Self::from_descriptions(interface, "", scale)
    }

    pub(crate) fn from_descriptions(interface: &str, monospace: &str, scale: f64) -> Self {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale as f32
        } else {
            1.0
        };
        Self {
            interface: SessionFace::from_description(interface, SANS, EMOJI_SANS, None),
            monospace: SessionFace::from_description(
                monospace,
                MONOSPACE,
                EMOJI_MONOSPACE,
                Some(GenericFamily::Monospace),
            ),
            scale,
        }
    }

    pub(crate) fn with_interface(&self, interface: &str, scale: f64) -> Self {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale as f32
        } else {
            1.0
        };
        Self {
            interface: SessionFace::from_description(interface, SANS, EMOJI_SANS, None),
            monospace: self.monospace.clone(),
            scale,
        }
    }

    pub(crate) fn with_monospace(&self, monospace: &str) -> Self {
        Self {
            interface: self.interface.clone(),
            monospace: SessionFace::from_description(
                monospace,
                MONOSPACE,
                EMOJI_MONOSPACE,
                Some(GenericFamily::Monospace),
            ),
            scale: self.scale,
        }
    }

    pub(crate) fn monospace_stack(&self) -> &[FontFamilyName<'static>] {
        &self.monospace.stack
    }

    pub(crate) fn resolve<'a>(&'a self, font: &'a Font) -> ResolvedFont<'a> {
        let face = match font.role {
            Role::Interface => Some(&self.interface),
            Role::Monospace => Some(&self.monospace),
            Role::Custom => None,
        };
        if let Some(face) = face {
            ResolvedFont {
                stack: &face.stack,
                size: font.size * face.ratio * self.scale,
                weight: if font.overrides & OVERRIDE_WEIGHT != 0 {
                    font.weight
                } else {
                    face.weight
                },
                style: if font.overrides & OVERRIDE_STYLE != 0 {
                    font.style
                } else {
                    face.style
                },
                width: if font.overrides & OVERRIDE_WIDTH != 0 {
                    font.width
                } else {
                    face.width
                },
                variations: face.merge_variations(font),
                features: face.merge_features(font),
            }
        } else {
            ResolvedFont {
                stack: &font.stack,
                size: font.size * self.scale,
                weight: font.weight,
                style: font.style,
                width: font.width,
                variations: Cow::Borrowed(&font.variations),
                features: font.features(),
            }
        }
    }

    pub(crate) fn emoji_stack_for<'a>(
        &'a self,
        font: &'a Font,
    ) -> Cow<'a, [FontFamilyName<'static>]> {
        match font.role {
            Role::Interface => return Cow::Borrowed(&self.interface.emoji_stack),
            Role::Monospace => return Cow::Borrowed(&self.monospace.emoji_stack),
            Role::Custom => {}
        }
        if font.stack.first() == Some(&FontFamilyName::Generic(GenericFamily::Emoji)) {
            return Cow::Borrowed(&font.stack);
        }
        Cow::Owned(emoji_first(&font.stack))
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

pub(crate) fn register_all_into(fonts: &mut FontContext) {
    for (_, data) in REGISTERED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
    {
        fonts.collection.register_fonts(data.clone(), None);
    }
}

pub(crate) fn find_source(fonts: &mut FontContext, font: &FontData) -> Option<(PathBuf, u32)> {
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
        let Some(family) = fonts.collection.family_by_name(&name) else {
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
            if fonts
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
    // Fallback when the cache evicted the bytes: match the unique family file
    // with the same size.
    sized.dedup();
    match sized.as_slice() {
        [path] => Some((path.clone(), font.index)),
        _ => None,
    }
}

fn file_size(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|metadata| metadata.len())
}

#[cfg(test)]
pub(crate) fn sans() -> Font {
    Font::from_description("Sans 11")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Typesetter;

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
        assert_eq!(Font::from_description("").families.as_ref(), []);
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

        let full = Font::from_description(
            "Cantarell, monospace Condensed Book Oblique 14px @wght=650,wdth=90 #tnum=1,zero=1,ss01=1",
        );
        assert_eq!(Font::from_description(&full.to_string()), full);

        let arbitrary = Font::from_description("Inter 11").weight(Weight::new(450.0));
        let reparsed = Font::from_description(&arbitrary.to_string());
        assert_eq!(reparsed.weight, Weight::new(450.0));
        assert_eq!(reparsed.to_string(), arbitrary.to_string());

        let slanted = Font::from_description("Inter Oblique=-10 12");
        assert_eq!(slanted.style, FontStyle::Oblique(Some(-10.0)));
        assert_eq!(Font::from_description(&slanted.to_string()), slanted);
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
    fn session_fonts_emoji_stack_borrows_interface_and_prepends_emoji() {
        let emoji = FontFamilyName::Generic(GenericFamily::Emoji);
        let sans = FontFamilyName::Generic(GenericFamily::SansSerif);
        let mono = FontFamilyName::Generic(GenericFamily::Monospace);
        let body = Font::BODY;
        let monospace = Font::MONOSPACE;

        let default_session = SessionFonts::default();
        let borrowed = default_session.emoji_stack_for(&body);
        assert!(matches!(borrowed, Cow::Borrowed(_)));
        assert_eq!(borrowed.as_ref(), &[emoji.clone(), sans.clone()]);

        let custom = SessionFonts::from_interface("Inter 11", 1.0);
        let custom_borrowed = custom.emoji_stack_for(&body);
        assert!(matches!(custom_borrowed, Cow::Borrowed(_)));
        assert_eq!(custom_borrowed.first(), Some(&emoji));
        assert_eq!(
            custom_borrowed
                .iter()
                .filter(|family| **family == emoji)
                .count(),
            1
        );

        let mono_borrowed = custom.emoji_stack_for(&monospace);
        assert!(matches!(mono_borrowed, Cow::Borrowed(_)));
        assert_eq!(mono_borrowed.as_ref(), &[emoji.clone(), mono, sans.clone()]);

        let custom_font = Font::from_description("Inter 11");
        let owned = custom.emoji_stack_for(&custom_font);
        assert!(matches!(owned, Cow::Owned(_)));
        assert_eq!(owned.first(), Some(&emoji));

        let emoji_font = Font::from_description("emoji 11");
        let already_emoji = custom.emoji_stack_for(&emoji_font);
        assert!(matches!(already_emoji, Cow::Borrowed(_)));
        assert_eq!(already_emoji.first(), Some(&emoji));
    }

    #[test]
    fn session_monospace_routes_font_monospace_and_inline_spans() {
        let session = SessionFonts::from_descriptions("Inter 11", "JetBrains Mono Medium 14", 1.0);
        let mono_font = Font::MONOSPACE;
        let resolved = session.resolve(&mono_font);
        assert_eq!(
            resolved.stack,
            &[
                FontFamilyName::Named("JetBrains Mono".into()),
                FontFamilyName::Generic(GenericFamily::Monospace),
                FontFamilyName::Generic(GenericFamily::SansSerif),
                FontFamilyName::Generic(GenericFamily::Emoji),
            ]
        );
        assert_eq!(resolved.weight, FontWeight::MEDIUM);
        assert!((resolved.size - 14.0 * PIXELS_A_POINT).abs() < 0.01);

        let mut typesetter = Typesetter::default();
        assert!(!typesetter.follow_monospace(""));
        assert!(typesetter.follow_monospace("Serif 16"));
        let mono_set = typesetter.set("code", &Font::MONOSPACE, None);
        assert!((mono_set.runs[0].size - 16.0 * PIXELS_A_POINT).abs() < 0.01);
        let body_set = typesetter.set("body", &Font::BODY, None);
        assert!((body_set.runs[0].size - Font::BODY.pixels()).abs() < 0.01);
        assert!(typesetter.follow_session_fonts("Sans 12", "Serif 15", 1.0));
        let updated_mono = typesetter.set("code", &Font::MONOSPACE, None);
        assert!((updated_mono.runs[0].size - 15.0 * PIXELS_A_POINT).abs() < 0.01);
    }

    #[test]
    fn session_interface_applies_size_only_ratio_and_attribute_defaults_with_overrides() {
        let mut typesetter = Typesetter::default();
        assert!(typesetter.follow_session("13", 1.0));
        let sized = typesetter.set("Mg", &Font::BODY, None);
        assert!(
            (sized.runs[0].size - 13.0 * PIXELS_A_POINT).abs() < 0.01,
            "size-only interface description must scale Font::BODY: got {}",
            sized.runs[0].size
        );
        let small = typesetter.set("Mg", &Font::SMALL, None);
        assert!(
            (small.runs[0].size - Font::SMALL.pixels() * (13.0 / 11.0)).abs() < 0.01,
            "size-only ratio must scale Font::SMALL proportionally"
        );

        let session = SessionFonts::from_interface(
            "Inter Medium Condensed Italic 12 @wght=550,opsz=12 #tnum=0,zero=1",
            1.0,
        );
        let body_font = Font::BODY;
        let body = session.resolve(&body_font);
        assert_eq!(body.weight, FontWeight::MEDIUM);
        assert_eq!(body.width, FontWidth::CONDENSED);
        assert_eq!(body.style, FontStyle::Italic);
        assert!((body.size - 12.0 * PIXELS_A_POINT).abs() < 0.01);
        assert_eq!(
            body.variations.as_ref(),
            &[
                FontVariation::new(Tag::new(b"wght"), 550.0),
                FontVariation::new(Tag::new(b"opsz"), 12.0),
            ]
        );
        assert_eq!(
            body.features.as_ref(),
            &[
                FontFeature::new(Tag::new(b"tnum"), 0),
                FontFeature::new(Tag::new(b"zero"), 1),
            ]
        );

        let title_font = Font::TITLE;
        let title = session.resolve(&title_font);
        assert_eq!(title.weight, FontWeight::EXTRA_BOLD);
        assert_eq!(title.width, FontWidth::CONDENSED);
        assert_eq!(title.style, FontStyle::Italic);
        assert_eq!(
            title.variations.as_ref(),
            &[FontVariation::new(Tag::new(b"opsz"), 12.0)]
        );
        assert!((title.size - Font::TITLE.pixels() * (12.0 / 11.0)).abs() < 0.01);

        let tabular_body = Font::BODY.tabular();
        let resolved_tabular = session.resolve(&tabular_body);
        assert_eq!(
            resolved_tabular.features.as_ref(),
            &[
                FontFeature::new(Tag::new(b"tnum"), 1),
                FontFeature::new(Tag::new(b"zero"), 1),
            ]
        );

        let upright_session = SessionFonts::from_interface("Inter Medium 11", 1.0);
        let italic_body = Font::BODY.italic();
        let resolved_italic = upright_session.resolve(&italic_body);
        assert_eq!(resolved_italic.style, FontStyle::Italic);
        assert_eq!(resolved_italic.weight, FontWeight::MEDIUM);

        let mut styled = Typesetter::default();
        assert!(styled.follow_session("Sans Bold 11", 1.0));
        let bold_set = styled.set("Mg", &Font::BODY, None);
        let normal_override = styled.set("Mg", &Font::BODY.weight(Weight::NORMAL), None);
        let title_override = styled.set("Mg", &Font::TITLE, None);
        assert_ne!(
            (bold_set.runs[0].font.data.id(), &bold_set.runs[0].coords),
            (
                normal_override.runs[0].font.data.id(),
                &normal_override.runs[0].coords
            ),
            "interface bold default must apply to Font::BODY while explicit Weight::NORMAL overrides it"
        );
        assert!(
            (title_override.runs[0].size - Font::TITLE.pixels()).abs() < 0.01,
            "title size matches 11pt interface ratio"
        );
    }
}

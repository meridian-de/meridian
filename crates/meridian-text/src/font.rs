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

const TABULAR: FontFeature = FontFeature::new(Tag::new(b"tnum"), 1);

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
    pub(crate) interface: bool,
    pub(crate) weight: FontWeight,
    pub(crate) style: FontStyle,
    pub(crate) width: FontWidth,
    pub(crate) size: f32,
    pub(crate) variations: Vec<FontVariation>,
    pub(crate) features: Vec<FontFeature>,
    pub(crate) tabular: bool,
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

    pub(crate) fn features(&self) -> Cow<'_, [FontFeature]> {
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

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SessionFonts {
    interface: Cow<'static, [FontFamilyName<'static>]>,
    emoji_interface: Cow<'static, [FontFamilyName<'static>]>,
    ratio: f32,
    scale: f32,
}

impl Default for SessionFonts {
    fn default() -> Self {
        Self {
            interface: Cow::Borrowed(SANS),
            emoji_interface: Cow::Borrowed(EMOJI_SANS),
            ratio: 1.0,
            scale: 1.0,
        }
    }
}

impl SessionFonts {
    pub(crate) fn from_interface(interface: &str, scale: f64) -> Self {
        let chosen = Font::from_description(interface);
        let scale = if scale.is_finite() && scale > 0.0 {
            scale as f32
        } else {
            1.0
        };
        if chosen.families.is_empty() {
            Self {
                scale,
                ..Self::default()
            }
        } else {
            let emoji_interface = Cow::Owned(emoji_first(&chosen.stack));
            Self {
                ratio: chosen.size / Font::BODY.size,
                interface: chosen.stack,
                emoji_interface,
                scale,
            }
        }
    }

    pub(crate) fn of<'a>(&'a self, font: &'a Font) -> (&'a [FontFamilyName<'static>], f32) {
        if font.interface {
            (&self.interface, font.size * self.ratio * self.scale)
        } else {
            (&font.stack, font.size * self.scale)
        }
    }

    pub(crate) fn emoji_stack_for<'a>(
        &'a self,
        font: &'a Font,
    ) -> Cow<'a, [FontFamilyName<'static>]> {
        if font.interface {
            return Cow::Borrowed(&self.emoji_interface);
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

        let owned = custom.emoji_stack_for(&monospace);
        assert!(matches!(owned, Cow::Owned(_)));
        assert_eq!(owned.as_ref(), &[emoji.clone(), mono, sans]);

        let emoji_font = Font::from_description("emoji 11");
        let already_emoji = custom.emoji_stack_for(&emoji_font);
        assert!(matches!(already_emoji, Cow::Borrowed(_)));
        assert_eq!(already_emoji.first(), Some(&emoji));
    }
}

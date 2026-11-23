//! The accent color: one of the named accents, or one taken from the
//! wallpaper. Colors are 0xRRGGBB.
//!
//! The appearance settings name one of the named accents, or take it from
//! the wallpaper, whose colors the shell keeps in a state file.

#[cfg(feature = "config")]
mod settings;

#[cfg(feature = "config")]
pub use settings::{name_of, of};

/// An accent offered to choose from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    pub name: &'static str,
    pub color: u32,
}

const fn preset(name: &'static str, color: u32) -> Preset {
    Preset { name, color }
}

/// The named accents, in the order the settings list them, the default
/// first.
pub const NAMED: [Preset; 8] = [
    preset("teal", 0x0f8b8d),
    preset("blue", 0x2f6fed),
    preset("violet", 0x7856d8),
    preset("pink", 0xd6406b),
    preset("orange", 0xe0552b),
    preset("amber", 0xc27c0e),
    preset("green", 0x4a8f3c),
    preset("slate", 0x5f6b7a),
];

/// The accents other toolkits know by name, as the desktop's
/// `accent-color` key holds them, gray last.
pub const KNOWN: [Preset; 9] = [
    preset("blue", 0x3584e4),
    preset("teal", 0x2190a4),
    preset("green", 0x3a944a),
    preset("yellow", 0xc88800),
    preset("orange", 0xed5b00),
    preset("red", 0xe62d42),
    preset("pink", 0xd56199),
    preset("purple", 0x9141ac),
    preset("slate", 0x6f8396),
];

/// The named accent of that name; the default for a name there is none of.
pub fn named(name: &str) -> u32 {
    NAMED
        .iter()
        .find(|preset| preset.name == name)
        .unwrap_or(&NAMED[0])
        .color
}

/// The accent there is: the wallpaper's for the style while it is followed
/// and has one, the named accent of that name otherwise.
pub fn resolve(from_wallpaper: bool, name: &str, wallpaper: (&str, &str), dark: bool) -> u32 {
    from_wallpaper
        .then(|| parse(if dark { wallpaper.1 } else { wallpaper.0 }))
        .flatten()
        .unwrap_or_else(|| named(name))
}

/// Index into [`NAMED`] of the accent closest in hue, slate for a
/// color close to gray.
pub fn nearest_named(color: u32) -> usize {
    nearest(&NAMED, color)
}

/// The name of the accent in [`KNOWN`] closest in hue.
pub fn nearest_known(color: u32) -> &'static str {
    KNOWN[nearest(&KNOWN, color)].name
}

/// The name other toolkits are told for the named accent of that name: the
/// same where they know it, else the one they know in its place.
pub fn told(name: &str) -> &'static str {
    match name {
        "violet" => "purple",
        "amber" => "yellow",
        _ => KNOWN
            .iter()
            .find(|preset| preset.name == name)
            .map_or_else(|| nearest_known(named(name)), |preset| preset.name),
    }
}

fn nearest(presets: &[Preset], color: u32) -> usize {
    let (_, chroma, hue) = Oklab::of(color).lch();
    let slate = presets.len() - 1;
    if chroma < 0.04 {
        return slate;
    }
    presets[..slate]
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            let distance = |preset: &Preset| hue_distance(hue, Oklab::of(preset.color).lch().2);
            distance(a).total_cmp(&distance(b))
        })
        .map_or(0, |(index, _)| index)
}

/// `#rrggbb` as a color.
pub fn parse(text: &str) -> Option<u32> {
    let hex = text.strip_prefix('#').filter(|hex| hex.len() == 6)?;
    u32::from_str_radix(hex, 16).ok()
}

pub fn hex(color: u32) -> String {
    format!("#{:06x}", color & 0xffffff)
}

/// As 0..1 RGBA.
pub fn rgba(color: u32) -> [f32; 4] {
    let [red, green, blue] = channels(color);
    [red, green, blue, 1.0]
}

/// The text on the accent: white, unless the accent is too light for it.
pub fn foreground(color: u32) -> &'static str {
    if white_reads_on(color) {
        "#ffffff"
    } else {
        "rgba(0, 0, 0, 0.8)"
    }
}

/// [`foreground`] as 0..1 RGBA.
pub fn foreground_rgba(color: u32) -> [f32; 4] {
    if white_reads_on(color) {
        [1.0; 4]
    } else {
        [0.0, 0.0, 0.0, 0.8]
    }
}

fn white_reads_on(color: u32) -> bool {
    1.05 / (luminance(channels(color)) + 0.05) >= 3.0
}

/// How light `color` is in Oklab, from 0 to 1.
pub fn lightness(color: u32) -> f32 {
    Oklab::of(color).l
}

/// `color` at `lightness` in Oklab with its hue: its chroma kept and the
/// channels sRGB cannot show clipped, unless clipping moves the lightness
/// as well, when it has as much of its chroma as sRGB holds there.
pub fn at_lightness(color: u32, lightness: f32) -> u32 {
    let lab = Oklab::of(color);
    let clipped = Oklab {
        l: lightness,
        ..lab
    }
    .color();
    if (Oklab::of(clipped).l - lightness).abs() <= 0.01 {
        return clipped;
    }
    let (_, chroma, hue) = lab.lch();
    Oklab::in_gamut(lightness, chroma, hue)
}

/// A gray of `lightness` in Oklab carrying `color`'s hue at `chroma`, so
/// that the surfaces about an accent lean its way.
pub fn grey(color: u32, lightness: f32, chroma: f32) -> u32 {
    let (_, _, hue) = Oklab::of(color).lch();
    Oklab::in_gamut(lightness, chroma, hue)
}

/// The tones a full-color icon is drawn in, of one hue: a body's back
/// and front, a lighter part, a page, a page's fold, a pale emblem and
/// the ink drawn on a page. None is near white or near black, so one
/// drawing holds on light and dark backgrounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconTones {
    pub deep: u32,
    pub base: u32,
    pub light: u32,
    pub page: u32,
    pub fold: u32,
    pub pale: u32,
    pub ink: u32,
}

/// The icon tones of `color`'s hue, each at its lightness in Oklab with a
/// share of `color`'s chroma.
pub fn icon_tones(color: u32) -> IconTones {
    let (_, chroma, hue) = Oklab::of(color).lch();
    let tone = |lightness: f32, share: f32| Oklab::in_gamut(lightness, chroma * share, hue);
    IconTones {
        deep: tone(0.50, 0.9),
        base: tone(0.63, 1.0),
        light: tone(0.79, 0.55),
        page: tone(0.86, 0.38),
        fold: tone(0.74, 0.55),
        pale: tone(0.95, 0.18),
        ink: tone(0.44, 1.0),
    }
}

/// `color` darkened in Oklab as little as white text on it needs to read
/// at `contrast` to 1; `color` itself where it already does.
pub fn under_white(color: u32, contrast: f32) -> u32 {
    let reads = |color: u32| 1.05 / (luminance(channels(color)) + 0.05) >= contrast;
    if reads(color) {
        return color;
    }
    let lightness = Oklab::of(color).l;
    (1..=500)
        .map(|step| at_lightness(color, lightness - step as f32 * 0.002))
        .find(|&darker| reads(darker))
        .unwrap_or(0)
}

/// An accent for the dark style or the light one from a picture's pixels,
/// `width` of them to a row: the hue most of its colourful pixels share, as
/// colourful as the accents offered and as light as sets it apart from
/// every part of the picture, which is what shows through glass around it,
/// with text on it readable. None for a picture with next to no color.
pub fn from_pixels(pixels: &[[u8; 3]], width: usize, dark: bool) -> Option<u32> {
    const BINS: usize = 24;
    let mut bins = [(0.0_f32, 0.0_f32, 0.0_f32); BINS];
    for &[red, green, blue] in pixels {
        let lab = Oklab::of(u32::from_be_bytes([0, red, green, blue]));
        let (_, chroma, hue) = lab.lch();
        if chroma < 0.05 {
            continue;
        }
        let bin = ((hue / std::f32::consts::TAU * BINS as f32) as usize).min(BINS - 1);
        let (weight, a, b) = &mut bins[bin];
        *weight += chroma;
        *a += lab.a * chroma;
        *b += lab.b * chroma;
    }
    let (weight, a, b) = bins
        .into_iter()
        .max_by(|first, second| first.0.total_cmp(&second.0))?;
    if weight < 1.0 {
        return None;
    }
    let (a, b) = (a / weight, b / weight);
    let chroma = a.hypot(b).clamp(0.1, 0.2);
    let hue = b.atan2(a);
    let parts = parts(pixels, width);
    let apart = |color: u32| {
        let lab = Oklab::of(color);
        parts
            .iter()
            .map(|part| part.distance(lab))
            .fold(f32::MAX, f32::min)
    };
    let readable: Vec<u32> = (40..=80)
        .step_by(2)
        .map(|lightness| Oklab::in_gamut(lightness as f32 / 100.0, chroma, hue))
        .filter(|&color| text_contrast(color) >= 4.5)
        .collect();
    // Light on the dark style's surfaces and dark on the light style's, as
    // near that as is far enough apart, or failing that the furthest apart.
    let preferred = if dark { 0.8 } else { 0.5 };
    readable
        .iter()
        .copied()
        .filter(|&color| apart(color) >= 0.2)
        .min_by(|&first, &second| {
            let off = |color: u32| (Oklab::of(color).l - preferred).abs();
            off(first).total_cmp(&off(second))
        })
        .or_else(|| {
            readable
                .into_iter()
                .max_by(|&first, &second| apart(first).total_cmp(&apart(second)))
        })
}

fn parts(pixels: &[[u8; 3]], width: usize) -> Vec<Oklab> {
    const SIDE: usize = 4;
    let width = width.max(1);
    let height = pixels.len() / width;
    let mut sums = [[0.0_f32; 4]; SIDE * SIDE];
    for (at, pixel) in pixels.iter().enumerate() {
        let (row, column) = (at / width, at % width);
        let part = &mut sums[(row * SIDE / height.max(1)).min(SIDE - 1) * SIDE
            + (column * SIDE / width).min(SIDE - 1)];
        for (sum, channel) in part.iter_mut().zip(pixel) {
            *sum += f32::from(*channel) / 255.0;
        }
        part[3] += 1.0;
    }
    sums.into_iter()
        .filter(|sum| sum[3] > 0.0)
        .map(|[red, green, blue, count]| {
            let channel = |sum: f32| (sum / count * 255.0).round() as u8;
            Oklab::of(u32::from_be_bytes([
                0,
                channel(red),
                channel(green),
                channel(blue),
            ]))
        })
        .collect()
}

fn text_contrast(color: u32) -> f32 {
    let luminance = luminance(channels(color));
    if foreground(color) == "#ffffff" {
        1.05 / (luminance + 0.05)
    } else {
        // Black at 80% over the accent.
        (luminance + 0.05) / (luminance * 0.04 + 0.05)
    }
}

/// How much of the accent is laid over glass' tint, from
/// `glass-tint-strength`: slight at most, and still seen at the least.
pub fn glass_tint(strength: f64) -> f32 {
    (0.04 + 0.12 * strength.clamp(0.0, 1.0)) as f32
}

/// How much of the accent is mixed into plain surfaces, from
/// `surface-tint-strength`: less than glass takes, as a surface hides what
/// is behind it and shows all the tint.
pub fn surface_tint(strength: f64) -> f32 {
    (0.02 + 0.06 * strength.clamp(0.0, 1.0)) as f32
}

fn channels(color: u32) -> [f32; 3] {
    let [_, red, green, blue] = color.to_be_bytes();
    [red, green, blue].map(|channel| f32::from(channel) / 255.0)
}

fn luminance([red, green, blue]: [f32; 3]) -> f32 {
    0.2126 * to_linear(red) + 0.7152 * to_linear(green) + 0.0722 * to_linear(blue)
}

fn to_linear(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn from_linear(channel: f32) -> f32 {
    if channel <= 0.003_130_8 {
        channel * 12.92
    } else {
        1.055 * channel.powf(1.0 / 2.4) - 0.055
    }
}

fn hue_distance(first: f32, second: f32) -> f32 {
    let distance = (first - second).abs() % std::f32::consts::TAU;
    distance.min(std::f32::consts::TAU - distance)
}

#[derive(Debug, Clone, Copy)]
struct Oklab {
    l: f32,
    a: f32,
    b: f32,
}

impl Oklab {
    fn of(color: u32) -> Self {
        let [red, green, blue] = channels(color).map(to_linear);
        let l = (0.412_221_46 * red + 0.536_332_55 * green + 0.051_445_995 * blue).cbrt();
        let m = (0.211_903_5 * red + 0.680_699_5 * green + 0.107_396_96 * blue).cbrt();
        let s = (0.088_302_46 * red + 0.281_718_85 * green + 0.629_978_7 * blue).cbrt();
        Self {
            l: 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            a: 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            b: 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
        }
    }

    fn lch(self) -> (f32, f32, f32) {
        (
            self.l,
            self.a.hypot(self.b),
            self.b.atan2(self.a).rem_euclid(std::f32::consts::TAU),
        )
    }

    fn in_gamut(l: f32, chroma: f32, hue: f32) -> u32 {
        let mut chroma = chroma;
        loop {
            let lab = Self {
                l,
                a: chroma * hue.cos(),
                b: chroma * hue.sin(),
            };
            if lab
                .linear()
                .iter()
                .all(|channel| (-0.001..=1.001).contains(channel))
                || chroma < 0.01
            {
                return lab.color();
            }
            chroma *= 0.9;
        }
    }

    fn distance(self, other: Self) -> f32 {
        (self.l - other.l)
            .hypot(self.a - other.a)
            .hypot(self.b - other.b)
    }

    fn linear(self) -> [f32; 3] {
        let l = (self.l + 0.396_337_78 * self.a + 0.215_803_76 * self.b).powi(3);
        let m = (self.l - 0.105_561_346 * self.a - 0.063_854_17 * self.b).powi(3);
        let s = (self.l - 0.089_484_18 * self.a - 1.291_485_5 * self.b).powi(3);
        [
            4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
            -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
            -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
        ]
    }

    fn color(self) -> u32 {
        let [red, green, blue] = self
            .linear()
            .map(|linear| (from_linear(linear.clamp(0.0, 1.0)) * 255.0).round() as u32);
        red << 16 | green << 8 | blue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_named_accents_are_nearest_to_themselves() {
        for (index, preset) in NAMED.iter().enumerate() {
            assert_eq!(nearest_named(preset.color), index, "{}", preset.name);
        }
        assert_eq!(NAMED[nearest_named(0x808080)].name, "slate");
        assert_eq!(NAMED[nearest_named(0x3584e4)].name, "blue");
        assert_eq!(NAMED[nearest_named(0xe0664f)].name, "orange");
    }

    #[test]
    fn other_toolkits_are_told_an_accent_they_know() {
        let names: Vec<(&str, &str)> = NAMED
            .iter()
            .map(|preset| (preset.name, told(preset.name)))
            .collect();
        assert_eq!(
            names,
            [
                ("teal", "teal"),
                ("blue", "blue"),
                ("violet", "purple"),
                ("pink", "pink"),
                ("orange", "orange"),
                ("amber", "yellow"),
                ("green", "green"),
                ("slate", "slate"),
            ]
        );
        assert_eq!(nearest_known(0x808080), "slate");
        assert_eq!(nearest_known(0x7856d8), "purple");
        assert_eq!(told("unknown"), "teal");
    }

    #[test]
    fn white_text_reads_on_the_named_accents() {
        for preset in &NAMED {
            assert_eq!(foreground(preset.color), "#ffffff", "{}", preset.name);
        }
        assert_eq!(foreground(0xffee00), "rgba(0, 0, 0, 0.8)");
    }

    fn near(first: u32, second: u32) -> bool {
        first
            .to_be_bytes()
            .iter()
            .zip(second.to_be_bytes())
            .all(|(first, second)| first.abs_diff(second) <= 2)
    }

    #[test]
    fn greys_lean_towards_the_accent_s_hue() {
        let teal = named("teal");
        assert!(near(grey(teal, 0.976, 0.0042), 0xf4f8f8));
        assert!(near(grey(teal, 0.204, 0.0076), 0x131818));
        let (_, _, slate) = Oklab::of(grey(named("slate"), 0.5, 0.02)).lch();
        let (_, _, wanted) = Oklab::of(named("slate")).lch();
        assert!(hue_distance(slate, wanted) < 0.05);
    }

    #[test]
    fn an_icon_s_tones_keep_its_hue_from_deep_to_pale() {
        let teal = named("teal");
        let tones = icon_tones(teal);
        let order = [
            tones.ink,
            tones.deep,
            tones.base,
            tones.fold,
            tones.light,
            tones.page,
            tones.pale,
        ];
        let lightness: Vec<f32> = order.iter().map(|&tone| Oklab::of(tone).l).collect();
        assert!(lightness.is_sorted(), "{lightness:?}");
        let (_, _, wanted) = Oklab::of(teal).lch();
        for tone in [tones.deep, tones.base, tones.page] {
            let (_, _, hue) = Oklab::of(tone).lch();
            assert!(hue_distance(hue, wanted) < 0.05, "{tone:06x}");
        }
        assert!(Oklab::of(tones.pale).l < 0.97 && Oklab::of(tones.ink).l > 0.3);
    }

    #[test]
    fn a_fill_under_white_text_is_darkened_only_as_far_as_it_reads() {
        let teal = under_white(named("teal"), 4.5);
        assert!(near(teal, 0x008486), "{teal:06x}");
        assert!(1.05 / (luminance(channels(teal)) + 0.05) >= 4.5);
        assert_eq!(under_white(0x123456, 4.5), 0x123456);
        for preset in &NAMED {
            let fill = under_white(preset.color, 4.5);
            assert!(
                1.05 / (luminance(channels(fill)) + 0.05) >= 4.5,
                "{}",
                preset.name
            );
        }
    }

    #[test]
    fn a_colour_set_lighter_or_darker_keeps_its_hue() {
        let teal = named("teal");
        assert!(near(at_lightness(teal, 0.85), 0x7be1e3));
        assert!((lightness(at_lightness(teal, 0.45)) - 0.45).abs() < 0.01);
        let (_, _, red) = Oklab::of(at_lightness(0xd6362f, 0.5)).lch();
        assert!(hue_distance(red, Oklab::of(0xd6362f).lch().2) < 0.05);
    }

    #[test]
    fn resolving_falls_back_on_the_named_accent() {
        let wallpaper = ("#112233", "#445566");
        assert_eq!(resolve(false, "blue", wallpaper, false), 0x2f6fed);
        assert_eq!(resolve(true, "blue", wallpaper, false), 0x112233);
        assert_eq!(resolve(true, "blue", wallpaper, true), 0x445566);
        assert_eq!(resolve(true, "pink", ("", ""), true), 0xd6406b);
        assert_eq!(resolve(true, "unknown", ("#nope", "#nope"), true), 0x0f8b8d);
    }

    #[test]
    fn oklab_goes_there_and_back() {
        for preset in &NAMED {
            assert_eq!(
                Oklab::of(preset.color).color(),
                preset.color,
                "{}",
                preset.name
            );
        }
    }

    #[test]
    fn a_picture_s_accent_is_its_main_hue_set_apart_from_it() {
        let (green, red, grey) = ([30, 160, 40], [200, 30, 30], [128, 128, 128]);
        let mut pixels = vec![green; 400];
        pixels.extend([red; 100]);
        pixels.extend([grey; 1100]);
        for dark in [false, true] {
            let accent = from_pixels(&pixels, 40, dark).unwrap();
            assert_eq!(NAMED[nearest_named(accent)].name, "green");
            assert!(text_contrast(accent) >= 4.5);
            for [red, green, blue] in [green, red, grey] {
                let part = Oklab::of(u32::from_be_bytes([0, red, green, blue]));
                assert!(Oklab::of(accent).distance(part) >= 0.2);
            }
            assert_eq!(from_pixels(&[grey; 1000], 40, dark), None);
            assert_eq!(from_pixels(&[[250, 250, 252]; 1000], 40, dark), None);
        }
    }

    #[test]
    fn a_picture_s_accent_is_darker_for_the_light_style() {
        let blue = vec![[15, 20, 70]; 1600];
        let lightness = |dark| Oklab::of(from_pixels(&blue, 40, dark).unwrap()).l;
        assert!(lightness(false) + 0.2 < lightness(true));
    }
}

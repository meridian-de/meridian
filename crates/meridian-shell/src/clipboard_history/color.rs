//! Text that is one color and nothing else: hex, or the rgb, hsl, hsv,
//! oklch or cmyk function, as CSS and the color picker write them. Color
//! names are left out, being words more often than colors.

use gtk::gdk;

/// The color `text` is, if it is one.
pub fn parse(text: &str) -> Option<gdk::RGBA> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        return from_hex(hex);
    }
    let (name, inside) = text.strip_suffix(')')?.split_once('(')?;
    let parts: Vec<&str> = inside
        .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .collect();
    let name = name.trim().to_ascii_lowercase();
    let (parts, alpha) = match (name.as_str(), parts.len()) {
        ("cmyk", 4) => (parts.as_slice(), None),
        ("cmyk", _) => return None,
        (_, 3) => (parts.as_slice(), None),
        (_, 4) => (&parts[..3], Some(fraction(parts[3], 1.0)?)),
        _ => return None,
    };
    let [red, green, blue] = match name.as_str() {
        "rgb" | "rgba" => [
            fraction(parts[0], 255.0)?,
            fraction(parts[1], 255.0)?,
            fraction(parts[2], 255.0)?,
        ],
        "hsl" | "hsla" => from_hsl(
            degrees(parts[0])?,
            fraction(parts[1], 100.0)?,
            fraction(parts[2], 100.0)?,
        ),
        "hsv" => from_hsv(
            degrees(parts[0])?,
            fraction(parts[1], 100.0)?,
            fraction(parts[2], 100.0)?,
        ),
        "oklch" => from_oklch(
            fraction(parts[0], 1.0)?,
            number(parts[1])?,
            degrees(parts[2])?,
        ),
        "cmyk" => {
            let ink = |part| fraction(part, 100.0);
            let black = ink(parts[3])?;
            [
                (1.0 - ink(parts[0])?) * (1.0 - black),
                (1.0 - ink(parts[1])?) * (1.0 - black),
                (1.0 - ink(parts[2])?) * (1.0 - black),
            ]
        }
        _ => return None,
    };
    let unit = |part: f64| part.clamp(0.0, 1.0) as f32;
    Some(gdk::RGBA::new(
        unit(red),
        unit(green),
        unit(blue),
        unit(alpha.unwrap_or(1.0)),
    ))
}

fn from_hex(hex: &str) -> Option<gdk::RGBA> {
    if !hex.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let digits: Vec<f32> = match hex.len() {
        3 | 4 => hex
            .chars()
            .map(|digit| digit.to_digit(16).map(|digit| digit as f32 * 17.0))
            .collect::<Option<_>>()?,
        6 | 8 => (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).ok().map(f32::from))
            .collect::<Option<_>>()?,
        _ => return None,
    };
    let alpha = digits.get(3).copied().unwrap_or(255.0);
    Some(gdk::RGBA::new(
        digits[0] / 255.0,
        digits[1] / 255.0,
        digits[2] / 255.0,
        alpha / 255.0,
    ))
}

fn number(part: &str) -> Option<f64> {
    part.parse().ok().filter(|number: &f64| number.is_finite())
}

fn fraction(part: &str, whole: f64) -> Option<f64> {
    match part.strip_suffix('%') {
        Some(percent) => Some(number(percent)? / 100.0),
        None => Some(number(part)? / whole),
    }
}

fn degrees(part: &str) -> Option<f64> {
    number(part.strip_suffix("deg").unwrap_or(part)).map(|hue| hue.rem_euclid(360.0))
}

fn from_hue(hue: f64, chroma: f64, max: f64) -> [f64; 3] {
    let sixth = hue / 60.0;
    let middle = chroma * (1.0 - (sixth.rem_euclid(2.0) - 1.0).abs());
    let [red, green, blue] = match sixth as u8 {
        0 => [chroma, middle, 0.0],
        1 => [middle, chroma, 0.0],
        2 => [0.0, chroma, middle],
        3 => [0.0, middle, chroma],
        4 => [middle, 0.0, chroma],
        _ => [chroma, 0.0, middle],
    };
    let min = max - chroma;
    [red + min, green + min, blue + min]
}

fn from_hsl(hue: f64, saturation: f64, lightness: f64) -> [f64; 3] {
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    from_hue(hue, chroma, lightness + chroma / 2.0)
}

fn from_hsv(hue: f64, saturation: f64, value: f64) -> [f64; 3] {
    from_hue(hue, value * saturation, value)
}

fn from_oklch(lightness: f64, chroma: f64, hue: f64) -> [f64; 3] {
    let (a, b) = (
        chroma * hue.to_radians().cos(),
        chroma * hue.to_radians().sin(),
    );
    let long = (lightness + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let medium = (lightness - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let short = (lightness - 0.089_484_177_5 * a - 1.291_485_548 * b).powi(3);
    [
        4.076_741_662_1 * long - 3.307_711_591_3 * medium + 0.230_969_929_2 * short,
        -1.268_438_004_6 * long + 2.609_757_401_1 * medium - 0.341_319_396_5 * short,
        -0.004_196_086_3 * long - 0.703_418_614_7 * medium + 1.707_614_701 * short,
    ]
    .map(|linear| {
        if linear <= 0.003_130_8 {
            linear * 12.92
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(text: &str) -> Option<[u8; 4]> {
        parse(text).map(|color| {
            [color.red(), color.green(), color.blue(), color.alpha()]
                .map(|part| (part * 255.0).round() as u8)
        })
    }

    #[test]
    fn a_blue_is_read_in_every_notation_the_picker_writes() {
        let blue = Some([0x35, 0x84, 0xe4, 0xff]);
        assert_eq!(bytes("#3584e4"), blue);
        assert_eq!(bytes("rgb(53, 132, 228)"), blue);
        assert_eq!(bytes("oklch(61.4% 0.164 255.3)"), blue);
        // Rounded to whole percents and degrees, which come back a step off.
        for close in [
            "hsl(213, 76%, 55%)",
            "hsv(213, 77%, 89%)",
            "cmyk(77%, 42%, 0%, 11%)",
        ] {
            let [red, green, blue, _] = bytes(close).unwrap();
            assert!(
                red.abs_diff(0x35) <= 2 && green.abs_diff(0x84) <= 2 && blue.abs_diff(0xe4) <= 2,
                "{close} read as {red}, {green}, {blue}"
            );
        }
    }

    #[test]
    fn css_forms_and_alpha_are_read() {
        assert_eq!(bytes("  #fff\n"), Some([255, 255, 255, 255]));
        assert_eq!(bytes("#ff000080"), Some([255, 0, 0, 0x80]));
        assert_eq!(bytes("rgb(255 0 0 / 50%)"), Some([255, 0, 0, 128]));
        assert_eq!(bytes("rgba(0, 0, 255, 0.5)"), Some([0, 0, 255, 128]));
        assert_eq!(bytes("hsl(120deg 100% 25%)"), Some([0, 128, 0, 255]));
        assert_eq!(bytes("RGB(100%, 0%, 0%)"), Some([255, 0, 0, 255]));
    }

    #[test]
    fn text_that_is_not_only_a_colour_is_none() {
        for text in [
            "red",
            "#12345",
            "#ggg",
            "#fff and more",
            "rgb(1, 2)",
            "rgb(a, b, c)",
            "color: rgb(1, 2, 3)",
            "cmyk(1%, 2%, 3%)",
            "f(1, 2, 3)",
            "",
        ] {
            assert_eq!(bytes(text), None, "{text}");
        }
    }
}

//! A picked color written out in the notations people paste it as.

/// `rgb` in each notation, by the name `meridian color --format` takes.
pub fn written(rgb: [u8; 3]) -> [(&'static str, String); 6] {
    let [red, green, blue] = rgb;
    let (hue, saturation, lightness) = hsl(rgb);
    let hsv = hsv(rgb);
    let (ok_lightness, chroma, ok_hue) = oklch(rgb);
    let [cyan, magenta, yellow, black] = cmyk(rgb);
    let percent = |part: f64| (part * 100.0).round();
    [
        ("hex", format!("#{red:02x}{green:02x}{blue:02x}")),
        ("rgb", format!("rgb({red}, {green}, {blue})")),
        (
            "hsl",
            format!(
                "hsl({}, {}%, {}%)",
                hue.round(),
                percent(saturation),
                percent(lightness)
            ),
        ),
        (
            "hsv",
            format!(
                "hsv({}, {}%, {}%)",
                hue.round(),
                percent(hsv.1),
                percent(hsv.2)
            ),
        ),
        (
            "oklch",
            format!(
                "oklch({:.1}% {chroma:.3} {ok_hue:.1})",
                ok_lightness * 100.0
            ),
        ),
        (
            "cmyk",
            format!(
                "cmyk({}%, {}%, {}%, {}%)",
                percent(cyan),
                percent(magenta),
                percent(yellow),
                percent(black)
            ),
        ),
    ]
}

fn unit(rgb: [u8; 3]) -> [f64; 3] {
    rgb.map(|part| f64::from(part) / 255.0)
}

fn hue(rgb: [u8; 3]) -> (f64, f64, f64) {
    let [red, green, blue] = rgb;
    let (max, min) = (red.max(green).max(blue), red.min(green).min(blue));
    let [r, g, b] = unit(rgb);
    let spread = f64::from(max - min) / 255.0;
    let sixths = if max == min {
        0.0
    } else if max == red {
        ((g - b) / spread).rem_euclid(6.0)
    } else if max == green {
        (b - r) / spread + 2.0
    } else {
        (r - g) / spread + 4.0
    };
    (
        sixths * 60.0,
        f64::from(max) / 255.0,
        f64::from(min) / 255.0,
    )
}

fn hsl(rgb: [u8; 3]) -> (f64, f64, f64) {
    let (hue, max, min) = hue(rgb);
    let lightness = f64::midpoint(max, min);
    let saturation = if max - min == 0.0 {
        0.0
    } else {
        (max - min) / (1.0 - (2.0 * lightness - 1.0).abs())
    };
    (hue, saturation, lightness)
}

fn hsv(rgb: [u8; 3]) -> (f64, f64, f64) {
    let (hue, max, min) = hue(rgb);
    let saturation = if max == 0.0 { 0.0 } else { (max - min) / max };
    (hue, saturation, max)
}

fn oklch(rgb: [u8; 3]) -> (f64, f64, f64) {
    let [red, green, blue] = unit(rgb).map(|part| {
        if part <= 0.040_45 {
            part / 12.92
        } else {
            ((part + 0.055) / 1.055).powf(2.4)
        }
    });
    let long = (0.412_221_470_8 * red + 0.536_332_536_3 * green + 0.051_445_992_9 * blue).cbrt();
    let medium = (0.211_903_498_2 * red + 0.680_699_545_1 * green + 0.107_396_956_6 * blue).cbrt();
    let short = (0.088_302_461_9 * red + 0.281_718_837_6 * green + 0.629_978_700_5 * blue).cbrt();
    let lightness = 0.210_454_255_3 * long + 0.793_617_785 * medium - 0.004_072_046_8 * short;
    let a = 1.977_998_495_1 * long - 2.428_592_205 * medium + 0.450_593_709_9 * short;
    let b = 0.025_904_037_1 * long + 0.782_771_766_2 * medium - 0.808_675_766 * short;
    let chroma = a.hypot(b);
    let hue = if chroma < 0.000_5 {
        0.0
    } else {
        b.atan2(a).to_degrees().rem_euclid(360.0)
    };
    (lightness, chroma, hue)
}

fn cmyk(rgb: [u8; 3]) -> [f64; 4] {
    let [red, green, blue] = unit(rgb);
    let black = 1.0 - red.max(green).max(blue);
    if black >= 1.0 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let ink = |part: f64| (1.0 - part - black) / (1.0 - black);
    [ink(red), ink(green), ink(blue), black]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written_as(rgb: [u8; 3]) -> Vec<String> {
        written(rgb).into_iter().map(|(_, text)| text).collect()
    }

    #[test]
    fn a_blue_is_written_in_every_notation() {
        assert_eq!(
            written_as([0x35, 0x84, 0xe4]),
            [
                "#3584e4",
                "rgb(53, 132, 228)",
                "hsl(213, 76%, 55%)",
                "hsv(213, 77%, 89%)",
                "oklch(61.4% 0.164 255.3)",
                "cmyk(77%, 42%, 0%, 11%)",
            ]
        );
    }

    #[test]
    fn red_has_hue_zero_and_greys_have_no_hue_to_speak_of() {
        assert_eq!(
            written_as([255, 0, 0]),
            [
                "#ff0000",
                "rgb(255, 0, 0)",
                "hsl(0, 100%, 50%)",
                "hsv(0, 100%, 100%)",
                "oklch(62.8% 0.258 29.2)",
                "cmyk(0%, 100%, 100%, 0%)",
            ]
        );
        assert_eq!(
            written_as([255, 255, 255])[2..],
            [
                "hsl(0, 0%, 100%)",
                "hsv(0, 0%, 100%)",
                "oklch(100.0% 0.000 0.0)",
                "cmyk(0%, 0%, 0%, 0%)",
            ]
        );
        assert_eq!(
            written_as([0, 0, 0])[2..],
            [
                "hsl(0, 0%, 0%)",
                "hsv(0, 0%, 0%)",
                "oklch(0.0% 0.000 0.0)",
                "cmyk(0%, 0%, 0%, 100%)",
            ]
        );
    }
}

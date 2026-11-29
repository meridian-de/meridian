//! A picked color written out in the notations people paste it as.

/// `rgb` in each notation, by the name `meridian color --format` takes.
pub fn written(rgb: [u8; 3]) -> [(&'static str, String); 6] {
    let [red, green, blue] = rgb;
    let channels = unit(rgb);
    let (hue, saturation, lightness) = meridian_accent::srgb_to_hsl(channels);
    let hsv = meridian_accent::srgb_to_hsv(channels);
    let (ok_lightness, chroma, ok_hue) = meridian_accent::srgb_to_oklch(channels);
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

    #[test]
    fn colours_across_every_hue_sector_write_consistently() {
        assert_eq!(
            written_as([0x0f, 0x8b, 0x8d])[2..5],
            [
                "hsl(181, 81%, 31%)",
                "hsv(181, 89%, 55%)",
                "oklch(57.9% 0.096 196.7)",
            ]
        );
        assert_eq!(
            written_as([0xe0, 0x55, 0x2b])[2..5],
            [
                "hsl(14, 74%, 52%)",
                "hsv(14, 81%, 88%)",
                "oklch(62.8% 0.182 36.8)",
            ]
        );
        assert_eq!(
            written_as([0x4a, 0x8f, 0x3c])[2..5],
            [
                "hsl(110, 41%, 40%)",
                "hsv(110, 58%, 56%)",
                "oklch(58.5% 0.137 140.4)",
            ]
        );
        assert_eq!(
            written_as([0xd6, 0x40, 0x6b])[2..5],
            [
                "hsl(343, 65%, 55%)",
                "hsv(343, 70%, 84%)",
                "oklch(59.9% 0.188 7.7)",
            ]
        );
        assert_eq!(
            written_as([0x80, 0x80, 0x80])[2..5],
            [
                "hsl(0, 0%, 50%)",
                "hsv(0, 0%, 50%)",
                "oklch(60.0% 0.000 0.0)",
            ]
        );
    }
}

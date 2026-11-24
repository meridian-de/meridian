//! Numbers, paths and elements as the theme's SVGs write them.

use std::fmt::Write as _;

/// Formats `value` in shortest round-trip form (for example `3` for `3.0`).
pub fn num(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() { "-0" } else { "0" }.to_owned();
    }
    format!("{value}")
}

/// Formats `value` with a decimal point even for whole numbers (for example `28.0`).
pub fn float(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.1}")
    } else {
        num(value)
    }
}

/// `value` to six significant digits, trailing zeros dropped.
pub fn g(value: f64) -> String {
    significant(value, 6)
}

/// `value` to `digits` significant digits, trailing zeros dropped.
pub fn significant(value: f64, digits: i32) -> String {
    if value == 0.0 {
        return num(value);
    }
    let scientific = format!(
        "{value:.*e}",
        usize::try_from(digits - 1).expect("a digit or more")
    );
    let exponent: i32 = scientific
        .rsplit_once('e')
        .and_then(|(_, exponent)| exponent.parse().ok())
        .expect("a number in scientific notation has an exponent");
    assert!(
        (-4..digits).contains(&exponent),
        "{value} is out of the range icons are drawn in"
    );
    let decimals = usize::try_from(digits - 1 - exponent).expect("at most a few decimals");
    let fixed = format!("{value:.decimals$}");
    if fixed.contains('.') {
        fixed.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        fixed
    }
}

/// `value` rounded to hundredths, as briefly as it reads.
pub fn f2(value: f64) -> String {
    let rounded: f64 = format!("{value:.2}")
        .parse()
        .expect("a formatted number reads back");
    g(rounded)
}

fn arc(cx: f64, cy: f64, r: f64, start: f64) -> Vec<String> {
    (0..10)
        .map(|step| {
            let angle = (start + f64::from(step) * 10.0).to_radians();
            let (sin, cos) = angle.sin_cos();
            let x = cos.abs().powf(2.0 / 3.0).copysign(cos);
            let y = sin.abs().powf(2.0 / 3.0).copysign(sin);
            format!("{} {}", f2(cx + x * r), f2(cy + y * r))
        })
        .collect()
}

/// A rectangle with continuous corners of radius `r`.
pub fn rr(x: f64, y: f64, w: f64, h: f64, r: f64) -> String {
    folded(x, y, w, h, r, 0.0)
}

/// A rectangle with continuous corners, its top right cut `fold` deep for
/// a page's fold.
pub fn folded(x: f64, y: f64, w: f64, h: f64, r: f64, fold: f64) -> String {
    let r = r.min(w / 2.0).min(h / 2.0);
    let mut points = if fold == 0.0 {
        arc(x + w - r, y + r, r, 270.0)
    } else {
        vec![
            format!("{} {}", f2(x + w - fold), f2(y)),
            format!("{} {}", f2(x + w), f2(y + fold)),
        ]
    };
    points.extend(arc(x + w - r, y + h - r, r, 0.0));
    points.extend(arc(x + r, y + h - r, r, 90.0));
    points.extend(arc(x + r, y + r, r, 180.0));
    format!("M{}Z", points.join("L"))
}

/// A plain rectangle, as a path.
pub fn rect(x: f64, y: f64, w: f64, h: f64) -> String {
    format!("M{} {}h{}v{}h{}z", num(x), num(y), num(w), num(h), num(-w))
}

/// A rectangle with continuous corners of `r`, or a plain one for none.
pub fn rounded(x: f64, y: f64, w: f64, h: f64, r: f64) -> String {
    if r > 0.0 {
        rr(x, y, w, h, r)
    } else {
        rect(x, y, w, h)
    }
}

/// A circle as two arcs.
pub fn circ(cx: f64, cy: f64, r: f64) -> String {
    format!(
        "M{} {}a{r} {r} 0 1 0 {} 0a{r} {r} 0 1 0 {} 0Z",
        f2(cx - r),
        f2(cy),
        f2(2.0 * r),
        f2(-2.0 * r),
        r = f2(r)
    )
}

const CORNER: f64 = 0.783_201_4;

/// A rectangle with continuous top corners and a flat bottom.
pub fn rr_top(x: f64, y: f64, w: f64, h: f64, r: f64) -> String {
    let r = r.min(w / 2.0).min(h);
    let k = CORNER * r;
    let (x1, y1) = (x + w, y + h);
    format!(
        "M{} {}H{}C{} {} {} {} {} {}V{}H{}V{}C{} {} {} {} {} {}Z",
        g(x + r),
        g(y),
        g(x1 - r),
        g(x1 - r + k),
        g(y),
        g(x1),
        g(y + r - k),
        g(x1),
        g(y + r),
        g(y1),
        g(x),
        g(y + r),
        g(x),
        g(y + r - k),
        g(x + r - k),
        g(y),
        g(x + r),
        g(y)
    )
}

/// A rectangle with gentle top corners `rt` and continuous bottom corners
/// `rb`.
pub fn rr_bottom(x: f64, y: f64, w: f64, h: f64, rt: f64, rb: f64) -> String {
    let rb = rb.min(w / 2.0).min(h);
    let rt = rt.min(w / 2.0).min(h - rb);
    let kb = CORNER * rb;
    let (x1, y1) = (x + w, y + h);
    let mut d = String::new();
    if rt > 0.0 {
        let kt = CORNER * rt;
        let _ = write!(
            d,
            "M{} {}H{}C{} {} {} {} {} {}",
            g(x + rt),
            g(y),
            g(x1 - rt),
            g(x1 - rt + kt),
            g(y),
            g(x1),
            g(y + rt - kt),
            g(x1),
            g(y + rt)
        );
    } else {
        let _ = write!(d, "M{} {}H{}", g(x), g(y), g(x1));
    }
    let _ = write!(
        d,
        "V{}C{} {} {} {} {} {}H{}C{} {} {} {} {} {}",
        g(y1 - rb),
        g(x1),
        g(y1 - rb + kb),
        g(x1 - rb + kb),
        g(y1),
        g(x1 - rb),
        g(y1),
        g(x + rb),
        g(x + rb - kb),
        g(y1),
        g(x),
        g(y1 - rb + kb),
        g(x),
        g(y1 - rb)
    );
    if rt > 0.0 {
        let kt = CORNER * rt;
        let _ = write!(
            d,
            "V{}C{} {} {} {} {} {}Z",
            g(y + rt),
            g(x),
            g(y + rt - kt),
            g(x + rt - kt),
            g(y),
            g(x + rt),
            g(y)
        );
    } else {
        let _ = write!(d, "V{}Z", g(y));
    }
    d
}

/// A filled path.
pub fn fill(d: &str, colour: &str) -> String {
    format!(r#"<path d="{d}" fill="{colour}"/>"#)
}

/// A filled path marked with a tone class the session recolors.
pub fn fill_class(d: &str, colour: &str, class: &str) -> String {
    format!(r#"<path class="{class}" d="{d}" fill="{colour}"/>"#)
}

/// A filled path with more attributes after its fill.
pub fn fill_with(d: &str, colour: &str, extra: &str) -> String {
    format!(r#"<path d="{d}" fill="{colour}"{extra}/>"#)
}

/// A stroked path with round joins.
pub fn line(d: &str, colour: &str, width: f64, cap: &str) -> String {
    format!(
        r#"<path d="{d}" fill="none" stroke="{colour}" stroke-width="{}" stroke-linecap="{cap}" stroke-linejoin="round"/>"#,
        num(width)
    )
}

/// `body` scaled by `k` about (`cx`, `cy`).
pub fn scaled(k: f64, cx: f64, cy: f64, body: &str) -> String {
    format!(
        r#"<g transform="translate({} {}) scale({}) translate({} {})">{body}</g>"#,
        num(cx),
        num(cy),
        num(k),
        num(-cx),
        num(-cy)
    )
}

/// A whole icon `size` units across.
pub fn svg(body: &str, size: u32) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {size} {size}">{body}</svg>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_as_the_drawings_wrote_them() {
        assert_eq!(f2(0.125), "0.12");
        assert_eq!(f2(12.345), "12.35");
        assert_eq!(f2(4.0), "4");
        assert_eq!(f2(-0.001), "-0");
        assert_eq!(g(0.783_201_4 * 5.5), "4.30761");
        assert_eq!(g(14.5), "14.5");
        assert_eq!(num(27.5), "27.5");
        assert_eq!(num(-7.0), "-7");
    }

    #[test]
    fn a_rounded_rectangle_starts_at_its_top_right_corner() {
        assert!(rr(4.0, 9.0, 24.0, 13.0, 4.5).starts_with("M23.5 9L24.9 9.05L25.7 9.18"));
        assert_eq!(
            circ(32.0, 38.0, 2.0),
            "M30 38a2 2 0 1 0 4 0a2 2 0 1 0 -4 0Z"
        );
    }
}

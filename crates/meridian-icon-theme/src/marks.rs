//! The grammar every emblem on a folder and every mark on a file type is
//! drawn in: masses solid, their details cut out `CUT` wide so the ground
//! shows through, and parts that are lines `LINE` wide with round ends.

use crate::{
    draw::f2,
    tones::{Tones, class},
};

/// How wide the parts of an emblem that are lines are, on the 64 grid.
pub const LINE: f64 = 3.0;
/// How wide a cut through an emblem is.
pub const CUT: f64 = 2.0;
/// The stroke of its own color that rounds a pointed solid's corners.
pub const ROUND: f64 = 1.5;

/// How much larger a file type's mark is drawn than a folder's emblem.
pub const MARK_SCALE: f64 = 1.25;

/// The colors an emblem is drawn in.
pub struct Ink {
    ink: String,
    ink_class: Option<&'static str>,
    ground: String,
    ground_class: Option<&'static str>,
}

fn classed(class: Option<&str>, stroke: bool) -> String {
    match (class, stroke) {
        (Some(class), false) => format!(r#" class="{class}""#),
        (Some(class), true) => format!(r#" class="{class}-stroke""#),
        (None, _) => String::new(),
    }
}

impl Ink {
    /// Pale on a folder's front, both following the accent.
    pub fn accent(tones: &Tones) -> Self {
        Self {
            ink: tones.pale.clone(),
            ink_class: Some(class::PALE),
            ground: tones.base.clone(),
            ground_class: Some(class::BASE),
        }
    }

    /// The deep ink of a file type's hue on its page.
    pub fn page(tones: &Tones) -> Self {
        Self {
            ink: tones.ink.clone(),
            ink_class: None,
            ground: tones.page.clone(),
            ground_class: None,
        }
    }

    /// A solid shape; a shape inside it is a hole.
    pub fn solid(&self, d: &str) -> String {
        format!(
            r#"<path{} d="{d}" fill="{}" fill-rule="evenodd"/>"#,
            classed(self.ink_class, false),
            self.ink
        )
    }

    /// A solid shape with its corners rounded by a stroke of its own
    /// color `width` wide.
    pub fn rounded(&self, d: &str, width: f64) -> String {
        let class = self
            .ink_class
            .map(|class| format!(r#" class="{class} {class}-stroke""#))
            .unwrap_or_default();
        format!(
            r#"<path{class} d="{d}" fill="{colour}" stroke="{colour}" stroke-width="{width}" stroke-linejoin="round" fill-rule="evenodd"/>"#,
            colour = self.ink,
            width = f2(width)
        )
    }

    /// A part that is a line, `LINE` wide with round ends.
    pub fn line(&self, d: &str) -> String {
        self.stroke(d, LINE, "round")
    }

    pub fn stroke(&self, d: &str, width: f64, cap: &str) -> String {
        format!(
            r#"<path{} d="{d}" fill="none" stroke="{}" stroke-width="{}" stroke-linecap="{cap}" stroke-linejoin="round"/>"#,
            classed(self.ink_class, true),
            self.ink,
            f2(width)
        )
    }

    pub fn dashed(&self, d: &str, width: f64, dashes: &str) -> String {
        format!(
            r#"<path{} d="{d}" fill="none" stroke="{}" stroke-width="{}" stroke-linecap="round" stroke-linejoin="round" stroke-dasharray="{dashes}"/>"#,
            classed(self.ink_class, true),
            self.ink,
            f2(width)
        )
    }

    /// A cut through a solid shape, as a shape.
    pub fn cut(&self, d: &str) -> String {
        format!(
            r#"<path{} d="{d}" fill="{}"/>"#,
            classed(self.ground_class, false),
            self.ground
        )
    }

    /// A cut through a solid shape along a line `width` wide.
    pub fn cut_line(&self, d: &str, width: f64) -> String {
        format!(
            r#"<path{} d="{d}" fill="none" stroke="{}" stroke-width="{}" stroke-linecap="round" stroke-linejoin="round"/>"#,
            classed(self.ground_class, true),
            self.ground,
            f2(width)
        )
    }
}

pub fn poly(points: &[(f64, f64)]) -> String {
    let joined: Vec<String> = points
        .iter()
        .map(|(x, y)| format!("{} {}", f2(*x), f2(*y)))
        .collect();
    format!("M{}Z", joined.join("L"))
}

pub fn on_circle(cx: f64, cy: f64, r: f64, degrees: f64) -> (f64, f64) {
    let (sin, cos) = degrees.to_radians().sin_cos();
    (cx + r * cos, cy + r * sin)
}

pub fn star(cx: f64, cy: f64, outer: f64, inner: f64) -> String {
    let points: Vec<(f64, f64)> = (0..10)
        .map(|point| {
            let r = if point % 2 == 0 { outer } else { inner };
            on_circle(cx, cy, r, -90.0 + f64::from(point) * 36.0)
        })
        .collect();
    poly(&points)
}

/// A gear of eight flat-topped teeth with a hole in its middle.
pub fn gear(cx: f64, cy: f64, outer: f64, inner: f64, hole: f64) -> String {
    const TEETH: u32 = 8;
    let quarter = 360.0 / f64::from(TEETH * 4);
    let points: Vec<(f64, f64)> = (0..TEETH * 4)
        .map(|step| {
            let r = if matches!(step % 4, 1 | 2) {
                outer
            } else {
                inner
            };
            on_circle(cx, cy, r, f64::from(step) * quarter - 90.0 + quarter / 2.0)
        })
        .collect();
    poly(&points) + &crate::draw::circ(cx, cy, hole)
}

/// An arc about (`cx`, `cy`) from `from` to `to` degrees, clockwise.
pub fn arc(cx: f64, cy: f64, r: f64, from: f64, to: f64) -> String {
    let (x0, y0) = on_circle(cx, cy, r, from);
    let (x1, y1) = on_circle(cx, cy, r, to);
    let large = u8::from(to - from > 180.0);
    format!(
        "M{} {}A{r} {r} 0 {large} 1 {} {}",
        f2(x0),
        f2(y0),
        f2(x1),
        f2(y1),
        r = f2(r)
    )
}

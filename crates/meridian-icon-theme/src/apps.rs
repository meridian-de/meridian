//! Meridian's mark and Settings' icon, installed into hicolor as any app
//! installs its own: free silhouettes, flat in two tones.

use std::{fmt::Write as _, fs, io, path::Path};

use crate::{
    draw::{circ, svg},
    tones::{Tones, graphite},
};

const FAR_ARCH: &str = "#8f9397";

fn arch(d: &str, colour: &str) -> String {
    format!(
        r#"<path d="{d}" fill="none" stroke="{colour}" stroke-width="9" stroke-linecap="butt"/>"#
    )
}

fn mark() -> String {
    let arches = arch("M32 57V31a10 10 0 0 1 20 0V57", FAR_ARCH)
        + &arch("M12 57V31a10 10 0 0 1 20 0V57", graphite::DEEP);
    format!(
        r#"<g transform="translate(32 32) scale({:.4}) translate(-32 -36.75)">{arches}</g>"#,
        44.0 / 40.5
    )
}

fn gear(cx: f64, cy: f64, outer: f64, inner: f64, teeth: u32) -> String {
    let step = 360.0 / f64::from(teeth);
    let mut d = String::new();
    for tooth in 0..teeth {
        let a = f64::from(tooth) * step;
        for (r, degrees) in [
            (inner, a - step / 2.0 + step * 0.18),
            (outer, a - step * 0.2),
            (outer, a + step * 0.2),
            (inner, a + step / 2.0 - step * 0.18),
        ] {
            let (sin, cos) = degrees.to_radians().sin_cos();
            let _ = write!(
                d,
                "{}{:.2} {:.2}",
                if d.is_empty() { "M" } else { "L" },
                cx + r * cos,
                cy + r * sin
            );
        }
    }
    d + "Z"
}

fn settings() -> String {
    let slate = Tones::of("slate");
    let hole = circ(32.0, 32.0, 8.5);
    let gear = gear(32.0, 32.0, 26.5, 20.5, 9);
    format!(
        r#"<path d="{gear}" fill="none" stroke="{base}" stroke-width="3.5" stroke-linejoin="round"/><path d="{gear}{hole}" fill="{base}" fill-rule="evenodd"/><path d="{ring}{hole}" fill="{deep}" fill-rule="evenodd"/>"#,
        base = slate.base,
        deep = slate.deep,
        ring = circ(32.0, 32.0, 15.0),
    )
}

/// Writes both into `apps`.
pub fn write(apps: &Path) -> io::Result<()> {
    fs::write(apps.join("meridian.svg"), svg(&mark(), 64))?;
    fs::write(apps.join("org.meridian.Settings.svg"), svg(&settings(), 64))
}

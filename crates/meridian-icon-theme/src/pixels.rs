//! Small drawings set pixel by pixel, so that they stay sharp at 24 and
//! 16 px: `#` a whole pixel, `+` about half of one and `-` a quarter, for
//! the edges of curves and slants.

use std::fmt::Write as _;

const LEVELS: [(char, &str); 3] = [
    ('#', ""),
    ('+', r#" fill-opacity="0.55""#),
    ('-', r#" fill-opacity="0.25""#),
];

/// `rows` of pixels in `colour`, about `middle` on whole pixels, as a group
/// marked with the tone `class` when it follows the accent.
pub fn set(rows: &[&str], middle: (f64, f64), colour: &str, class: Option<&str>) -> String {
    let height = rows.len();
    let width = rows.iter().map(|row| row.len()).max().unwrap_or(0);
    let start = |middle: f64, across: usize| {
        let across = f64::from(u32::try_from(across).expect("a small drawing"));
        (middle - across / 2.0 + 0.5).floor()
    };
    let (left, top) = (start(middle.0, width), start(middle.1, height));
    let mut paths = String::new();
    for (level, opacity) in LEVELS {
        let mut d = String::new();
        for (y, row) in rows.iter().enumerate() {
            let row: Vec<char> = row.chars().collect();
            let mut x = 0;
            while x < row.len() {
                let mut end = x;
                while end < row.len() && row[end] == row[x] {
                    end += 1;
                }
                if row[x] == level {
                    let _ = write!(
                        d,
                        "M{} {}h{}v1h-{}z",
                        left + f64::from(u32::try_from(x).expect("a small drawing")),
                        top + f64::from(u32::try_from(y).expect("a small drawing")),
                        end - x,
                        end - x
                    );
                }
                x = end;
            }
        }
        if !d.is_empty() {
            let _ = write!(paths, r#"<path d="{d}"{opacity}/>"#);
        }
    }
    let class = class
        .map(|class| format!(r#" class="{class}""#))
        .unwrap_or_default();
    format!(r#"<g{class} fill="{colour}" opacity="1">{paths}</g>"#)
}

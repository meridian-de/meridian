//! The numbers the human interface guidelines give for icons, written from
//! the widget icons' grid and stroke and from Meridian's icon theme into
//! `docs/hig/src/icon-values.txt`, which the Icons chapter includes by
//! name, and into the page listing them. The test fails while either file
//! differs from what the code holds; run it with `MERIDIAN_HIG_WRITE=1` to
//! write them again. The theme's drawings are held to the shape guides and
//! the symbolic margin given there, and its widget icon SVGs are kept in
//! sync with `drawn`.

use std::{fmt::Write as _, fs, path::Path};

use resvg::usvg::{
    self,
    tiny_skia_path::{
        LineCap, LineJoin, PathBuilder, PathSegment, PathStroker, Point, Stroke, Transform,
    },
};

use crate::drawn::{GRID, LARGE_GRID, Step, WIDGETS, WIDTH, strokes};

const PAGES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/hig/src");
const ICONS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/icons");

const MARGIN: f32 = 0.5;

const SQUARE: (f32, f32) = (52.0, 52.0);
const CIRCLE: (f32, f32) = (56.0, 56.0);
const PORTRAIT: (f32, f32) = (44.0, 56.0);
const LANDSCAPE: (f32, f32) = (56.0, 44.0);

const GUIDE_SLACK: f32 = 0.5;

#[derive(Default)]
struct Cited {
    anchored: String,
    listed: Vec<(&'static str, &'static str, String)>,
}

impl Cited {
    fn value(&mut self, name: &'static str, what: &'static str, shown: String) {
        let _ = writeln!(self.anchored, "ANCHOR: {name}\n{shown}\nANCHOR_END: {name}");
        self.listed.push((name, what, shown));
    }

    fn page(&self) -> String {
        let mut page = String::from(
            "# Values of the icons\n\n\
             Every number the Icons page gives is one of these, written from the\n\
             values the widgets' icons are drawn with and from Meridian's icon\n\
             theme, whose drawings are checked against them, so the two never\n\
             differ.\n\n\
             | Name | Value | What it is |\n| --- | --- | --- |\n",
        );
        for (name, what, shown) in &self.listed {
            let _ = writeln!(page, "| `{name}` | {shown} | {what} |");
        }
        page
    }
}

fn theme_index() -> Vec<(String, Vec<(String, String)>)> {
    let text = fs::read_to_string(Path::new(ICONS).join("Meridian/index.theme"))
        .expect("the theme's index is in data/icons/Meridian");
    let mut sections: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for line in text.lines() {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            sections.push((name.to_owned(), Vec::new()));
        } else if let (Some((_, keys)), Some((key, value))) =
            (sections.last_mut(), line.split_once('='))
        {
            keys.push((key.to_owned(), value.to_owned()));
        }
    }
    sections
}

fn key<'a>(keys: &'a [(String, String)], name: &str) -> Option<&'a str> {
    keys.iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn units(value: f32) -> String {
    format!("{value} units")
}

fn across((width, height): (f32, f32)) -> String {
    format!("{width} × {height} units")
}

fn cited() -> Cited {
    let sections = theme_index();
    let scalable = &sections
        .iter()
        .find(|(name, _)| name == "scalable/places")
        .expect("the theme has scalable places")
        .1;
    let mut fixed: Vec<u32> = sections
        .iter()
        .filter(|(_, keys)| key(keys, "Type") == Some("Fixed"))
        .filter_map(|(_, keys)| key(keys, "Size")?.parse().ok())
        .collect();
    fixed.sort_unstable();
    fixed.dedup();
    let [small, middle] = fixed[..] else {
        panic!("the theme draws icons again for two sizes, not {fixed:?}")
    };

    let mut cited = Cited::default();
    cited.value(
        "symbolic-grid",
        "The grid a symbolic icon is drawn on",
        across((GRID, GRID)),
    );
    cited.value(
        "symbolic-stroke",
        "How wide a symbolic icon's strokes are, in its grid's units",
        units(WIDTH),
    );
    cited.value(
        "symbolic-large-grid",
        "From how many pixels on the layout a symbolic icon is drawn on a grid of that side",
        format!("{LARGE_GRID} px"),
    );
    cited.value(
        "symbolic-margin",
        "How far a symbolic drawing keeps from its grid's edges",
        units(MARGIN),
    );
    cited.value(
        "colour-grid",
        "The grid a full-colour icon is drawn on",
        format!(
            "{size} × {size} units",
            size = key(scalable, "Size").expect("scalable places have a size")
        ),
    );
    cited.value(
        "colour-from",
        "The least size the large full-colour drawing is shown at",
        format!(
            "{} px",
            key(scalable, "MinSize").expect("scalable places have a least size")
        ),
    );
    cited.value(
        "small-size",
        "The smaller size full-colour icons are drawn again for",
        format!("{small} px"),
    );
    cited.value(
        "middle-size",
        "The larger size full-colour icons are drawn again for",
        format!("{middle} px"),
    );
    cited.value(
        "guide-square",
        "The box a square drawing fills",
        across(SQUARE),
    );
    cited.value(
        "guide-circle",
        "The box a round drawing fills",
        across(CIRCLE),
    );
    cited.value(
        "guide-portrait",
        "The box an upright drawing fills",
        across(PORTRAIT),
    );
    cited.value(
        "guide-landscape",
        "The box a wide drawing fills",
        across(LANDSCAPE),
    );
    cited
}

fn included(pages: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(pages).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|extension| extension == "md") {
            let text = fs::read_to_string(&path).unwrap_or_default();
            for rest in text.split("{{#include icon-values.txt:").skip(1) {
                let name: String = rest
                    .chars()
                    .take_while(|character| character.is_ascii_alphanumeric() || *character == '-')
                    .collect();
                names.push(name);
            }
        }
    }
    names
}

#[test]
fn the_guidelines_give_the_values_the_icons_use() {
    let cited = cited();
    let pages = Path::new(PAGES);
    let written = [
        (pages.join("icon-values.txt"), cited.anchored.clone()),
        (pages.join("icon-values.md"), cited.page()),
    ];
    if std::env::var_os("MERIDIAN_HIG_WRITE").is_some() {
        for (path, text) in &written {
            if fs::read_to_string(path).ok().as_ref() != Some(text) {
                fs::write(path, text).expect("the guidelines' folder is writable");
            }
        }
    }
    for (path, text) in &written {
        let kept = fs::read_to_string(path).unwrap_or_default();
        assert!(
            kept == *text,
            "{} is not what the icons use: run `MERIDIAN_HIG_WRITE=1 cargo test -p \
             meridian-icons hig` and commit it",
            path.display()
        );
    }
    let anchored: Vec<&str> = cited
        .anchored
        .lines()
        .filter_map(|line| line.strip_prefix("ANCHOR: "))
        .collect();
    for name in included(pages) {
        assert!(
            anchored.contains(&name.as_str()),
            "a chapter includes `{name}`, which icon-values.txt does not hold"
        );
    }
}

fn widget_svg(widget_strokes: &[&[Step]], stroke_width: f32) -> String {
    let style = Stroke {
        width: stroke_width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    let resolution = PathStroker::compute_resolution_scale(&Transform::from_scale(64.0, 64.0));
    let mut body = String::new();
    for steps in widget_strokes {
        let mut builder = PathBuilder::new();
        for step in *steps {
            match *step {
                Step::Move(x, y) => builder.move_to(x, y),
                Step::Line(x, y) => builder.line_to(x, y),
                Step::Quad(x1, y1, x, y) => builder.quad_to(x1, y1, x, y),
                Step::Cubic(x1, y1, x2, y2, x, y) => builder.cubic_to(x1, y1, x2, y2, x, y),
                Step::Close => builder.close(),
            }
        }
        let outline = builder
            .finish()
            .and_then(|path| path.stroke(&style, resolution))
            .expect("a widget stroke covers something");
        let mut d = String::new();
        let point = |p: Point| format!("{} {}", number(p.x), number(p.y));
        for segment in outline.segments() {
            match segment {
                PathSegment::MoveTo(to) => write!(d, "M{}", point(to)),
                PathSegment::LineTo(to) => write!(d, "L{}", point(to)),
                PathSegment::QuadTo(control, to) => {
                    write!(d, "Q{} {}", point(control), point(to))
                }
                PathSegment::CubicTo(first, second, to) => {
                    write!(d, "C{} {} {}", point(first), point(second), point(to))
                }
                PathSegment::Close => write!(d, "Z"),
            }
            .unwrap();
        }
        let _ = write!(body, "<path d=\"{d}\" fill=\"#2e3436\"/>");
    }
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\" \
         viewBox=\"0 0 16 16\">{body}</svg>\n"
    )
}

fn number(value: f32) -> String {
    let text = format!("{value:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

#[test]
fn the_theme_holds_every_widget_icon() {
    let theme = Path::new(ICONS).join("Meridian");
    let write_files = std::env::var_os("MERIDIAN_HIG_WRITE").is_some();
    let grids = [
        ("symbolic", WIDTH),
        ("symbolic-24", WIDTH * GRID / LARGE_GRID),
    ];
    let mut off = Vec::new();
    for (name, context) in WIDGETS {
        let icon_strokes = strokes(name).expect("a widget icon");
        for (grid, stroke_width) in grids {
            let expected = widget_svg(icon_strokes, stroke_width);
            let file = theme.join(grid).join(context).join(format!("{name}.svg"));
            if write_files && fs::read_to_string(&file).ok().as_ref() != Some(&expected) {
                fs::write(&file, &expected).expect("widget SVG written");
            }
            if fs::read_to_string(&file).ok().as_ref() != Some(&expected) {
                off.push(file.display().to_string());
            }
            for scale in [2, 3] {
                let scaled = theme
                    .join(format!("{grid}@{scale}"))
                    .join(context)
                    .join(format!("{name}.svg"));
                if !scaled.is_file() {
                    off.push(format!("{} (missing)", scaled.display()));
                }
            }
        }
    }
    assert!(
        off.is_empty(),
        "widget icons out of sync (run `MERIDIAN_HIG_WRITE=1 cargo test -p meridian-icons hig`):\n{}",
        off.join("\n")
    );
}

fn svgs(folder: &Path, keep: &dyn Fn(&Path) -> bool, found: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(folder).expect("a folder of icons") {
        let entry = entry.expect("an entry");
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            svgs(&path, keep, found);
        } else if kind.is_file()
            && path.extension().is_some_and(|extension| extension == "svg")
            && keep(&path)
        {
            found.push(path);
        }
    }
}

fn ink(group: &usvg::Group, into: &mut Option<usvg::Rect>) {
    for child in group.children() {
        let bounds = match child {
            usvg::Node::Group(inner) => {
                ink(inner, into);
                continue;
            }
            usvg::Node::Path(path) => path.abs_stroke_bounding_box(),
            _ => child.abs_bounding_box(),
        };
        *into = Some(match into {
            Some(rect) => usvg::Rect::from_ltrb(
                rect.left().min(bounds.left()),
                rect.top().min(bounds.top()),
                rect.right().max(bounds.right()),
                rect.bottom().max(bounds.bottom()),
            )
            .expect("a box round two boxes"),
            None => bounds,
        });
    }
}

fn ink_of(file: &Path) -> usvg::Rect {
    let data = fs::read(file).expect("an icon");
    let tree = usvg::Tree::from_data(&data, &usvg::Options::default()).expect("an icon read");
    let mut found = None;
    ink(tree.root(), &mut found);
    found.unwrap_or_else(|| panic!("{} draws nothing", file.display()))
}

#[test]
fn full_colour_drawings_fill_a_shape_guide_about_the_middle() {
    let mut files = Vec::new();
    let large = |path: &Path| path.to_string_lossy().contains("/scalable/");
    svgs(&Path::new(ICONS).join("Meridian"), &large, &mut files);
    let apps = |path: &Path| !path.to_string_lossy().ends_with("-symbolic.svg");
    svgs(&Path::new(ICONS).join("apps"), &apps, &mut files);
    assert!(files.len() > 100, "{} drawings", files.len());
    let mut off = Vec::new();
    for file in files {
        let covered = ink_of(&file);
        let keeps_to = |(width, height): (f32, f32)| {
            let (left, top) = (
                32.0 - width / 2.0 - GUIDE_SLACK,
                32.0 - height / 2.0 - GUIDE_SLACK,
            );
            let (right, bottom) = (
                32.0 + width / 2.0 + GUIDE_SLACK,
                32.0 + height / 2.0 + GUIDE_SLACK,
            );
            let inside = covered.left() >= left - 0.01
                && covered.top() >= top - 0.01
                && covered.right() <= right + 0.01
                && covered.bottom() <= bottom + 0.01;
            let filled = covered.width() >= width - 2.0 * GUIDE_SLACK - 0.01
                || covered.height() >= height - 2.0 * GUIDE_SLACK - 0.01;
            inside && filled
        };
        if ![SQUARE, CIRCLE, PORTRAIT, LANDSCAPE]
            .into_iter()
            .any(keeps_to)
        {
            off.push(format!(
                "{} covers {:.2},{:.2} to {:.2},{:.2}",
                file.display(),
                covered.left(),
                covered.top(),
                covered.right(),
                covered.bottom()
            ));
        }
    }
    assert!(off.is_empty(), "off every guide:\n{}", off.join("\n"));
}

#[test]
fn symbolic_drawings_keep_the_margin() {
    let mut files = Vec::new();
    let symbolic = |path: &Path| path.to_string_lossy().ends_with("-symbolic.svg");
    svgs(Path::new(ICONS), &symbolic, &mut files);
    assert!(files.len() > 150, "{} drawings", files.len());
    let mut near = Vec::new();
    for file in files {
        let covered = ink_of(&file);
        let room = covered
            .left()
            .min(covered.top())
            .min(GRID - covered.right())
            .min(GRID - covered.bottom());
        if room < MARGIN - 0.01 {
            near.push(format!("{} keeps {room:.2}", file.display()));
        }
    }
    assert!(near.is_empty(), "too near the edge:\n{}", near.join("\n"));
}

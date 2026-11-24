//! Symbolic icons: the theme's in `symbolic` on the 16 grid and again in
//! `symbolic-24` on the 24 grid, where the same shapes stand half as large
//! again and the strokes keep their width, 2/3 as wide in that grid's
//! units; Meridian's own names also in hicolor, and the apps' own. Each is
//! outlined, as symbolic coloring fills every shape.

mod drawings;

use std::{fs, io, path::Path};

use meridian_icons::drawn::WIDGETS;

use crate::{
    draw::{significant, svg},
    outline::outlined,
    theme::Theme,
};

use drawings::{APP_GRID_24, APPS, ICONS, LINKS, OWN};

fn thinned(body: &str) -> String {
    const WIDTH: &str = "stroke-width=\"";
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(at) = rest.find(WIDTH) {
        let (before, after) = rest.split_at(at + WIDTH.len());
        out.push_str(before);
        let end = after.find('"').expect("a stroke width is quoted");
        let width: f64 = after[..end].parse().expect("a stroke width is a number");
        out.push_str(&significant(width * 2.0 / 3.0, 4));
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn icon(name: &str, body: &str) -> String {
    outlined(name, &svg(body, 16))
}

/// Writes every symbolic icon; `icons` is the folder of hicolor's own
/// that the theme's folder is in.
pub fn write(theme: &Theme, icons: &Path) -> io::Result<()> {
    let contexts: Vec<&str> = {
        let mut contexts: Vec<&str> = ICONS.iter().map(|(context, _, _)| *context).collect();
        contexts.sort_unstable();
        contexts.dedup();
        contexts
    };
    for context in &contexts {
        let widgets: Vec<String> = (WIDGETS.iter())
            .filter(|(_, widget_context)| widget_context == context)
            .map(|(name, _)| format!("{name}.svg"))
            .collect();
        let widgets: Vec<&str> = widgets.iter().map(String::as_str).collect();
        theme.clear_but("symbolic", context, &widgets)?;
        theme.clear_but("symbolic-24", context, &widgets)?;
    }
    for (context, name, body) in ICONS.iter().chain(OWN) {
        let file = format!("{name}-symbolic");
        theme.write("symbolic", context, &file, &icon(&file, body))?;
        let thin = if *name == "view-app-grid" {
            APP_GRID_24.to_owned()
        } else {
            thinned(body)
        };
        theme.write("symbolic-24", context, &file, &icon(&file, &thin))?;
    }
    for (_, name, body) in OWN {
        fs::write(icons.join(format!("{name}-symbolic.svg")), icon(name, body))?;
    }
    for (name, body) in APPS {
        fs::write(
            icons.join("apps").join(format!("{name}-symbolic.svg")),
            icon(name, body),
        )?;
    }
    for (context, name, target) in LINKS {
        for size in ["symbolic", "symbolic-24"] {
            theme.link(
                size,
                context,
                &format!("{name}-symbolic"),
                &format!("{target}-symbolic"),
            )?;
        }
    }
    for context in &contexts {
        theme.mirror("symbolic", context)?;
        theme.mirror("symbolic-24", context)?;
    }
    Ok(())
}

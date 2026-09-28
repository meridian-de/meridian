//! Answers and events as people read them: one line for each window,
//! display or layer, in columns.

use meridian::control::{LayerInfo, OutputInfo, WindowInfo};
use serde_json::Value;

/// What an answer to `request` says, none when it says only that it went;
/// the JSON as it is when it is of no known shape.
pub fn answer(request: &str, answer: &Value) -> Option<String> {
    let field = |name: &str| answer.get(name).cloned();
    if let Some(windows) = field("windows") {
        return Some(windows_text(
            &serde_json::from_value::<Vec<WindowInfo>>(windows).ok()?,
        ));
    }
    if let Some(window) = field("window") {
        return Some(windows_text(&[serde_json::from_value(window).ok()?]));
    }
    if let Some(outputs) = field("outputs") {
        return Some(outputs_text(
            &serde_json::from_value::<Vec<OutputInfo>>(outputs).ok()?,
        ));
    }
    if let Some(vram) = field("vram") {
        return Some(match vram["kept_for"].as_str() {
            _ if vram["available"] != true => {
                "VRAM cannot be prioritized: the system does not support it".to_owned()
            }
            Some(unit) => format!("VRAM is prioritized for {unit}"),
            None => "VRAM is prioritized for no app yet".to_owned(),
        });
    }
    if let Some(Value::String(color)) = field("color") {
        return Some(color);
    }
    if let Some(layers) = field("layers") {
        return Some(layers_text(
            &serde_json::from_value::<Vec<LayerInfo>>(layers).ok()?,
        ));
    }
    if let (Some(Value::Array(names)), Some(active)) = (field("layouts"), field("active")) {
        let active = active.as_u64().unwrap_or(0);
        return Some(
            names
                .iter()
                .zip(1..)
                .map(|(name, number)| {
                    let mark = if number == active { '*' } else { ' ' };
                    format!("{mark} {number}  {}", name.as_str().unwrap_or_default())
                })
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    if let (Some(count), Some(active)) = (field("count"), field("active")) {
        return Some(format!("Workspace {active} of {count}"));
    }
    if request == "overview" {
        let open = answer["active"] == true;
        return Some(format!(
            "The overview is {}",
            if open { "open" } else { "closed" }
        ));
    }
    if let Some(Value::Array(displays)) = field("displays") {
        return Some(
            columns(
                displays
                    .iter()
                    .map(|display| {
                        let level = display["brightness"].as_f64().unwrap_or(0.0);
                        vec![
                            display["name"].as_str().unwrap_or_default().to_owned(),
                            format!("{:.0}%", level * 100.0),
                            if display["external"] == true {
                                "external".to_owned()
                            } else {
                                String::new()
                            },
                        ]
                    })
                    .collect(),
            )
            .join("\n"),
        );
    }
    if let (Some(width), Some(height)) = (field("width"), field("height")) {
        return Some(format!("Wrote a {width}x{height} picture"));
    }
    let only_ok = answer.as_object().is_some_and(|fields| fields.len() == 1);
    (!only_ok).then(|| answer.to_string())
}

/// An event as a line, or the JSON as it is when it is of no known shape.
pub fn event(event: &Value) -> String {
    let window = serde_json::from_value::<WindowInfo>(event["window"].clone());
    match (event["event"].as_str(), event["change"].as_str(), window) {
        (Some("window"), Some(change), Ok(window)) => {
            let what = match change {
                "open" => "opened",
                "close" => "closed",
                "focus" => "focused",
                "title" => "retitled",
                other => other,
            };
            format!(
                "{what:<9} {}  {}  {}",
                window.id, window.app_id, window.title
            )
        }
        _ => event.to_string(),
    }
}

fn windows_text(windows: &[WindowInfo]) -> String {
    columns(
        windows
            .iter()
            .map(|window| {
                let states: Vec<&str> = [
                    (window.focused, "focused"),
                    (window.minimized, "minimized"),
                    (window.maximized, "maximized"),
                    (window.fullscreen, "fullscreen"),
                    (window.above, "on top"),
                    (window.sticky, "on every workspace"),
                    (window.modal, "modal"),
                    (window.content != "none", window.content.as_str()),
                ]
                .into_iter()
                .filter_map(|(on, name)| on.then_some(name))
                .collect();
                vec![
                    window.id.to_string(),
                    window.app_id.clone(),
                    format!("workspace {}", window.workspace),
                    place(window.width, window.height, window.x, window.y),
                    states.join(", "),
                    window.title.clone(),
                ]
            })
            .collect(),
    )
    .join("\n")
}

fn outputs_text(outputs: &[OutputInfo]) -> String {
    columns(
        outputs
            .iter()
            .map(|output| {
                let states: Vec<String> = [
                    (!output.powered, "off"),
                    (output.primary, "primary"),
                    (output.pointer, "pointer here"),
                    (output.adaptive_sync, "adaptive sync"),
                    (output.hdr, "HDR"),
                    (output.tearing, "tearing"),
                ]
                .into_iter()
                .filter_map(|(on, name)| on.then_some(name.to_owned()))
                .chain(
                    (output.warmth > 0 && output.warmth < 6500)
                        .then(|| format!("night light {} K", output.warmth)),
                )
                .collect();
                vec![
                    output.name.clone(),
                    place(output.width, output.height, output.x, output.y),
                    format!("scale {}", output.scale),
                    states.join(", "),
                ]
            })
            .collect(),
    )
    .join("\n")
}

fn layers_text(layers: &[LayerInfo]) -> String {
    columns(
        layers
            .iter()
            .map(|layer| {
                vec![
                    layer.namespace.clone(),
                    layer.layer.clone(),
                    layer.output.clone(),
                    place(layer.width, layer.height, layer.x, layer.y),
                    format!("keyboard {}", layer.keyboard),
                ]
            })
            .collect(),
    )
    .join("\n")
}

fn place(width: i32, height: i32, x: i32, y: i32) -> String {
    format!("{width}x{height} at {x},{y}")
}

fn columns(rows: Vec<Vec<String>>) -> Vec<String> {
    let widths: Vec<usize> = (0..rows.iter().map(Vec::len).max().unwrap_or(0))
        .map(|column| {
            rows.iter()
                .filter_map(|row| row.get(column))
                .map(|cell| cell.chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    rows.into_iter()
        .map(|row| {
            let last = row.len().saturating_sub(1);
            row.iter()
                .enumerate()
                .map(|(column, cell)| {
                    if column == last {
                        cell.clone()
                    } else {
                        format!("{cell:<width$}", width = widths[column])
                    }
                })
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
                .to_owned()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_line_up_and_the_last_runs_on() {
        let rows = columns(vec![
            vec!["1".into(), "org.example.Long".into(), "Title".into()],
            vec!["12".into(), "short".into(), "A longer title".into()],
        ]);
        assert_eq!(
            rows,
            [
                "1   org.example.Long  Title",
                "12  short             A longer title"
            ]
        );
    }

    #[test]
    fn an_answer_that_only_went_says_nothing() {
        assert_eq!(answer("focus", &serde_json::json!({ "ok": true })), None);
        assert_eq!(
            answer(
                "workspaces",
                &serde_json::json!({ "ok": true, "count": 3, "active": 2 })
            ),
            Some("Workspace 2 of 3".to_owned())
        );
        assert_eq!(
            answer(
                "keyboard-layouts",
                &serde_json::json!({ "ok": true, "layouts": ["English (US)", "German"], "active": 2 })
            ),
            Some("  1  English (US)\n* 2  German".to_owned())
        );
    }

    #[test]
    fn vram_priority_reads_as_a_sentence() {
        let vram = |available: bool, unit: Option<&str>| {
            answer(
                "vram",
                &serde_json::json!({ "ok": true, "vram": { "available": available, "kept_for": unit } }),
            )
        };
        assert_eq!(
            vram(true, Some("app-meridian-firefox-12.scope")).as_deref(),
            Some("VRAM is prioritized for app-meridian-firefox-12.scope")
        );
        assert_eq!(
            vram(true, None).as_deref(),
            Some("VRAM is prioritized for no app yet")
        );
        assert_eq!(
            vram(false, None).as_deref(),
            Some("VRAM cannot be prioritized: the system does not support it")
        );
    }
}

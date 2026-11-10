//! Answers and events as people read them: one line for each window,
//! display or layer, in columns.

use meridian::control::{
    DeviceInfo, LayerInfo, OutputInfo, Prioritized, RuleInfo, ShortcutInfo, WindowInfo,
    WorkspaceInfo,
};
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
    if let Some(priority) = field("priority") {
        let of = |name: &str| serde_json::from_value::<Prioritized>(priority[name].clone()).ok();
        return Some(priority_text(&[("CPU", of("cpu")?), ("VRAM", of("vram")?)]));
    }
    if let Some(performance) = field("performance") {
        return Some(performance_text(&performance));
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
    if let Some(said) = desktop_answer(answer) {
        return Some(said);
    }
    if let Some(workspaces) = field("workspaces") {
        return Some(workspaces_text(
            &serde_json::from_value::<Vec<WorkspaceInfo>>(workspaces).ok()?,
        ));
    }
    if let (Some(count), Some(active)) = (field("count"), field("active")) {
        return Some(format!("Workspace {active} of {count}"));
    }
    if request == "on-screen-keyboard" {
        let shown = answer["shown"] == true;
        return Some(format!(
            "The on-screen keyboard is {}",
            if shown { "up" } else { "down" }
        ));
    }
    if let Some(said) = style_answer(answer).or_else(|| layout_answer(answer)) {
        return Some(said);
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

fn desktop_answer(answer: &Value) -> Option<String> {
    let field = |name: &str| answer.get(name).cloned();
    if let Some(Value::Array(actions)) = field("actions") {
        return Some(
            actions
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    if let Some(shortcuts) = field("shortcuts") {
        let shortcuts = serde_json::from_value::<Vec<ShortcutInfo>>(shortcuts).ok()?;
        let rows = shortcuts
            .into_iter()
            .map(|shortcut| vec![shortcut.keys, shortcut.action])
            .collect();
        return Some(columns(rows).join("\n"));
    }
    if let Some(rules) = field("rules") {
        return Some(rules_text(
            &serde_json::from_value::<Vec<RuleInfo>>(rules).ok()?,
        ));
    }
    if let Some(devices) = field("devices") {
        let devices = serde_json::from_value::<Vec<DeviceInfo>>(devices).ok()?;
        let rows = devices
            .into_iter()
            .map(|device| vec![device.kinds.join(", "), device.name])
            .collect();
        return Some(columns(rows).join("\n"));
    }
    if let Some(pointer) = field("pointer") {
        let at = format!(
            "{:.0},{:.0}",
            pointer["x"].as_f64().unwrap_or_default(),
            pointer["y"].as_f64().unwrap_or_default()
        );
        return Some(match pointer["output"].as_str() {
            Some(output) => format!("{at} on {output}"),
            None => at,
        });
    }
    None
}

/// An event as a line, or the JSON as it is when it is of no known shape.
pub fn event(event: &Value) -> String {
    let of = |field: &str| event[field].as_str().unwrap_or_default();
    let shown = match of("event") {
        "window" => serde_json::from_value::<WindowInfo>(event["window"].clone())
            .ok()
            .map(|window| {
                let what = match of("change") {
                    "open" => "opened",
                    "close" => "closed",
                    "focus" => "focused",
                    "title" => "retitled",
                    "state" => "restated",
                    "workspace" => "sent",
                    "frame" => "reframed",
                    other => other,
                };
                format!(
                    "window {what:<9} {}  {}  {}",
                    window.id, window.app_id, window.title
                )
            }),
        "workspace" => serde_json::from_value::<WorkspaceInfo>(event["workspace"].clone())
            .ok()
            .map(|row| {
                format!(
                    "workspace {}  workspace {} of {}",
                    row.output, row.active, row.count
                )
            }),
        "output" => serde_json::from_value::<OutputInfo>(event["output"].clone())
            .ok()
            .map(|output| {
                format!(
                    "output {:<7}  {}  {}  scale {}",
                    of("change"),
                    output.name,
                    place(output.width, output.height, output.x, output.y),
                    output.scale
                )
            }),
        "keyboard-layout" => event["layouts"]
            .get(event["active"].as_u64().unwrap_or(0).saturating_sub(1) as usize)
            .and_then(Value::as_str)
            .map(|layout| format!("keyboard-layout {layout}")),
        "overview" => Some(
            if event["open"] == true {
                "overview opened"
            } else {
                "overview closed"
            }
            .to_owned(),
        ),
        "lock" => Some(
            if event["locked"] == true {
                "locked"
            } else {
                "unlocked"
            }
            .to_owned(),
        ),
        "layer" => serde_json::from_value::<LayerInfo>(event["layer"].clone())
            .ok()
            .map(|layer| {
                format!(
                    "layer {:<8}  {}  {}  {}",
                    of("change"),
                    layer.namespace,
                    layer.layer,
                    layer.output
                )
            }),
        _ => None,
    };
    shown.unwrap_or_else(|| event.to_string())
}

fn windows_text(windows: &[WindowInfo]) -> String {
    columns(
        windows
            .iter()
            .map(|window| {
                let tagged = format!("tagged {:?}", window.tag);
                let states: Vec<&str> = [
                    (!window.tag.is_empty(), tagged.as_str()),
                    (window.focused, "focused"),
                    (window.minimized, "minimized"),
                    (window.maximized, "maximized"),
                    (window.fullscreen, "fullscreen"),
                    (window.above, "on top"),
                    (window.sticky, "on every workspace"),
                    (window.attention, "wants attention"),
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
                    (output.ten_bit, "10-bit"),
                    (output.tearing, "tearing"),
                    (output.app_gamma, "gamma set by an app"),
                ]
                .into_iter()
                .filter_map(|(on, name)| on.then_some(name.to_owned()))
                .chain(
                    (!output.app_gamma && output.warmth > 0 && output.warmth < 6500)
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

fn workspaces_text(rows: &[WorkspaceInfo]) -> String {
    columns(
        rows.iter()
            .map(|row| {
                vec![
                    row.output.clone(),
                    format!("workspace {} of {}", row.active, row.count),
                    if row.pointer { "pointer here" } else { "" }.to_owned(),
                ]
            })
            .collect(),
    )
    .join("\n")
}

fn rules_text(rules: &[RuleInfo]) -> String {
    let rows = rules
        .iter()
        .map(|rule| {
            let matched = [
                ("app", &rule.app_id),
                ("title", &rule.title),
                ("tag", &rule.tag),
            ]
            .into_iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| format!("{name} {value:?}"))
            .collect::<Vec<_>>();
            let windows = rule
                .windows
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>();
            vec![
                if matched.is_empty() {
                    "every window".to_owned()
                } else {
                    matched.join(" ")
                },
                rule.does.join(", "),
                if windows.is_empty() {
                    String::new()
                } else {
                    format!("windows {}", windows.join(", "))
                },
            ]
        })
        .collect();
    columns(rows).join("\n")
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

fn performance_text(performance: &Value) -> String {
    let span = |name: &str| match &performance[name] {
        Value::Array(pair) => match (pair[0].as_f64(), pair[1].as_f64()) {
            (Some(average), Some(most)) => format!("{average:.2} ms, at most {most:.2} ms"),
            _ => "-".to_owned(),
        },
        _ => "-".to_owned(),
    };
    format!(
        "frames    {}\ndrawing   {}\ngpu       {}\ninput     {}\nlate      {}",
        performance["frames"],
        span("drawing_ms"),
        span("gpu_ms"),
        span("input_ms"),
        performance["late"]
    )
}

fn priority_text(resources: &[(&str, Prioritized)]) -> String {
    let apps: Vec<String> = resources
        .iter()
        .map(|(_, prioritized)| match prioritized {
            Prioritized {
                supported: false, ..
            } => "not supported on this system".to_owned(),
            Prioritized { on: false, .. } => "off".to_owned(),
            Prioritized {
                unit: Some(unit),
                app,
                ..
            } => app
                .clone()
                .filter(|app| !app.is_empty())
                .unwrap_or_else(|| unit.clone()),
            Prioritized { unit: None, .. } => "no app yet".to_owned(),
        })
        .collect();
    let wide = apps.iter().map(String::len).max().unwrap_or(0);
    resources
        .iter()
        .zip(&apps)
        .map(|((name, prioritized), app)| {
            let unit = prioritized
                .unit
                .as_deref()
                .filter(|_| prioritized.supported && prioritized.on);
            match unit {
                Some(unit) => format!("{name:<5}{app:<wide$}  {unit}"),
                None => format!("{name:<5}{app}"),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn style_answer(answer: &Value) -> Option<String> {
    if let Some(Value::Array(choices)) = answer.get("choices") {
        return Some(style_choices(choices));
    }
    if let Some(accent) = answer.get("accent") {
        return Some(style_in_use(answer, accent));
    }
    answer
        .get("style")
        .and_then(Value::as_str)
        .map(|style| format!("The style is {style}"))
}

fn style_choices(choices: &[Value]) -> String {
    columns(
        choices
            .iter()
            .map(|choice| {
                let uses: Vec<&str> = choice["uses"]
                    .as_array()
                    .map(|uses| uses.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                vec![
                    choice["id"].as_str().unwrap_or_default().to_owned(),
                    uses.join(", "),
                ]
            })
            .collect(),
    )
    .join("\n")
}

fn style_in_use(answer: &Value, accent: &Value) -> String {
    let word = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let both = |value: &Value| {
        let (light, dark) = (word(&value["light"]), word(&value["dark"]));
        if light == dark {
            light
        } else {
            format!("{light} (light), {dark} (dark)")
        }
    };
    let cursor = &answer["cursor"];
    columns(vec![
        vec!["style".to_owned(), word(&answer["style"])],
        vec!["accent".to_owned(), word(accent)],
        vec!["gtk".to_owned(), word(&answer["gtk"])],
        vec!["icon".to_owned(), word(&answer["icon"])],
        vec![
            "cursor".to_owned(),
            format!("{} at {}", both(cursor), cursor["size"]),
        ],
        vec!["wallpaper".to_owned(), both(&answer["wallpaper"])],
        vec!["sound".to_owned(), word(&answer["sound"])],
    ])
    .join("\n")
}

fn layout_answer(answer: &Value) -> Option<String> {
    let layout = answer.get("layout").and_then(Value::as_str)?;
    Some(format!(
        "The built-in display is in the {} layout",
        titled(layout)
    ))
}

fn titled(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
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
                "workspace",
                &serde_json::json!({ "ok": true, "count": 3, "active": 2 })
            ),
            Some("Workspace 2 of 3".to_owned())
        );
        assert_eq!(
            answer(
                "workspace",
                &serde_json::json!({ "ok": true, "workspaces": [
                    { "output": "DP-1", "count": 3, "active": 2, "pointer": true },
                    { "output": "HDMI-A-1", "count": 1, "active": 1, "pointer": false },
                ] })
            ),
            Some("DP-1      workspace 2 of 3  pointer here\nHDMI-A-1  workspace 1 of 1".to_owned())
        );
        assert_eq!(
            answer(
                "keyboard-layout",
                &serde_json::json!({ "ok": true, "layouts": ["English (US)", "German"], "active": 2 })
            ),
            Some("  1  English (US)\n* 2  German".to_owned())
        );
    }

    #[test]
    fn frame_numbers_read_as_a_row_each() {
        let told = serde_json::json!({ "ok": true, "performance": {
            "frames": 60, "drawing_ms": [0.274, 0.5], "gpu_ms": null,
            "input_ms": [12.5, 20.0], "late": 1
        } });
        assert_eq!(
            answer("performance", &told).as_deref(),
            Some(
                "frames    60\n\
                 drawing   0.27 ms, at most 0.50 ms\n\
                 gpu       -\n\
                 input     12.50 ms, at most 20.00 ms\n\
                 late      1"
            )
        );
    }

    #[test]
    fn priority_reads_as_a_line_for_each_resource() {
        let priority = |cpu: Prioritized, vram: Prioritized| {
            answer(
                "priority",
                &serde_json::json!({ "ok": true, "priority": { "cpu": cpu, "vram": vram } }),
            )
        };
        let for_app = |app: &str, unit: &str| Prioritized {
            supported: true,
            on: true,
            unit: Some(unit.to_owned()),
            app: Some(app.to_owned()),
        };
        assert_eq!(
            priority(
                for_app(
                    "org.mozilla.firefox",
                    "app-meridian-org.mozilla.firefox-12.scope"
                ),
                for_app("", "leyen-1.scope"),
            )
            .as_deref(),
            Some(
                "CPU  org.mozilla.firefox  app-meridian-org.mozilla.firefox-12.scope\n\
                 VRAM leyen-1.scope        leyen-1.scope"
            )
        );
        assert_eq!(
            priority(
                Prioritized {
                    supported: true,
                    on: false,
                    ..for_app(
                        "org.mozilla.firefox",
                        "app-meridian-org.mozilla.firefox-12.scope"
                    )
                },
                Prioritized::default(),
            )
            .as_deref(),
            Some("CPU  off\nVRAM not supported on this system")
        );
        assert_eq!(
            priority(
                Prioritized {
                    supported: true,
                    on: true,
                    ..Prioritized::default()
                },
                Prioritized::default(),
            )
            .as_deref(),
            Some("CPU  no app yet\nVRAM not supported on this system")
        );
    }
}

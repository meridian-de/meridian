//! The System Monitor applet, on the bar and in the dock: the readings its
//! settings switch on, as numbers or small graphs, and a card with a graph
//! of every reading there is.

use meridian_toolkit::Widget;
use std::{collections::VecDeque, fmt::Write};

use glib::Variant;
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::{
    Align, HEADING_FONT, Insets, SMALL_FONT, View, column, empty, grid, label, overlay, row,
    style::{Color, Readings, Style, alpha},
};

use crate::{
    graph,
    monitor::{self, HISTORY, Resource, Sample},
};

const SMALL_GRAPH: (f32, f32) = (32.0, 14.0);
const READOUT_ICON: f32 = 16.0;
const READOUT_SPACING: f32 = 10.0;
const READOUT_PART_SPACING: f32 = 4.0;
const READOUT_NAME_FONT: &str = "Adwaita Sans Bold 9";
const READOUT_NAME_OPACITY: f32 = 0.6;
const ON_CARD: [Resource; 5] = [
    Resource::Cpu,
    Resource::Memory,
    Resource::Gpu,
    Resource::Vram,
    Resource::Network,
];
const VALUE_FONT: &str = "Adwaita Sans Bold 11 #tnum=1";
/// As wide as the card is at least, inside its padding.
const CARD_WIDTH: f32 = 300.0;
const CARD_COLUMN_SPACING: f32 = 18.0;
const CARD_ROW_SPACING: f32 = 16.0;
const CARD_GRAPH_HEIGHT: f32 = 40.0;
const DETAIL_OPACITY: f32 = 0.7;
const CORES_HEIGHT: f32 = 14.0;
const CORES_SPACING: f32 = 2.0;
const CORES_RADIUS: f32 = 2.0;
const CORES_TRACK_ALPHA: f32 = 0.18;
const TILE_GRAPHS: usize = 3;
const TILE: Color = [0.110, 0.110, 0.125, 1.0];
const TILE_BESIDE: f32 = 0.08;
const TILE_ABOVE: f32 = 0.12;
const TILE_SPACING: f32 = 2.0;
const TILE_ROUNDING: f32 = 0.22;

/// What one System Monitor shows, as its settings say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub graphs: bool,
    /// Whether each reading on the panel has its short name beside it.
    pub labels: bool,
    pub resources: Vec<Resource>,
}

impl Choice {
    /// From the values of its settings.
    pub fn of(values: &[(String, Variant)]) -> Self {
        let value = |key: &str| meridian_applets::settings::find(values, key);
        Self {
            graphs: value("shown-as").and_then(Variant::str) == Some("graphs"),
            labels: value("labels")
                .and_then(Variant::get::<bool>)
                .unwrap_or(true),
            resources: Resource::ALL
                .into_iter()
                .filter(|resource| {
                    value(resource.key())
                        .and_then(Variant::get::<bool>)
                        .unwrap_or(false)
                })
                .collect(),
        }
    }

    /// As set for `instance` in `panel`.
    pub fn for_instance(panel: Option<&gio::Settings>, instance: &str) -> Self {
        Self::of(&meridian_applets::settings::built_in_values(
            panel, instance,
        ))
    }
}

fn short_name(resource: Resource) -> Option<String> {
    match resource {
        // Translators: short for the processor, beside how busy it is.
        Resource::Cpu => Some(gettext("CPU")),
        // Translators: short for memory, beside how much is used.
        Resource::Memory => Some(gettext("RAM")),
        // Translators: short for the graphics card, beside how busy it is.
        Resource::Gpu => Some(gettext("GPU")),
        // Translators: short for video memory, beside how much is used.
        Resource::Vram => Some(gettext("VRAM")),
        Resource::Temperature => None,
        // Translators: short for the network, beside a graph of its speed.
        Resource::Network => Some(gettext("NET")),
    }
}

fn series(resource: Resource, history: &std::collections::VecDeque<Sample>) -> (Vec<f64>, f64) {
    let values = history
        .iter()
        .map(|sample| resource.value(sample).unwrap_or(0.0))
        .collect();
    (values, resource.ceiling(history.iter()))
}

fn panel_text(resource: Resource, sample: &Sample) -> String {
    match (resource, sample.received, sample.sent) {
        (Resource::Network, Some(down), Some(up)) => {
            format!("↓ {} ↑ {}", monitor::rate(down), monitor::rate(up))
        }
        _ => resource.text(sample).unwrap_or_default(),
    }
}

fn detail(resource: Resource, sample: &Sample) -> String {
    let of = |used: monitor::Used| {
        gettext_f(
            "{used} of {total}",
            &[
                ("used", &monitor::size(used.used)),
                ("total", &monitor::size(used.total)),
            ],
        )
    };
    match resource {
        Resource::Cpu => {
            let cores = sample.cores.len().to_string();
            let mut line = meridian_i18n::ngettext_f(
                "{count} core",
                "{count} cores",
                u32::try_from(sample.cores.len()).unwrap_or(u32::MAX),
                &[("count", &cores)],
            );
            if let Some(degrees) = sample.cpu_temperature {
                let _ = write!(line, " · {degrees:.0}°");
            }
            line
        }
        Resource::Memory => {
            let mut line = sample.memory.map(of).unwrap_or_default();
            if let Some(swap) = sample.swap.filter(|swap| swap.used > 0) {
                line.push_str(" · ");
                line.push_str(&gettext_f(
                    "swap {used}",
                    &[("used", &monitor::size(swap.used))],
                ));
            }
            line
        }
        Resource::Gpu => sample
            .gpu_temperature
            .map(|degrees| format!("{degrees:.0}°"))
            .unwrap_or_default(),
        Resource::Vram => sample.vram.map(of).unwrap_or_default(),
        Resource::Temperature => String::new(),
        Resource::Network => match (sample.received, sample.sent) {
            (Some(down), Some(up)) => format!("↓ {} ↑ {}", monitor::rate(down), monitor::rate(up)),
            _ => String::new(),
        },
    }
}

/// The readings `choice` switches on, in a row on a bar, each a number in
/// `font` or a small graph, short names before them where it asks for
/// them; its icon until there is a reading.
pub fn readout<M: 'static>(
    style: &Style,
    choice: &Choice,
    history: &VecDeque<Sample>,
    font: &str,
) -> View<M> {
    let Some(latest) = history.back() else {
        return meridian_toolkit::icon("system-monitor-symbolic", READOUT_ICON).into();
    };
    let parts: Vec<View<M>> = choice
        .resources
        .iter()
        .filter(|resource| resource.value(latest).is_some())
        .map(|&resource| {
            let mut part: Vec<View<_>> = Vec::new();
            if let Some(name) = short_name(resource).filter(|_| choice.labels) {
                part.push(
                    label(name)
                        .font(READOUT_NAME_FONT)
                        .opacity(READOUT_NAME_OPACITY)
                        .align(Align::Start, Align::Center)
                        .into(),
                );
            }
            part.push(if choice.graphs {
                let (values, ceiling) = series(resource, history);
                let (width, height) = SMALL_GRAPH;
                graph::view(
                    &values,
                    ceiling,
                    HISTORY,
                    height,
                    resource.color(&style.readings),
                )
                .min_size(width, height)
                .align(Align::Start, Align::Center)
            } else {
                label(panel_text(resource, latest))
                    .font(font)
                    .align(Align::Start, Align::Center)
                    .into()
            });
            row(part).spacing(READOUT_PART_SPACING)
        })
        .map(Into::into)
        .collect();
    if parts.is_empty() {
        return meridian_toolkit::icon("system-monitor-symbolic", READOUT_ICON).into();
    }
    row(parts).spacing(READOUT_SPACING).into()
}

/// The System Monitor's place in the dock, as large as an icon of `size`:
/// the graphs of the readings switched on, one over the other, on a dark
/// tile.
pub fn tile<M: 'static>(choice: &Choice, history: &VecDeque<Sample>, size: f32) -> View<M> {
    let latest = history.back();
    let shown: Vec<Resource> = choice
        .resources
        .iter()
        .copied()
        .filter(|resource| latest.is_none_or(|sample| resource.value(sample).is_some()))
        .take(TILE_GRAPHS)
        .collect();
    let (beside, above) = ((size * TILE_BESIDE).round(), (size * TILE_ABOVE).round());
    #[expect(clippy::cast_precision_loss, reason = "a few graphs")]
    let count = shown.len().max(1) as f32;
    let height = ((size - 2.0 * above - TILE_SPACING * (count - 1.0)) / count).max(0.0);
    let graphs = shown.into_iter().map(|resource| {
        let (values, ceiling) = series(resource, history);
        graph::view(
            &values,
            ceiling,
            HISTORY,
            height,
            resource.color(&Readings::DARK),
        )
    });
    overlay![column(graphs).spacing(TILE_SPACING).margin(Insets {
        top: above,
        right: beside,
        bottom: above,
        left: beside,
    })]
    .min_size(size, size)
    .background(TILE)
    .radius(size * TILE_ROUNDING)
    .clip()
}

/// What the tile shows, in words, for its name over it.
pub fn tile_name(choice: &Choice, history: &VecDeque<Sample>) -> String {
    let Some(latest) = history.back() else {
        return gettext("System Monitor");
    };
    let readings: Vec<String> = choice
        .resources
        .iter()
        .filter_map(|resource| {
            resource
                .text(latest)
                .map(|text| format!("{} {text}", resource.name()))
        })
        .collect();
    if readings.is_empty() {
        gettext("System Monitor")
    } else {
        readings.join(" · ")
    }
}

/// Every reading there is in `history`, each with its graph, two across,
/// and how busy each core is; nothing until there is a reading.
pub fn card<M: 'static>(style: &Style, history: &VecDeque<Sample>) -> View<M> {
    let Some(latest) = history.back() else {
        return empty().min_size(CARD_WIDTH, 0.0);
    };
    let there: Vec<Resource> = ON_CARD
        .into_iter()
        .filter(|resource| resource.value(latest).is_some())
        .collect();
    let sections = there.iter().enumerate().map(|(place, &resource)| {
        // The last of an odd number takes the whole row.
        let across = if place + 1 == there.len() && place % 2 == 0 {
            2
        } else {
            1
        };
        section(style, resource, history, latest).cell(place % 2, place / 2, across, 1)
    });
    grid(sections)
        .grid_spacing(CARD_COLUMN_SPACING, CARD_ROW_SPACING)
        .grid_homogeneous(true, false)
        .min_size(CARD_WIDTH, 0.0)
        .into()
}

fn section<M: 'static>(
    style: &Style,
    resource: Resource,
    history: &VecDeque<Sample>,
    latest: &Sample,
) -> View<M> {
    let color = resource.color(&style.readings);
    let (values, ceiling) = series(resource, history);
    let heading = row![
        label(resource.name())
            .font(HEADING_FONT)
            .ellipsize()
            .expand(true, false)
            .align(Align::Start, Align::Center),
        label(resource.text(latest).unwrap_or_default()).font(VALUE_FONT),
    ]
    .spacing(8.0);
    let mut parts: Vec<View<_>> = vec![
        heading.into(),
        label(detail(resource, latest))
            .font(SMALL_FONT)
            .ellipsize()
            .opacity(DETAIL_OPACITY)
            .align(Align::Start, Align::Center)
            .into(),
        graph::view(&values, ceiling, HISTORY, CARD_GRAPH_HEIGHT, color),
    ];
    if resource == Resource::Cpu && latest.cores.len() > 1 {
        parts.push(cores(&latest.cores, color));
    }
    column(parts).spacing(4.0).into()
}

fn cores<M: 'static>(shares: &[f64], color: Color) -> View<M> {
    let bars = shares.iter().map(|share| {
        let filled = CORES_HEIGHT * share.clamp(0.0, 1.0) as f32;
        overlay![
            empty()
                .min_size(0.0, filled)
                .background(color)
                .align(Align::Fill, Align::End)
        ]
        .min_size(0.0, CORES_HEIGHT)
        .background(alpha(color, CORES_TRACK_ALPHA))
        .radius(CORES_RADIUS)
        .clip()
    });
    row(bars).spacing(CORES_SPACING).homogeneous().into()
}

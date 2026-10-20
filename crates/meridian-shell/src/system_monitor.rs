//! The System Monitor applet, on the panel and in the dock: the readings its
//! settings switch on, as numbers or small graphs, and a card with a graph
//! of every reading there is.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    fmt::Write,
    rc::Rc,
};

use adw::prelude::*;
use glib::Variant;
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::{
    Align, HEADING_FONT, SMALL_FONT, Sides, View, column, empty, grid, label, overlay, row,
    style::{Color, Readings, Style, alpha},
};

use crate::{
    Shell,
    graph::{self, Graph},
    menu::{self, Opens},
    monitor::{self, Following, HISTORY, Monitor, Resource, Sample},
    painted::Painted,
};

const STYLE: &str = include_str!("system_monitor.css");
const SMALL_GRAPH: (i32, i32) = (32, 14);
const CARD_GRAPH: (i32, i32) = (170, 40);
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

pub fn load_style() {
    crate::motion::add_timed_style(STYLE);
}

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

struct Part {
    resource: Resource,
    widget: gtk::Box,
    value: gtk::Label,
    graph: Option<Graph>,
}

/// The readings switched on, in a row: each a number, or a small graph.
pub struct Readout {
    pub widget: gtk::Box,
    icon: gtk::Image,
    parts: RefCell<Vec<Part>>,
    choice: RefCell<Option<Choice>>,
}

impl Readout {
    pub fn new() -> Self {
        let widget = gtk::Box::builder()
            .spacing(10)
            .css_classes(["monitor-readout"])
            .build();
        let icon = gtk::Image::from_icon_name("system-monitor-symbolic");
        widget.append(&icon);
        Self {
            widget,
            icon,
            parts: RefCell::default(),
            choice: RefCell::default(),
        }
    }

    pub fn show(&self, choice: &Choice, history: &std::collections::VecDeque<Sample>) {
        if self.choice.borrow().as_ref() != Some(choice) {
            self.build(choice);
        }
        let latest = history.back();
        let mut any = false;
        for part in self.parts.borrow().iter() {
            let reading = latest.filter(|sample| part.resource.value(sample).is_some());
            part.widget.set_visible(reading.is_some());
            let Some(sample) = reading else {
                continue;
            };
            any = true;
            match &part.graph {
                Some(graph) => {
                    let (values, ceiling) = series(part.resource, history);
                    graph.show(values, ceiling, HISTORY);
                    part.widget
                        .set_tooltip_text(part.resource.text(sample).as_deref());
                }
                None => part.value.set_text(&panel_text(part.resource, sample)),
            }
        }
        self.icon.set_visible(!any);
    }

    fn build(&self, choice: &Choice) {
        for part in self.parts.take() {
            self.widget.remove(&part.widget);
        }
        let parts = choice
            .resources
            .iter()
            .map(|resource| {
                let widget = gtk::Box::builder()
                    .spacing(4)
                    .css_classes(["monitor-part", resource.key()])
                    .visible(false)
                    .build();
                if let Some(name) = short_name(*resource).filter(|_| choice.labels) {
                    widget.append(
                        &gtk::Label::builder()
                            .label(name)
                            .css_classes(["monitor-name"])
                            .build(),
                    );
                }
                let value = gtk::Label::builder().css_classes(["monitor-value"]).build();
                let graph = choice.graphs.then(|| {
                    let graph = Graph::new(&[resource.key()]);
                    graph.widget.set_size_request(SMALL_GRAPH.0, SMALL_GRAPH.1);
                    graph.widget.set_valign(gtk::Align::Center);
                    graph
                });
                match &graph {
                    Some(graph) => widget.append(&graph.widget),
                    None => widget.append(&value),
                }
                self.widget.append(&widget);
                Part {
                    resource: *resource,
                    widget,
                    value,
                    graph,
                }
            })
            .collect();
        self.parts.replace(parts);
        self.choice.replace(Some(choice.clone()));
    }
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

struct Section {
    resource: Resource,
    widget: gtk::Box,
    value: gtk::Label,
    detail: gtk::Label,
    graph: Graph,
}

/// Every reading there is, each with its graph, and the cores.
pub struct Card {
    pub content: gtk::Box,
    monitor: Rc<Monitor>,
    grid: gtk::Grid,
    sections: Vec<Section>,
    laid_out: RefCell<Vec<Resource>>,
    cores: Painted,
    shares: Rc<RefCell<Vec<f64>>>,
    open: Cell<bool>,
}

impl Card {
    pub fn new(monitor: &Rc<Monitor>) -> Rc<Self> {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(14)
            .css_classes(["applet-card-content", "monitor-card"])
            .build();
        let shares: Rc<RefCell<Vec<f64>>> = Rc::default();
        let drawn = Rc::clone(&shares);
        let cores = Painted::new(move |widget, snapshot, width, height| {
            draw_cores(&drawn.borrow(), &widget.color(), snapshot, width, height);
        });
        cores.add_css_class("monitor-cores");
        cores.add_css_class(Resource::Cpu.key());
        cores.set_size_request(-1, 14);
        let grid = gtk::Grid::builder()
            .column_spacing(18)
            .row_spacing(16)
            .column_homogeneous(true)
            .build();
        content.append(&grid);
        let sections = ON_CARD
            .into_iter()
            .map(|resource| {
                let widget = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .spacing(4)
                    .visible(false)
                    .build();
                let heading = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                heading.append(
                    &gtk::Label::builder()
                        .label(resource.name())
                        .xalign(0.0)
                        .hexpand(true)
                        .ellipsize(gtk::pango::EllipsizeMode::End)
                        .css_classes(["monitor-heading"])
                        .build(),
                );
                let value = gtk::Label::builder()
                    .css_classes(["monitor-value", "monitor-heading"])
                    .build();
                heading.append(&value);
                widget.append(&heading);
                let detail = gtk::Label::builder()
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["monitor-detail"])
                    .build();
                widget.append(&detail);
                let graph = Graph::new(&[resource.key()]);
                graph.widget.set_size_request(CARD_GRAPH.0, CARD_GRAPH.1);
                widget.append(&graph.widget);
                if resource == Resource::Cpu {
                    widget.append(&cores);
                }
                Section {
                    resource,
                    widget,
                    value,
                    detail,
                    graph,
                }
            })
            .collect();
        Rc::new(Self {
            content,
            monitor: Rc::clone(monitor),
            grid,
            sections,
            laid_out: RefCell::default(),
            cores,
            shares,
            open: Cell::new(false),
        })
    }

    pub fn opened(&self) {
        self.open.set(true);
        self.show();
    }

    pub fn closed(&self) {
        self.open.set(false);
    }

    /// Shows the latest readings, while it is open.
    pub fn show(&self) {
        if !self.open.get() {
            return;
        }
        let history = self.monitor.history();
        let Some(latest) = history.back() else {
            return;
        };
        self.lay_out(latest);
        for section in &self.sections {
            let Some(text) = section.resource.text(latest) else {
                continue;
            };
            section.value.set_text(&text);
            let detail = detail(section.resource, latest);
            section.detail.set_text(&detail);
            let (values, ceiling) = series(section.resource, &history);
            section.graph.show(values, ceiling, HISTORY);
        }
        self.shares.replace(latest.cores.clone());
        self.cores.set_visible(latest.cores.len() > 1);
        self.cores.queue_draw();
    }

    fn lay_out(&self, latest: &Sample) {
        let there: Vec<Resource> = ON_CARD
            .into_iter()
            .filter(|resource| resource.value(latest).is_some())
            .collect();
        if *self.laid_out.borrow() == there {
            return;
        }
        for section in &self.sections {
            if section.widget.parent().is_some() {
                self.grid.remove(&section.widget);
            }
        }
        let mut place = 0;
        for section in &self.sections {
            if !there.contains(&section.resource) {
                continue;
            }
            // The last of an odd number takes the whole row.
            let across = if place + 1 == there.len() && place % 2 == 0 {
                2
            } else {
                1
            };
            section.widget.set_visible(true);
            let (column, row) = (place % 2, place / 2);
            self.grid.attach(
                &section.widget,
                i32::try_from(column).unwrap_or(0),
                i32::try_from(row).unwrap_or(0),
                across,
                1,
            );
            place += 1;
        }
        self.laid_out.replace(there);
    }
}

fn draw_cores(
    shares: &[f64],
    color: &gtk::gdk::RGBA,
    snapshot: &gtk::Snapshot,
    width: f32,
    height: f32,
) {
    if shares.is_empty() {
        return;
    }
    let gap = 2.0;
    let bar = ((width - gap * (shares.len() - 1) as f32) / shares.len() as f32).max(1.0);
    let track = graph::tinted(color, 0.18);
    for (index, share) in shares.iter().enumerate() {
        let x = index as f32 * (bar + gap);
        let whole = gtk::graphene::Rect::new(x, 0.0, bar, height);
        let corner = gtk::graphene::Size::new(2.0, 2.0);
        snapshot.push_rounded_clip(&gtk::gsk::RoundedRect::new(
            whole, corner, corner, corner, corner,
        ));
        snapshot.append_color(&track, &whole);
        let filled = height * share.clamp(0.0, 1.0) as f32;
        snapshot.append_color(
            color,
            &gtk::graphene::Rect::new(x, height - filled, bar, filled),
        );
        snapshot.pop();
    }
}

/// A popover holding `card`, which follows the readings while it is open.
pub fn card_popover(shell: &Rc<Shell>, card: &Rc<Card>, opens: Opens) -> gtk::Popover {
    let popover = menu::applet_card(shell, &card.content, opens);
    let shown = Rc::downgrade(card);
    popover.connect_show(move |_| {
        if let Some(card) = shown.upgrade() {
            card.opened();
        }
    });
    let closed = Rc::downgrade(card);
    popover.connect_closed(move |_| {
        if let Some(card) = closed.upgrade() {
            card.closed();
        }
    });
    popover
}

/// The System Monitor on the panel: its readout, opening its card.
pub struct PanelMonitor {
    pub button: gtk::MenuButton,
    readout: Readout,
    card: Rc<Card>,
    choice: RefCell<Choice>,
    following: RefCell<Option<Following>>,
}

impl PanelMonitor {
    pub fn new(shell: &Rc<Shell>, choice: Choice) -> Rc<Self> {
        let readout = Readout::new();
        let card = Card::new(&shell.monitor);
        let popover = card_popover(shell, &card, Opens::Downward);
        let button = gtk::MenuButton::builder()
            .has_frame(false)
            .child(&readout.widget)
            .popover(&popover)
            .tooltip_text(gettext("System Monitor"))
            .css_classes(["panel-monitor"])
            .build();
        let applet = Rc::new(Self {
            button,
            readout,
            card,
            choice: RefCell::new(choice),
            following: RefCell::default(),
        });
        let weak = Rc::downgrade(&applet);
        applet.following.replace(Some(shell.monitor.follow(move || {
            if let Some(applet) = weak.upgrade() {
                applet.show();
            }
        })));
        applet
    }

    /// Shows what `choice` says from now on.
    pub fn choose(&self, choice: Choice) {
        if *self.choice.borrow() != choice {
            self.choice.replace(choice);
            self.show();
        }
    }

    fn show(&self) {
        let history = self.card.monitor.history();
        self.readout.show(&self.choice.borrow(), &history);
        drop(history);
        self.card.show();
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
        return meridian_toolkit::icon("system-monitor-symbolic", READOUT_ICON);
    };
    let parts: Vec<View<M>> = choice
        .resources
        .iter()
        .filter(|resource| resource.value(latest).is_some())
        .map(|&resource| {
            let mut part = Vec::new();
            if let Some(name) = short_name(resource).filter(|_| choice.labels) {
                part.push(
                    label(name)
                        .font(READOUT_NAME_FONT)
                        .opacity(READOUT_NAME_OPACITY)
                        .align(Align::Start, Align::Center),
                );
            }
            part.push(if choice.graphs {
                let (values, ceiling) = series(resource, history);
                #[expect(clippy::cast_precision_loss, reason = "a small graph")]
                let (width, height) = (SMALL_GRAPH.0 as f32, SMALL_GRAPH.1 as f32);
                graph::view(
                    &values,
                    ceiling,
                    HISTORY,
                    height,
                    resource.color(&style.readings),
                )
                .least(width, height)
                .align(Align::Start, Align::Center)
            } else {
                label(panel_text(resource, latest))
                    .font(font)
                    .align(Align::Start, Align::Center)
            });
            row(part).spacing(READOUT_PART_SPACING)
        })
        .collect();
    if parts.is_empty() {
        return meridian_toolkit::icon("system-monitor-symbolic", READOUT_ICON);
    }
    row(parts).spacing(READOUT_SPACING)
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
    column(graphs)
        .spacing(TILE_SPACING)
        .margin(Sides {
            top: above,
            right: beside,
            bottom: above,
            left: beside,
        })
        .least(size, size)
        .fill(TILE)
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
        return empty().least(CARD_WIDTH, 0.0);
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
        .least(CARD_WIDTH, 0.0)
}

fn section<M: 'static>(
    style: &Style,
    resource: Resource,
    history: &VecDeque<Sample>,
    latest: &Sample,
) -> View<M> {
    let color = resource.color(&style.readings);
    let (values, ceiling) = series(resource, history);
    let heading = row([
        label(resource.name())
            .font(HEADING_FONT)
            .ellipsize()
            .expand(true, false)
            .align(Align::Start, Align::Center),
        label(resource.text(latest).unwrap_or_default()).font(VALUE_FONT),
    ])
    .spacing(8.0);
    let mut parts = vec![
        heading,
        label(detail(resource, latest))
            .font(SMALL_FONT)
            .ellipsize()
            .opacity(DETAIL_OPACITY)
            .align(Align::Start, Align::Center),
        graph::view(&values, ceiling, HISTORY, CARD_GRAPH_HEIGHT, color),
    ];
    if resource == Resource::Cpu && latest.cores.len() > 1 {
        parts.push(cores(&latest.cores, color));
    }
    column(parts).spacing(4.0)
}

fn cores<M: 'static>(shares: &[f64], color: Color) -> View<M> {
    let bars = shares.iter().map(|share| {
        let filled = CORES_HEIGHT * share.clamp(0.0, 1.0) as f32;
        overlay([empty()
            .least(0.0, filled)
            .fill(color)
            .align(Align::Fill, Align::End)])
        .least(0.0, CORES_HEIGHT)
        .fill(alpha(color, CORES_TRACK_ALPHA))
        .radius(CORES_RADIUS)
        .clip()
    });
    row(bars).spacing(CORES_SPACING).homogeneous()
}

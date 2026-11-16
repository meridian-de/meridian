//! The Style row of the panel, the dock or a Mobile display's dock, and the
//! color of a solid one, which meridian-shell reads.

use std::rc::Rc;

use gio::prelude::*;
use meridian_config::groups;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Paint, View, Widget, WidgetInput, WidgetLayout, WidgetLook, color_chooser, color_of,
    empty, hex, list_row, parse_hex,
};

use crate::{
    config,
    rows::{Choice, choices, write},
    window::{Message as Shown, Ui},
};

#[derive(Clone)]
pub enum Message {
    ChooseColor,
    Color(u32),
    Close,
}

/// Where an edge's style and the color of a solid one are kept.
pub trait Kept {
    /// The Style row.
    fn style_row(&self) -> View<Shown>;
    /// The style set, as it is written: `solid` for a solid one.
    fn style(&self) -> String;
    /// The color of a solid one, as `#rrggbb`.
    fn color(&self) -> String;
    fn set_color(&self, color: &str);
}

struct Schema(gio::Settings);

impl Kept for Schema {
    fn style_row(&self) -> View<Shown> {
        choices(
            &self.0,
            "style",
            gettext("Style"),
            "",
            edge_styles(&self.0),
            None,
        )
    }

    fn style(&self) -> String {
        meridian_device::value(&self.0, "style")
            .str()
            .map(str::to_owned)
            .unwrap_or_default()
    }

    fn color(&self) -> String {
        self.0.string("solid-color").into()
    }

    fn set_color(&self, color: &str) {
        write(&self.0, "solid-color", &color.to_variant());
    }
}

/// The dock's, in its settings.
pub struct DockSettings;

impl Kept for DockSettings {
    fn style_row(&self) -> View<Shown> {
        config::choices::<groups::Dock, _>(
            |dock| &mut dock.style,
            "style",
            gettext("Style"),
            "",
            styles(false),
        )
    }

    fn style(&self) -> String {
        config::get::<groups::Dock>().style.name().to_owned()
    }

    fn color(&self) -> String {
        config::get::<groups::Dock>().solid_color
    }

    fn set_color(&self, color: &str) {
        let color = color.to_owned();
        config::change::<groups::Dock>(|dock| dock.solid_color = color);
    }
}

/// The style kept in `kept`, the color typed for it kept in the draft
/// `draft` and its messages told to its page through `told`.
pub struct EdgeStyle {
    kept: Option<Box<dyn Kept>>,
    draft: &'static str,
    told: fn(Message) -> Shown,
    choosing_color: bool,
}

impl EdgeStyle {
    /// The panel's, in `settings`.
    pub fn new(
        settings: Option<gio::Settings>,
        draft: &'static str,
        told: fn(Message) -> Shown,
    ) -> Self {
        let kept = settings.map(|settings| Box::new(Schema(settings)) as Box<dyn Kept>);
        Self::kept_in(kept, draft, told)
    }

    pub fn kept_in(
        kept: Option<Box<dyn Kept>>,
        draft: &'static str,
        told: fn(Message) -> Shown,
    ) -> Self {
        Self {
            kept,
            draft,
            told,
            choosing_color: false,
        }
    }

    pub fn update(&mut self, message: &Message) {
        match message {
            Message::ChooseColor => self.choosing_color = true,
            Message::Color(color) => {
                self.choosing_color = false;
                if let Some(kept) = &self.kept {
                    kept.set_color(&hex(*color));
                }
            }
            Message::Close => self.choosing_color = false,
        }
    }

    pub fn choosing_color(&self) -> bool {
        self.choosing_color
    }

    /// The style shown, as it is written: `solid` for a solid one.
    pub fn shown(&self) -> String {
        self.kept
            .as_ref()
            .map(|kept| kept.style())
            .unwrap_or_default()
    }

    /// The Style row, and the Color row while the style is Solid.
    pub fn rows(&self) -> Vec<View<Shown>> {
        let Some(kept) = &self.kept else {
            return Vec::new();
        };
        let mut rows = vec![kept.style_row()];
        if kept.style() == "solid" {
            let color = parse_hex(&kept.color());
            let swatch = empty()
                .min_size(24.0, 24.0)
                .radius(6.0)
                .background(color.map_or([0.0; 4], color_of))
                .border(1.0, Paint::Foreground(0.15))
                .align(Align::Center, Align::Center);
            rows.push(
                list_row(gettext("Color"))
                    .suffix(swatch)
                    .on_press((self.told)(Message::ChooseColor))
                    .key("solid-color")
                    .into(),
            );
        }
        rows
    }

    /// The color chooser, while it is open.
    pub fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        if !self.choosing_color {
            return None;
        }
        let current = parse_hex(&self.kept.as_ref()?.color());
        let text = ui
            .draft(self.draft)
            .map_or_else(|| current.map(hex).unwrap_or_default(), str::to_owned);
        let (draft, told) = (self.draft, self.told);
        Some(color_chooser(
            gettext("Choose a Color"),
            current,
            &text,
            move |text| Shown::Draft(draft.to_owned(), text),
            move |color| {
                Shown::Both(Rc::from([
                    Shown::Undraft(draft.to_owned()),
                    told(Message::Color(color)),
                ]))
            },
            told(Message::Close),
        ))
    }
}

fn styles(app_color: bool) -> Vec<(groups::EdgeStyle, String)> {
    let mut offered = vec![
        (groups::EdgeStyle::Scheme, gettext("Default")),
        (groups::EdgeStyle::Solid, gettext("Solid")),
        (groups::EdgeStyle::Floating, gettext("Floating Islands")),
        (groups::EdgeStyle::FloatingBar, gettext("Floating Bar")),
        (groups::EdgeStyle::Attached, gettext("Attached")),
        (groups::EdgeStyle::Transparent, gettext("Transparent")),
    ];
    if app_color {
        offered.push((groups::EdgeStyle::AppColor, gettext("App Color")));
    }
    offered
}

fn edge_styles(settings: &gio::Settings) -> Vec<Choice> {
    let takes_app_color = settings
        .settings_schema()
        .filter(|schema| schema.has_key("style"))
        .is_some_and(|schema| schema.key("style").range_check(&"app-color".to_variant()));
    styles(takes_app_color)
        .into_iter()
        .map(|(style, label)| Choice::new(style.name(), label))
        .collect()
}

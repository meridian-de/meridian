//! The Style row of the panel, the dock or a Mobile display's dock, and the
//! color of a solid one, which meridian-shell reads.

use std::rc::Rc;

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Paint, View, action_row, color_chooser, color_of, empty, hex, parse_hex, style::Style,
};

use crate::{
    rows::{Choice, choices, write},
    window::{Message as Shown, Ui},
};

#[derive(Clone)]
pub enum Message {
    ChooseColor,
    Color(u32),
    Close,
}

/// The style of what `settings` sets, the color typed for it kept in the
/// draft `draft` and its messages told to its page through `told`.
pub struct EdgeStyle {
    settings: Option<gio::Settings>,
    keys: Keys,
    offered: fn(&gio::Settings) -> Vec<Choice>,
    draft: &'static str,
    told: fn(Message) -> Shown,
    choosing_color: bool,
}

/// The keys holding the style and the color of a solid one.
pub struct Keys {
    pub style: &'static str,
    pub color: &'static str,
}

impl EdgeStyle {
    /// The panel's or the dock's, in their `style` and `solid-color`.
    pub fn new(
        settings: Option<gio::Settings>,
        draft: &'static str,
        told: fn(Message) -> Shown,
    ) -> Self {
        let keys = Keys {
            style: "style",
            color: "solid-color",
        };
        Self::with_keys(settings, keys, edge_styles, draft, told)
    }

    /// One in `keys` of `settings`, `offered` the styles it can have.
    pub fn with_keys(
        settings: Option<gio::Settings>,
        keys: Keys,
        offered: fn(&gio::Settings) -> Vec<Choice>,
        draft: &'static str,
        told: fn(Message) -> Shown,
    ) -> Self {
        Self {
            settings,
            keys,
            offered,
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
                if let Some(settings) = &self.settings {
                    write(settings, self.keys.color, &hex(*color).to_variant());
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
        self.settings
            .as_ref()
            .and_then(|settings| {
                meridian_device::value(settings, self.keys.style)
                    .str()
                    .map(str::to_owned)
            })
            .unwrap_or_default()
    }

    /// The Style row, and the Color row while the style is Solid.
    pub fn rows(&self, ui: &Ui, style: &Style) -> Vec<View<Shown>> {
        let Some(settings) = &self.settings else {
            return Vec::new();
        };
        let mut rows = vec![choices(
            ui,
            style,
            settings,
            self.keys.style,
            gettext("Style"),
            "",
            (self.offered)(settings),
            None,
        )];
        if self.shown() == "solid" {
            let color = parse_hex(&settings.string(self.keys.color));
            let swatch = empty()
                .least(24.0, 24.0)
                .radius(6.0)
                .fill(color.map_or([0.0; 4], color_of))
                .border(1.0, Paint::Current(0.15))
                .align(Align::Center, Align::Center);
            rows.push(
                action_row(
                    style,
                    gettext("Color"),
                    "",
                    [],
                    [swatch],
                    Some((self.told)(Message::ChooseColor)),
                )
                .key(self.keys.color),
            );
        }
        rows
    }

    /// The color chooser, while it is open.
    pub fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        if !self.choosing_color {
            return None;
        }
        let settings = self.settings.as_ref()?;
        let current = parse_hex(&settings.string(self.keys.color));
        let text = ui
            .draft(self.draft)
            .map_or_else(|| current.map(hex).unwrap_or_default(), str::to_owned);
        let (draft, told) = (self.draft, self.told);
        Some(color_chooser(
            style,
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

fn edge_styles(settings: &gio::Settings) -> Vec<Choice> {
    let mut offered = vec![
        Choice::new("scheme", gettext("Default")),
        Choice::new("solid", gettext("Solid")),
        Choice::new("floating", gettext("Floating Islands")),
        Choice::new("floating-bar", gettext("Floating Bar")),
        Choice::new("attached", gettext("Attached")),
        Choice::new("transparent", gettext("Transparent")),
    ];
    // Only the panel takes the color of the window under it.
    let takes_app_color = settings
        .settings_schema()
        .filter(|schema| schema.has_key("style"))
        .is_some_and(|schema| schema.key("style").range_check(&"app-color".to_variant()));
    if takes_app_color {
        offered.push(Choice::new("app-color", gettext("App Color")));
    }
    offered
}

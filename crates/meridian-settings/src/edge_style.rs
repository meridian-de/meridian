//! The Style row of the panel or the dock, and the color of a solid one,
//! which meridian-shell reads.

use meridian_locale::tr;
use std::rc::Rc;

use meridian_config::groups;
use meridian_toolkit::{
    Align, Paint, Sender, View, Widget, WidgetInput, WidgetLayout, WidgetLook, color_chooser,
    color_of, empty, hex, list_row, parse_hex,
};

use crate::{
    config,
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

/// The panel's, in its settings.
pub struct PanelSettings;

impl Kept for PanelSettings {
    fn style_row(&self) -> View<Shown> {
        config::choices::<groups::Panel, _>(
            |panel| &mut panel.style,
            "style",
            tr!("style"),
            "",
            styles(app_color_offered()),
        )
    }

    fn style(&self) -> String {
        config::get::<groups::Panel>().style.name().to_owned()
    }

    fn color(&self) -> String {
        config::get::<groups::Panel>().solid_color
    }

    fn set_color(&self, color: &str) {
        let color = color.to_owned();
        config::change::<groups::Panel>(|panel| panel.solid_color = color);
    }
}

/// The dock's, in its settings.
pub struct DockSettings;

impl Kept for DockSettings {
    fn style_row(&self) -> View<Shown> {
        config::choices::<groups::Dock, _>(
            |dock| &mut dock.style,
            "style",
            tr!("style"),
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
    kept: Box<dyn Kept>,
    draft: &'static str,
    told: fn(Message) -> Shown,
    sender: Sender<Shown>,
    choosing_color: bool,
}

impl EdgeStyle {
    pub fn new(
        kept: Box<dyn Kept>,
        draft: &'static str,
        told: fn(Message) -> Shown,
        sender: &Sender<Shown>,
    ) -> Self {
        Self {
            kept,
            draft,
            told,
            sender: sender.clone(),
            choosing_color: false,
        }
    }

    pub fn update(&mut self, message: &Message) {
        match message {
            Message::ChooseColor => self.choosing_color = true,
            Message::Color(color) => {
                self.choosing_color = false;
                self.kept.set_color(&hex(*color));
            }
            Message::Close => {
                if std::mem::take(&mut self.choosing_color) {
                    self.sender.send(Shown::Undraft(self.draft.to_owned()));
                }
            }
        }
    }

    pub fn choosing_color(&self) -> bool {
        self.choosing_color
    }

    /// The style shown, as it is written: `solid` for a solid one.
    pub fn shown(&self) -> String {
        self.kept.style()
    }

    /// The Style row, and the Color row while the style is Solid.
    pub fn rows(&self) -> Vec<View<Shown>> {
        let kept = &self.kept;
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
                list_row(tr!("color"))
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
        let current = parse_hex(&self.kept.color());
        let text = ui
            .draft(self.draft)
            .map_or_else(|| current.map(hex).unwrap_or_default(), str::to_owned);
        let (draft, told) = (self.draft, self.told);
        Some(color_chooser(
            tr!("choose-a-color"),
            current,
            &text,
            move |text| Shown::Draft(draft.to_owned(), text),
            move |color| {
                Shown::Both(Rc::from([
                    Shown::Undraft(draft.to_owned()),
                    told(Message::Color(color)),
                ]))
            },
            Shown::Both(Rc::from([
                Shown::Undraft(draft.to_owned()),
                told(Message::Close),
            ])),
        ))
    }
}

fn app_color_offered() -> bool {
    config::get::<groups::Panel>().style == groups::EdgeStyle::AppColor
}

fn styles(app_color: bool) -> Vec<(groups::EdgeStyle, String)> {
    let mut offered = vec![
        (groups::EdgeStyle::Scheme, tr!("bar")),
        (groups::EdgeStyle::Solid, tr!("solid")),
        (groups::EdgeStyle::Floating, tr!("floating-islands")),
        (groups::EdgeStyle::FloatingBar, tr!("floating-bar")),
        (groups::EdgeStyle::Attached, tr!("attached")),
        (groups::EdgeStyle::Transparent, tr!("transparent")),
    ];
    if app_color {
        offered.push((groups::EdgeStyle::AppColor, tr!("app-color")));
    }
    offered
}

#[cfg(test)]
mod tests {
    use meridian_toolkit::testing::AppDriver;

    use super::{Message, Shown};
    use crate::window::Settings;

    #[test]
    fn color_chooser_cancel_and_escape_clear_hex_draft() {
        let mut app = AppDriver::new(|sender| Settings::new(sender, None));
        for (page, open) in [
            ("panel", Shown::Panel(Message::ChooseColor)),
            ("dock", Shown::Dock(Message::ChooseColor)),
        ] {
            app.send(Shown::Show(page.to_owned()));
            app.send(open.clone());
            let initial = app.value_of("#rrggbb").expect("hex entry");
            let draft = if initial == "#123456" {
                "#654321"
            } else {
                "#123456"
            };
            app.type_into("#rrggbb", draft);
            app.press("Close");

            app.send(open.clone());
            assert_eq!(
                app.value_of("#rrggbb").as_deref(),
                Some(initial.as_str()),
                "{page}: closing the color chooser must clear the hex draft"
            );

            app.type_into("#rrggbb", draft);
            app.send(Shown::Escape);
            app.send(open);
            assert_eq!(
                app.value_of("#rrggbb").as_deref(),
                Some(initial.as_str()),
                "{page}: escaping the color chooser must clear the hex draft"
            );
        }
    }
}

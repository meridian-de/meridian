//! The fonts of apps and titlebars, each shown in itself, and how text is
//! drawn.

use std::rc::Rc;

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_text::Font;
use meridian_toolkit::{
    Align, Axis, Insets, Keystroke, Keysym, Paint, Sender, Steps, View, Widget, WidgetInput,
    WidgetLayout, WidgetLook, boxed_list, button, column, dialog, icon, label, lazy_grid, list_row,
    overlay, preferences_groups, row, scroll, search_entry, spin_row,
};

use crate::{
    rows::{Choice, choices, group, installed_settings, spin},
    window::{Message as Shown, Page, Ui},
};

const FAMILY: f32 = 44.0;
const PICKER_WIDTH: f32 = 420.0;
const LIST_HEIGHT: f32 = 360.0;
const SIZES: Steps = Steps::new(6.0, 72.0, 1.0);

struct Picking {
    settings: gio::Settings,
    key: &'static str,
    title: String,
    family: String,
    styles: Vec<String>,
    first_family: String,
    size: f64,
    size_text: Option<String>,
    search: String,
}

#[derive(Clone)]
pub enum Message {
    Pick(gio::Settings, &'static str, String),
    Families(Rc<[String]>),
    Search(String),
    Family(String),
    /// Picks the family and chooses it at once.
    ChooseFamily(String),
    SizeText(String),
    Size(f64),
    Choose,
    Cancel,
}

struct Fonts {
    sender: Sender<Shown>,
    interface: Option<gio::Settings>,
    wm: Option<gio::Settings>,
    families: Option<Rc<[String]>>,
    picking: Option<Picking>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    Box::new(Fonts {
        sender: sender.clone(),
        interface: installed_settings(sender, "org.gnome.desktop.interface"),
        wm: installed_settings(sender, "org.gnome.desktop.wm.preferences"),
        families: None,
        picking: None,
    })
}

impl Fonts {
    fn read_families(&self) {
        if self.families.is_some() {
            return;
        }
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            if let Ok(families) = gio::spawn_blocking(meridian_text::families).await {
                sender.send(Shown::Fonts(Message::Families(families.into())));
            }
        });
    }

    fn choose(&mut self) {
        if let Some(picking) = self.picking.take() {
            let mut words = vec![picking.family.clone()];
            if picking.family == picking.first_family {
                words.extend(picking.styles.iter().cloned());
            }
            words.push(format!("{}", picking.size.round()));
            crate::rows::write(
                &picking.settings,
                picking.key,
                &words.join(" ").to_variant(),
            );
        }
    }

    fn found(&self) -> Vec<String> {
        let (Some(families), Some(picking)) = (&self.families, &self.picking) else {
            return Vec::new();
        };
        let searched = picking.search.trim().to_lowercase();
        families
            .iter()
            .filter(|family| searched.is_empty() || family.to_lowercase().contains(&searched))
            .cloned()
            .collect()
    }
}

impl Page for Fonts {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::Fonts(message) => message,
            Shown::Escape => &Message::Cancel,
            _ => return,
        };
        match message {
            Message::Pick(settings, key, title) => {
                let (family, styles, size) = Font::parts(&settings.string(key));
                self.picking = Some(Picking {
                    settings: settings.clone(),
                    key,
                    title: title.clone(),
                    first_family: family.clone(),
                    family,
                    styles,
                    size: size.and_then(|size| size.parse().ok()).unwrap_or(11.0),
                    size_text: None,
                    search: String::new(),
                });
                self.read_families();
            }
            Message::Families(families) => self.families = Some(Rc::clone(families)),
            Message::Search(text) => {
                if let Some(picking) = &mut self.picking {
                    picking.search.clone_from(text);
                }
            }
            Message::Family(family) => {
                if let Some(picking) = &mut self.picking {
                    picking.family.clone_from(family);
                }
            }
            Message::SizeText(text) => {
                if let Some(picking) = &mut self.picking {
                    picking.size_text = Some(text.clone());
                }
            }
            &Message::Size(size) => {
                if let Some(picking) = &mut self.picking {
                    picking.size = size;
                    picking.size_text = None;
                }
            }
            Message::ChooseFamily(family) => {
                if let Some(picking) = &mut self.picking {
                    picking.family.clone_from(family);
                }
                self.choose();
            }
            Message::Choose => self.choose(),
            Message::Cancel => self.picking = None,
        }
    }

    fn view(&self, ui: &Ui) -> View<Shown> {
        let mut fonts = Vec::new();
        if let Some(interface) = &self.interface {
            for (key, title) in [
                ("font-name", gettext("Interface")),
                ("document-font-name", gettext("Documents")),
                ("monospace-font-name", gettext("Monospace")),
            ] {
                fonts.push(font_row(interface, key, title));
            }
        }
        if let Some(wm) = &self.wm {
            fonts.push(font_row(wm, "titlebar-font", gettext("Titlebars")));
        }
        let mut groups = vec![group("", "", fonts).key("fonts")];
        if let Some(interface) = &self.interface {
            groups.push(
                group(
                    "",
                    "",
                    [
                        choices(
                            ui,
                            interface,
                            "font-hinting",
                            gettext("Hinting"),
                            "",
                            vec![
                                Choice::new("none", gettext("None")),
                                Choice::new("slight", gettext("Slight")),
                                Choice::new("medium", gettext("Medium")),
                                Choice::new("full", gettext("Full")),
                            ],
                            None,
                        ),
                        choices(
                            ui,
                            interface,
                            "font-antialiasing",
                            gettext("Antialiasing"),
                            "",
                            vec![
                                Choice::new("none", gettext("None")),
                                Choice::new("grayscale", gettext("Grayscale")),
                                Choice::new("rgba", gettext("Subpixel")),
                            ],
                            None,
                        ),
                        spin(
                            ui,
                            interface,
                            "text-scaling-factor",
                            gettext("Scaling Factor"),
                            "",
                            Steps::new(0.5, 3.0, 0.05),
                        ),
                    ],
                )
                .key("text"),
            );
        }
        preferences_groups(groups)
    }

    fn dialog(&self, _: &Ui) -> Option<View<Shown>> {
        let picking = self.picking.as_ref()?;
        let found = self.found();
        let chosen = picking.family.clone();
        let at = found.iter().position(|family| *family == chosen);
        let found = Rc::new(found);
        let list = if self.families.is_some() {
            let count = found.len();
            let shown = Rc::clone(&found);
            let grid = lazy_grid(1, count, (PICKER_WIDTH - 24.0, FAMILY), move |at| {
                let family = shown[at].clone();
                let picked = family == chosen;
                overlay![
                    row![
                        label(family.clone())
                            .font(Font::BODY.family(&family))
                            .ellipsize()
                            .align(Align::Start, Align::Center)
                            .expand_width(),
                        icon("object-select-symbolic", 16.0)
                            .opacity(if picked { 1.0 } else { 0.0 })
                            .align(Align::Center, Align::Center),
                    ]
                    .spacing(6.0)
                    .margin(Insets {
                        top: 0.0,
                        right: 12.0,
                        bottom: 0.0,
                        left: 12.0,
                    })
                ]
                .radius(8.0)
                .hover_background(Paint::Foreground(0.05))
                .pressed_background(Paint::Foreground(0.1))
                .on_press(Shown::Fonts(Message::Family(family.clone())))
                .key(family)
            });
            // The family picked comes into sight as it is picked by keys
            // or the search finds it, the top of the list otherwise.
            let grid = match at {
                Some(at) => grid.scroll_into_view(at, at, (&picking.family, &picking.search)),
                None => grid.scroll_to(0, &picking.search),
            };
            scroll(Axis::Down, grid).min_size(0.0, LIST_HEIGHT).into()
        } else {
            overlay![meridian_toolkit::spinner().align(Align::Center, Align::Center)]
                .min_size(0.0, LIST_HEIGHT)
        };
        let size_text = picking
            .size_text
            .clone()
            .unwrap_or_else(|| format!("{}", picking.size.round()));
        let content = column![
            search_entry(&picking.search, gettext("Search font name"), |text| {
                Shown::Fonts(Message::Search(text))
            })
            .on_key(move |keystroke| picked_by_key(keystroke, &found, at))
            .key("search"),
            list.key("list"),
            boxed_list(
                false,
                None,
                [spin_row(
                    gettext("Size"),
                    "",
                    &size_text,
                    picking.size,
                    SIZES,
                    |text| Shown::Fonts(Message::SizeText(text)),
                    |size| Shown::Fonts(Message::Size(size)),
                )],
            )
            .key("size"),
            row![
                button(gettext("Cancel"))
                    .large()
                    .on_press(Shown::Fonts(Message::Cancel))
                    .key("cancel"),
                button(gettext("Select"))
                    .large()
                    .suggested()
                    .on_press(Shown::Fonts(Message::Choose))
                    .key("select"),
            ]
            .homogeneous()
            .spacing(12.0)
            .key("answers"),
        ]
        .spacing(12.0)
        .margin(Insets {
            top: 0.0,
            right: 12.0,
            bottom: 12.0,
            left: 12.0,
        });
        Some(dialog(
            picking.title.clone(),
            PICKER_WIDTH,
            Shown::Fonts(Message::Cancel),
            content,
        ))
    }
}

fn picked_by_key(keystroke: &Keystroke, found: &[String], at: Option<usize>) -> Option<Shown> {
    if !keystroke.pressed {
        return None;
    }
    let message = match keystroke.keysym {
        Keysym::Down | Keysym::KP_Down => {
            let next = at.map_or(0, |at| (at + 1).min(found.len().saturating_sub(1)));
            Message::Family(found.get(next)?.clone())
        }
        Keysym::Up | Keysym::KP_Up => {
            let before = at.map_or(found.len().saturating_sub(1), |at| at.saturating_sub(1));
            Message::Family(found.get(before)?.clone())
        }
        Keysym::Return | Keysym::KP_Enter => match at {
            Some(_) => Message::Choose,
            None => Message::ChooseFamily(found.first()?.clone()),
        },
        _ => return None,
    };
    Some(Shown::Fonts(message))
}

fn font_row(settings: &gio::Settings, key: &'static str, title: String) -> View<Shown> {
    let description = settings.string(key).to_string();
    let (family, styles, size) = Font::parts(&description);
    let shown = [family]
        .into_iter()
        .chain(styles)
        .chain(size)
        .collect::<Vec<_>>()
        .join(" ");
    list_row(title.clone())
        .suffix(
            label(shown)
                .font(Font::from_description(&description))
                .ellipsize()
                .max_width(260.0),
        )
        .on_press(Shown::Fonts(Message::Pick(settings.clone(), key, title)))
        .key(key)
        .into()
}

//! The fonts of apps and titlebars, each shown in itself, and how text is
//! drawn.

use meridian_locale::tr;
use std::rc::Rc;

use meridian_config::groups::{Antialiasing, Fonts as Kept, Hinting};
use meridian_text::Font;
use meridian_toolkit::{
    Align, Axis, Insets, Keystroke, Keysym, Paint, Sender, Steps, View, Widget, WidgetInput,
    WidgetLayout, WidgetLook, button, card_list, column, dialog, icon, label, lazy_grid, list_row,
    overlay, row, scroll, search_entry, sections, spin_row,
};

use crate::{
    config,
    rows::group,
    window::{Message as Shown, Page, Ui},
};

const FAMILY: f32 = 44.0;
const PICKER_WIDTH: f32 = 420.0;
const LIST_HEIGHT: f32 = 360.0;
const SIZES: Steps = Steps::new(6.0, 72.0, 1.0);

type Field = fn(&mut Kept) -> &mut String;

struct Picking {
    field: Field,
    title: String,
    family: String,
    styles: Vec<String>,
    first_family: String,
    size: f64,
    search: String,
}

#[derive(Clone)]
pub enum Message {
    Pick(Field, String),
    Families(Rc<[String]>),
    Search(String),
    Family(String),
    /// Picks the family and chooses it at once.
    ChooseFamily(String),
    Size(f64),
    Choose,
    Cancel,
}

struct Fonts {
    sender: Sender<Shown>,
    families: Option<Rc<[String]>>,
    picking: Option<Picking>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    Box::new(Fonts {
        sender: sender.clone(),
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
        meridian_loop::spawn(async move {
            if let Ok(families) = meridian_loop::off_thread(meridian_text::families).await {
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
            let chosen = words.join(" ");
            config::change::<Kept>(move |fonts| *(picking.field)(fonts) = chosen);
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
            &Message::Pick(field, ref title) => {
                let (family, styles, size) = Font::parts(field(&mut config::get::<Kept>()));
                self.picking = Some(Picking {
                    field,
                    title: title.clone(),
                    first_family: family.clone(),
                    family,
                    styles,
                    size: size.and_then(|size| size.parse().ok()).unwrap_or(11.0),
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
            &Message::Size(size) => {
                if let Some(picking) = &mut self.picking {
                    picking.size = size;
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

    fn view(&self, _: &Ui) -> View<Shown> {
        let fonts = [
            font_row(|fonts| &mut fonts.interface, "font-name", tr!("interface")),
            font_row(
                |fonts| &mut fonts.document,
                "document-font-name",
                tr!("documents"),
            ),
            font_row(
                |fonts| &mut fonts.monospace,
                "monospace-font-name",
                tr!("monospace"),
            ),
            font_row(
                |fonts| &mut fonts.titlebar,
                "titlebar-font",
                tr!("titlebars"),
            ),
        ];
        let (least, most) = Kept::TEXT_SCALING.into_inner();
        let text = [
            config::choices::<Kept, _>(
                |fonts| &mut fonts.hinting,
                "font-hinting",
                tr!("hinting"),
                "",
                vec![
                    (Hinting::None, tr!("none")),
                    (Hinting::Slight, tr!("slight")),
                    (Hinting::Medium, tr!("medium")),
                    (Hinting::Full, tr!("full")),
                ],
            ),
            config::choices::<Kept, _>(
                |fonts| &mut fonts.antialiasing,
                "font-antialiasing",
                tr!("antialiasing"),
                "",
                vec![
                    (Antialiasing::None, tr!("none")),
                    (Antialiasing::Grayscale, tr!("grayscale")),
                    (Antialiasing::Subpixel, tr!("subpixel")),
                ],
            ),
            scaling(Steps::new(least, most, 0.05)),
        ];
        sections([
            group("", "", fonts).key("fonts"),
            group("", "", text).key("text"),
        ])
        .into()
    }

    fn dialog(&self, _: &Ui) -> Option<View<Shown>> {
        let picking = self.picking.as_ref()?;
        let found = self.found();
        let chosen = picking.family.clone();
        let at = found.iter().position(|family| *family == chosen);
        let found = Rc::new(found);
        let list: View<Shown> = if self.families.is_some() {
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
                .into()
        };
        let size_text = format!("{}", picking.size.round());
        let content = column![
            search_entry(&picking.search, tr!("search-font-name"), |text| {
                Shown::Fonts(Message::Search(text))
            })
            .autofocus()
            .on_key(move |keystroke| picked_by_key(keystroke, &found, at))
            .key("search"),
            list.key("list"),
            card_list([spin_row(tr!("size"), picking.size, SIZES, |size| {
                Shown::Fonts(Message::Size(size))
            })
            .subtitle(tr!("in-points"))
            .shown_as(size_text)])
            .key("size"),
            row![
                button(tr!("cancel"))
                    .large()
                    .on_press(Shown::Fonts(Message::Cancel))
                    .key("cancel"),
                button(tr!("select"))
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
        Some(
            dialog(
                picking.title.clone(),
                Shown::Fonts(Message::Cancel),
                content,
            )
            .width(PICKER_WIDTH)
            .into(),
        )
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

fn scaling(steps: Steps) -> View<Shown> {
    let set = config::get::<Kept>().text_scaling;
    let locked = config::locked::<Kept>(|fonts| fonts.text_scaling = set + 1.0);
    spin_row(tr!("scaling-factor"), set, steps, |value| {
        config::changing::<Kept>(move |fonts| fonts.text_scaling = value)
    })
    .subtitle(config::subtitle_of(locked, ""))
    .key("text-scaling-factor")
    .enabled(!locked)
    .into()
}

fn font_row(field: Field, key: &'static str, title: String) -> View<Shown> {
    let mut description = field(&mut config::get::<Kept>()).clone();
    if description.is_empty() {
        let interface = config::get::<Kept>().interface;
        description = Font::from_description(&interface).bold().to_string();
    }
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
        .on_press(Shown::Fonts(Message::Pick(field, title)))
        .key(key)
        .into()
}

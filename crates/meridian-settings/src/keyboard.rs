//! Keyboard layouts, in the order the session goes through them, key
//! repeat, and the on-screen keyboard: its row of digits, its glides,
//! words offered and corrected, and the words the user kept on it.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
};

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Axis, Keysym, Paint, Sender, Sides, View, action_row, boxed_list, column, dialog,
    expander_row, label, overlay, preferences_group, preferences_page, scroll, search_entry,
    slider, style::Style,
};
use serde::Deserialize;

use crate::{
    rows::{button_row, group, installed_settings, row_button, switch, write},
    window::{Message as Shown, Page, Ui},
};

type Source = (String, String);

const ADD_WIDTH: f32 = 420.0;
const ADD_HEIGHT: f32 = 480.0;
const LAYOUT: f32 = 44.0;
const SCALE: f32 = 200.0;
/// The milliseconds before a held key repeats, and between repeats.
const DELAY: (f64, f64) = (100.0, 2000.0);
const INTERVAL: (f64, f64) = (10.0, 110.0);
const REPEAT: &str = "repeat-keys";

type Edit = Rc<dyn Fn(&mut Vec<Source>)>;

#[derive(Clone)]
pub enum Message {
    /// The sources changed by `change`, if there are still `shown` of them.
    Change(usize, Edit),
    Adding,
    Search(String),
    Add(String),
    Close,
    /// One of the user's words taken out.
    Forget(String),
}

struct Keyboard {
    sources: Option<gio::Settings>,
    keys: Option<gio::Settings>,
    on_screen: Option<gio::Settings>,
    behaviour: Option<gio::Settings>,
    layouts: HashMap<String, String>,
    adding: Option<String>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    Box::new(Keyboard {
        sources: installed_settings(sender, "org.gnome.desktop.input-sources"),
        keys: installed_settings(sender, "org.gnome.desktop.peripherals.keyboard"),
        on_screen: installed_settings(sender, "org.meridian.keyboard"),
        behaviour: installed_settings(sender, "org.meridian.behaviour"),
        layouts: known_layouts(),
        adding: None,
    })
}

impl Keyboard {
    fn sources(&self) -> Vec<Source> {
        self.sources
            .as_ref()
            .map(|settings| settings.get("sources"))
            .unwrap_or_default()
    }

    fn describe<'a>(&'a self, (kind, id): &'a Source) -> &'a str {
        match self.layouts.get(id) {
            Some(description) if kind == "xkb" => description,
            _ => id,
        }
    }

    fn offered(&self, search: &str) -> Vec<(&str, &str)> {
        let current = self.sources();
        let searched = search.trim().to_lowercase();
        let mut offered: Vec<(&str, &str)> = self
            .layouts
            .iter()
            .filter(|(id, _)| {
                !current
                    .iter()
                    .any(|(kind, known)| kind == "xkb" && known == *id)
            })
            .filter(|(_, description)| description.to_lowercase().contains(&searched))
            .map(|(id, description)| (description.as_str(), id.as_str()))
            .collect();
        offered.sort_unstable();
        offered
    }

    fn sources_group(&self, style: &Style) -> View<Shown> {
        let sources = self.sources();
        let shown = sources.len();
        let change = |change: Edit| Shown::Keyboard(Message::Change(shown, change));
        let mut rows: Vec<View<Shown>> = if sources.is_empty() {
            vec![
                action_row(
                    style,
                    gettext("System Default"),
                    gettext("The layout the session was started with"),
                    [],
                    [],
                    None,
                )
                .key("default"),
            ]
        } else {
            sources
                .iter()
                .enumerate()
                .map(|(index, source)| {
                    let mut suffixes = Vec::new();
                    if index > 0 {
                        suffixes.push(row_button(
                            "go-up-symbolic",
                            &gettext("Move Up"),
                            change(Rc::new(move |sources| sources.swap(index - 1, index))),
                        ));
                    }
                    suffixes.push(row_button(
                        "list-remove-symbolic",
                        &gettext("Remove"),
                        change(Rc::new(move |sources| {
                            sources.remove(index);
                        })),
                    ));
                    action_row(style, self.describe(source), "", [], suffixes, None)
                        .key(source.clone())
                })
                .collect()
        };
        rows.push(
            button_row(
                style,
                Some("list-add-symbolic"),
                gettext("Add Input Source…"),
                Shown::Keyboard(Message::Adding),
            )
            .key("add"),
        );
        preferences_group(
            gettext("Input Sources"),
            gettext(
                "The first one is where every session starts. Super+Space moves to the next, \
                 Shift+Super+Space back.",
            ),
            None,
            [boxed_list(style, false, None, rows)],
        )
        .key("sources")
    }

    fn typing_group(ui: &Ui, style: &Style, keys: &gio::Settings) -> View<Shown> {
        let repeat = keys.boolean("repeat");
        let expanded = ui.is_expanded(REPEAT);
        let enable = if repeat {
            Shown::Write(keys.clone(), "repeat", false.to_variant())
        } else {
            Shown::Both(Rc::from([
                Shown::Write(keys.clone(), "repeat", true.to_variant()),
                Shown::Expand(REPEAT.to_owned(), true),
            ]))
        };
        let row = expander_row(
            style,
            gettext("Repeat Keys"),
            gettext("A held key types again and again"),
            [],
            expanded,
            Shown::Expand(REPEAT.to_owned(), !expanded),
            Some((repeat, enable)),
            [
                milliseconds(ui, style, keys, "delay", gettext("Delay"), DELAY, false),
                // The key holds the time between repeats; faster is to the
                // right.
                milliseconds(
                    ui,
                    style,
                    keys,
                    "repeat-interval",
                    gettext("Speed"),
                    INTERVAL,
                    true,
                ),
            ],
        )
        .key(REPEAT);
        preferences_group(
            gettext("Typing"),
            "",
            None,
            [boxed_list(style, false, None, [row])],
        )
        .key("typing")
    }
}

impl Page for Keyboard {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::Keyboard(message) => message,
            Shown::Escape => &Message::Close,
            _ => return,
        };
        match message {
            Message::Change(shown, change) => {
                // Read again, as it may have changed since it was shown.
                let mut sources = self.sources();
                if let Some(settings) = &self.sources
                    && sources.len() == *shown
                {
                    change(&mut sources);
                    write(settings, "sources", &sources.to_variant());
                }
            }
            Message::Adding => self.adding = Some(String::new()),
            Message::Search(text) => {
                if let Some(search) = &mut self.adding {
                    search.clone_from(text);
                }
            }
            Message::Add(id) => {
                if let Some(settings) = &self.sources {
                    let mut sources = self.sources();
                    sources.push(("xkb".to_owned(), id.clone()));
                    write(settings, "sources", &sources.to_variant());
                }
                self.adding = None;
            }
            Message::Close => self.adding = None,
            Message::Forget(word) => {
                if let Some(settings) = &self.on_screen {
                    let words: Vec<String> = own_words(settings)
                        .into_iter()
                        .filter(|kept| kept != word)
                        .collect();
                    write(settings, "words", &words.to_variant());
                }
            }
        }
    }

    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let mut groups = Vec::new();
        if self.sources.is_some() {
            groups.push(self.sources_group(style));
        }
        if let Some(keys) = &self.keys {
            groups.push(Self::typing_group(ui, style, keys));
        }
        let mut on_screen = Vec::new();
        if let Some(behaviour) = &self.behaviour {
            on_screen.push(switch(
                style,
                behaviour,
                "on-screen-keyboard-opens",
                gettext("Open Automatically"),
                gettext("Comes up when a text field is touched"),
            ));
        }
        if let Some(keyboard) = &self.on_screen {
            on_screen.push(switch(
                style,
                keyboard,
                "number-row",
                gettext("Number Row"),
                gettext(
                    "Digits over the letters. Without it, a long press on the top row of \
                     letters types them",
                ),
            ));
            on_screen.extend([
                switch(
                    style,
                    keyboard,
                    "glide",
                    gettext("Glide Typing"),
                    gettext("A finger moving across the letters types a word"),
                ),
                switch(
                    style,
                    keyboard,
                    "glide-trail",
                    gettext("Glide Trail"),
                    gettext("A line follows the gliding finger"),
                ),
                switch(
                    style,
                    keyboard,
                    "completions",
                    gettext("Word Suggestions"),
                    gettext("Words a typed one may become, over the keys"),
                ),
                switch(
                    style,
                    keyboard,
                    "autocorrect",
                    gettext("Autocorrect"),
                    gettext("Space corrects a mistyped word, Backspace puts it back"),
                ),
            ]);
        }
        if !on_screen.is_empty() {
            groups
                .push(group(style, gettext("On-Screen Keyboard"), "", on_screen).key("on-screen"));
        }
        if let Some(keyboard) = &self.on_screen {
            groups.extend(own_words_group(style, keyboard));
        }
        preferences_page(groups)
    }

    fn dialog(&self, _: &Ui, style: &Style) -> Option<View<Shown>> {
        let search = self.adding.as_ref()?;
        let offered = self.offered(search);
        let first = offered.first().map(|(_, id)| (*id).to_owned());
        let list = column(offered.into_iter().map(|(description, id)| {
            overlay([label(description)
                .ellipsize()
                .align(Align::Start, Align::Center)
                .margin(Sides {
                    left: 12.0,
                    right: 12.0,
                    ..Sides::default()
                })])
            .least(0.0, LAYOUT)
            .radius(8.0)
            .hovered_fill(Paint::Current(0.05))
            .pressed_fill(Paint::Current(0.1))
            .on_press(Shown::Keyboard(Message::Add(id.to_owned())))
            .key(id.to_owned())
        }))
        .arrows();
        let content = column([
            search_entry(search, gettext("Search layouts"), |text| {
                Shown::Keyboard(Message::Search(text))
            })
            .key("search"),
            scroll(Axis::Down, list).expand(true, true).key("list"),
        ])
        .spacing(6.0)
        .margin(Sides::all(6.0))
        .least(0.0, ADD_HEIGHT)
        // Enter takes the first match of all that was typed.
        .on_key(move |keystroke| {
            let entered =
                keystroke.pressed && matches!(keystroke.keysym, Keysym::Return | Keysym::KP_Enter);
            entered
                .then(|| first.clone())
                .flatten()
                .map(|id| Shown::Keyboard(Message::Add(id)))
        });
        Some(dialog(
            style,
            gettext("Add Input Source"),
            ADD_WIDTH,
            Shown::Keyboard(Message::Close),
            content,
        ))
    }
}

fn own_words_group(style: &Style, keyboard: &gio::Settings) -> Option<View<Shown>> {
    let words = own_words(keyboard);
    if words.is_empty() {
        return None;
    }
    let rows = words.into_iter().map(|word| {
        action_row(
            style,
            word.clone(),
            "",
            [],
            [row_button(
                "list-remove-symbolic",
                &gettext("Remove"),
                Shown::Keyboard(Message::Forget(word.clone())),
            )],
            None,
        )
        .key(word)
    });
    Some(
        group(
            style,
            gettext("Your Words"),
            gettext(
                "Held on the words over the on-screen keys to keep them. They are glided, \
                 suggested and left uncorrected in every language.",
            ),
            rows,
        )
        .key("words"),
    )
}

fn own_words(keyboard: &gio::Settings) -> Vec<String> {
    keyboard
        .strv("words")
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn milliseconds(
    ui: &Ui,
    style: &Style,
    settings: &gio::Settings,
    key: &'static str,
    title: String,
    (lower, upper): (f64, f64),
    inverted: bool,
) -> View<Shown> {
    let share = (f64::from(settings.uint(key)) - lower) / (upper - lower);
    let share = if inverted { 1.0 - share } else { share };
    #[expect(clippy::cast_possible_truncation, reason = "a share of a slider")]
    let share = share.clamp(0.0, 1.0) as f32;
    let written = settings.clone();
    action_row(
        style,
        title,
        "",
        [],
        [slider(style, share, ui.is_held(key), move |share, held| {
            let share = f64::from(share);
            let share = if inverted { 1.0 - share } else { share };
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "milliseconds within the slider's range"
            )]
            let value = (lower + share * (upper - lower)).round() as u32;
            Shown::Slide(written.clone(), key, value.to_variant(), held)
        })
        .least(SCALE, 0.0)],
        None,
    )
    .key(key)
}

#[derive(Deserialize)]
struct Registry {
    #[serde(rename = "layoutList")]
    layouts: LayoutList,
}

#[derive(Deserialize)]
struct LayoutList {
    #[serde(default)]
    layout: Vec<Layout>,
}

#[derive(Deserialize)]
struct Layout {
    #[serde(rename = "configItem")]
    item: ConfigItem,
    #[serde(rename = "variantList", default)]
    variants: Option<VariantList>,
}

#[derive(Deserialize)]
struct VariantList {
    #[serde(default)]
    variant: Vec<Variant>,
}

#[derive(Deserialize)]
struct Variant {
    #[serde(rename = "configItem")]
    item: ConfigItem,
}

#[derive(Deserialize)]
struct ConfigItem {
    name: String,
    description: String,
}

fn known_layouts() -> HashMap<String, String> {
    let root = std::env::var_os("XKB_CONFIG_ROOT")
        .map_or_else(|| PathBuf::from("/usr/share/X11/xkb"), PathBuf::from);
    let rules = root.join("rules/evdev.xml");
    read_layouts(&rules).unwrap_or_else(|error| {
        tracing::warn!("cannot read the layouts in {}: {error}", rules.display());
        HashMap::new()
    })
}

#[derive(Debug, thiserror::Error)]
enum RulesError {
    #[error(transparent)]
    Read(#[from] std::io::Error),
    #[error(transparent)]
    Parse(#[from] quick_xml::DeError),
}

fn read_layouts(rules: &Path) -> Result<HashMap<String, String>, RulesError> {
    let registry: Registry = quick_xml::de::from_str(&std::fs::read_to_string(rules)?)?;
    Ok(parse_layouts(registry))
}

fn parse_layouts(registry: Registry) -> HashMap<String, String> {
    let mut layouts = HashMap::new();
    for layout in registry.layouts.layout {
        for variant in layout.variants.map(|list| list.variant).unwrap_or_default() {
            layouts.insert(
                format!("{}+{}", layout.item.name, variant.item.name),
                variant.item.description,
            );
        }
        layouts.insert(layout.item.name, layout.item.description);
    }
    layouts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_and_their_variants_are_known_by_their_ids() {
        let registry = r#"<?xml version="1.0" encoding="UTF-8"?>
            <!DOCTYPE xkbConfigRegistry SYSTEM "xkb.dtd">
            <xkbConfigRegistry version="1.1">
              <modelList><model><configItem><name>pc105</name>
                <description>Generic 105-key PC</description></configItem></model></modelList>
              <layoutList>
                <layout>
                  <configItem><name>gr</name><shortDescription>el</shortDescription>
                    <description>Greek</description>
                    <languageList><iso639Id>gre</iso639Id></languageList></configItem>
                  <variantList>
                    <variant><configItem><name>simple</name>
                      <description>Greek (simple)</description></configItem></variant>
                  </variantList>
                </layout>
                <layout>
                  <configItem><name>us</name><description>English (US) &amp; more</description></configItem>
                </layout>
              </layoutList>
            </xkbConfigRegistry>"#;
        let layouts = parse_layouts(quick_xml::de::from_str(registry).unwrap());
        assert_eq!(layouts["gr"], "Greek");
        assert_eq!(layouts["gr+simple"], "Greek (simple)");
        assert_eq!(layouts["us"], "English (US) & more");
        assert_eq!(layouts.len(), 3);
    }
}

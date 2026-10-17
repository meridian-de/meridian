//! Keyboard layouts, in the order the session goes through them, key
//! repeat, and the on-screen keyboard's row of digits.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
};

use adw::prelude::*;
use meridian_i18n::gettext;
use serde::Deserialize;

use crate::rows::{builder, installed_settings, object, write};

type Source = (String, String);

struct Keyboard {
    settings: gio::Settings,
    page: gtk::Widget,
    list: gtk::ListBox,
    add: adw::ButtonRow,
    layouts: HashMap<String, String>,
}

pub fn page() -> gtk::Widget {
    let builder = builder("keyboard");
    let page: gtk::Widget = object(&builder, "page");
    let list: gtk::ListBox = object(&builder, "sources");
    match installed_settings("org.gnome.desktop.input-sources") {
        Some(settings) => {
            let keyboard = Rc::new(Keyboard {
                settings,
                page: page.clone(),
                list,
                add: object(&builder, "add_source"),
                layouts: known_layouts(),
            });
            let weak = Rc::downgrade(&keyboard);
            keyboard
                .settings
                .connect_changed(Some("sources"), move |_, _| {
                    if let Some(keyboard) = weak.upgrade() {
                        keyboard.show_sources();
                    }
                });
            keyboard.show_sources();
            // The row keeps the rest for as long as the page is shown.
            let keeper = Rc::clone(&keyboard);
            keyboard
                .add
                .connect_activated(move |_| keeper.choose_source());
        }
        None => {
            if let Some(group) = list.ancestor(adw::PreferencesGroup::static_type()) {
                group.set_visible(false);
            }
        }
    }

    match installed_settings("org.gnome.desktop.peripherals.keyboard") {
        Some(settings) => {
            settings
                .bind(
                    "repeat",
                    &object::<adw::ExpanderRow>(&builder, "repeat_keys"),
                    "enable-expansion",
                )
                .build();
            for (key, id) in [
                ("delay", "repeat_delay"),
                ("repeat-interval", "repeat_speed"),
            ] {
                settings
                    .bind(
                        key,
                        &object::<gtk::Scale>(&builder, id).adjustment(),
                        "value",
                    )
                    .build();
            }
        }
        None => object::<gtk::Widget>(&builder, "typing_group").set_visible(false),
    }

    match installed_settings("org.meridian.keyboard") {
        Some(settings) => settings
            .bind(
                "number-row",
                &object::<adw::SwitchRow>(&builder, "number_row"),
                "active",
            )
            .build(),
        None => object::<gtk::Widget>(&builder, "on_screen_group").set_visible(false),
    }
    match installed_settings("org.meridian.behaviour") {
        Some(settings) => settings
            .bind(
                "on-screen-keyboard-opens",
                &object::<adw::SwitchRow>(&builder, "opens_row"),
                "active",
            )
            .build(),
        None => object::<gtk::Widget>(&builder, "opens_row").set_visible(false),
    }
    page
}

impl Keyboard {
    fn sources(&self) -> Vec<Source> {
        self.settings.get("sources")
    }

    fn set_sources(&self, sources: &[Source]) {
        write(&self.settings, "sources", &sources.to_variant());
    }

    fn describe<'a>(&'a self, (kind, id): &'a Source) -> &'a str {
        match self.layouts.get(id) {
            Some(description) if kind == "xkb" => description,
            _ => id,
        }
    }

    fn show_sources(self: &Rc<Self>) {
        let mut child = self.list.first_child();
        while let Some(row) = child {
            child = row.next_sibling();
            if row != *self.add.upcast_ref::<gtk::Widget>() {
                self.list.remove(&row);
            }
        }

        let sources = self.sources();
        if sources.is_empty() {
            let row = adw::ActionRow::builder()
                .title(gettext("System Default"))
                .subtitle(gettext("The layout the session was started with"))
                .build();
            self.list.insert(&row, 0);
            return;
        }
        for (index, source) in sources.iter().enumerate() {
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(self.describe(source))
                .build();
            if index > 0 {
                row.add_suffix(&self.source_button(
                    "go-up-symbolic",
                    &gettext("Move Up"),
                    move |sources| {
                        sources.swap(index - 1, index);
                    },
                ));
            }
            row.add_suffix(&self.source_button(
                "list-remove-symbolic",
                &gettext("Remove"),
                move |sources| {
                    sources.remove(index);
                },
            ));
            self.list
                .insert(&row, i32::try_from(index).unwrap_or(i32::MAX));
        }
    }

    fn source_button(
        self: &Rc<Self>,
        icon: &str,
        tooltip: &str,
        change: impl Fn(&mut Vec<Source>) + 'static,
    ) -> gtk::Button {
        let button = gtk::Button::builder()
            .icon_name(icon)
            .tooltip_text(tooltip)
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let (weak, shown) = (Rc::downgrade(self), self.sources().len());
        button.connect_clicked(move |_| {
            if let Some(keyboard) = weak.upgrade() {
                let mut sources = keyboard.sources();
                if sources.len() == shown {
                    change(&mut sources);
                    keyboard.set_sources(&sources);
                }
            }
        });
        button
    }

    fn choose_source(self: &Rc<Self>) {
        let builder = builder("add-source");
        let dialog: adw::Dialog = object(&builder, "dialog");
        let search: gtk::SearchEntry = object(&builder, "search");
        let view: gtk::ListView = object(&builder, "layouts");

        let current = self.sources();
        let mut offered: Vec<(&str, &str)> = self
            .layouts
            .iter()
            .filter(|(id, _)| {
                !current
                    .iter()
                    .any(|(kind, known)| kind == "xkb" && known == *id)
            })
            .map(|(id, description)| (description.as_str(), id.as_str()))
            .collect();
        offered.sort_unstable();
        let ids = gtk::StringList::new(&offered.iter().map(|(_, id)| *id).collect::<Vec<_>>());

        let describe = {
            let keyboard = Rc::downgrade(self);
            move |item: &glib::Object| -> String {
                let id = item
                    .downcast_ref::<gtk::StringObject>()
                    .map(gtk::StringObject::string)
                    .unwrap_or_default();
                keyboard
                    .upgrade()
                    .and_then(|keyboard| keyboard.layouts.get(id.as_str()).cloned())
                    .unwrap_or_else(|| id.into())
            }
        };
        let filter = gtk::CustomFilter::new({
            let (search, describe) = (search.downgrade(), describe.clone());
            move |item| {
                let text = search
                    .upgrade()
                    .map(|search| search.text().to_lowercase())
                    .unwrap_or_default();
                describe(item).to_lowercase().contains(&text)
            }
        });
        // Every keystroke rather than a pause after them, so that Enter right
        // after typing takes the first match of all that was typed.
        search.connect_changed({
            let filter = filter.downgrade();
            move |_| {
                if let Some(filter) = filter.upgrade() {
                    filter.changed(gtk::FilterChange::Different);
                }
            }
        });
        let shown = gtk::FilterListModel::new(Some(ids), Some(filter));

        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let label = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            item.downcast_ref::<gtk::ListItem>()
                .expect("a list item")
                .set_child(Some(&label));
        });
        factory.connect_bind(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
            if let (Some(label), Some(layout)) =
                (item.child().and_downcast::<gtk::Label>(), item.item())
            {
                label.set_text(&describe(&layout));
            }
        });
        view.set_model(Some(&gtk::NoSelection::new(Some(shown.clone()))));
        view.set_factory(Some(&factory));

        let add = {
            let (keyboard, dialog) = (Rc::downgrade(self), dialog.downgrade());
            move |position: u32| {
                let id = shown
                    .item(position)
                    .and_downcast::<gtk::StringObject>()
                    .map(|id| id.string());
                if let (Some(id), Some(keyboard), Some(dialog)) =
                    (id, keyboard.upgrade(), dialog.upgrade())
                {
                    let mut sources = keyboard.sources();
                    sources.push(("xkb".to_owned(), id.into()));
                    keyboard.set_sources(&sources);
                    dialog.close();
                }
            }
        };
        let activate = add.clone();
        view.connect_activate(move |_, position| activate(position));
        // Enter in the search takes the first match.
        search.connect_activate(move |_| add(0));

        dialog.present(Some(&self.page));
        search.grab_focus();
    }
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

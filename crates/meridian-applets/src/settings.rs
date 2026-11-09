//! The settings of each applet placed, as its kind lists them: a city for
//! a clock, what a program's manifest asks for. Kept by instance, so that
//! two of a kind each have their own.

use std::collections::HashMap;

use gio::prelude::*;
use glib::Variant;
use meridian_i18n::gettext;

/// The settings of every instance, by instance.
pub const APPLET_SETTINGS: &str = "applet-settings";

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Text,
    Switch,
    /// A whole number between the two.
    Number(i32, i32),
    /// One of these values, each with the name shown for it.
    Choice(Vec<(String, String)>),
    /// As "#rrggbb".
    Color,
    /// The path of a file, or of a folder, chosen among those `filters`
    /// match when there are any: globs, or MIME types, which have a slash.
    File {
        folder: bool,
        filters: Vec<String>,
    },
    /// A time zone identifier, such as "Asia/Tokyo"; empty for the local
    /// time.
    TimeZone,
    /// A password or a token, kept in the keyring. What is kept here only
    /// changes each time one is kept there, empty while none is, so that
    /// the shell hears of it.
    Secret,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub key: String,
    pub name: String,
    pub kind: Kind,
    /// A string, a boolean or a 32-bit integer, as the kind keeps.
    pub default: Variant,
}

impl Setting {
    /// The setting the key file group `[Setting <key>]` of a manifest
    /// describes, its names translated as the locale has them.
    pub fn read(keyfile: &glib::KeyFile, group: &str) -> Option<Self> {
        let key = group.strip_prefix("Setting ")?.trim().to_owned();
        let string = |name: &str| keyfile.string(group, name).ok().map(String::from);
        let default = string("Default").unwrap_or_default();
        let kind = match string("Type")?.as_str() {
            "text" => Kind::Text,
            "switch" => Kind::Switch,
            "number" => {
                let min = keyfile.integer(group, "Min").unwrap_or(0);
                let max = keyfile.integer(group, "Max").unwrap_or(100);
                Kind::Number(min.min(max), min.max(max))
            }
            "choice" => {
                let values = keyfile.string_list(group, "Choices").ok()?;
                let names = keyfile.locale_string_list(group, "ChoiceNames", None).ok();
                Kind::Choice(
                    values
                        .iter()
                        .enumerate()
                        .map(|(index, value)| {
                            let name = names
                                .as_ref()
                                .and_then(|names| names.get(index))
                                .map_or_else(|| value.to_string(), ToString::to_string);
                            (value.to_string(), name)
                        })
                        .collect(),
                )
            }
            "color" => Kind::Color,
            "file" => Kind::File {
                folder: keyfile.boolean(group, "Folder").unwrap_or(false),
                filters: keyfile
                    .string_list(group, "Filters")
                    .map(|filters| filters.iter().map(ToString::to_string).collect())
                    .unwrap_or_default(),
            },
            "timezone" => Kind::TimeZone,
            "secret" => Kind::Secret,
            _ => return None,
        };
        let default = match &kind {
            Kind::Switch => (default == "true").to_variant(),
            Kind::Number(min, max) => default
                .parse::<i32>()
                .unwrap_or(*min)
                .clamp(*min, *max)
                .to_variant(),
            Kind::Choice(choices) if !choices.iter().any(|(value, _)| *value == default) => choices
                .first()
                .map(|(value, _)| value.clone())
                .unwrap_or_default()
                .to_variant(),
            Kind::Secret => "".to_variant(),
            _ => default.to_variant(),
        };
        Some(Self {
            name: keyfile
                .locale_string(group, "Name", None)
                .map_or_else(|_| key.clone(), String::from),
            key,
            kind,
            default,
        })
    }

    /// What is wrong with the group `[Setting <key>]` of a manifest: why
    /// [`Setting::read`] leaves it out, or what it reads otherwise than
    /// written.
    pub fn faults(keyfile: &glib::KeyFile, group: &str) -> Vec<SettingFault> {
        let Some(key) = group.strip_prefix("Setting ") else {
            return Vec::new();
        };
        if key.trim().is_empty() {
            return vec![SettingFault::NoKey];
        }
        let string = |name: &str| keyfile.string(group, name).ok().map(String::from);
        let Some(kind) = string("Type") else {
            return vec![SettingFault::NoType];
        };
        let mut faults = Vec::new();
        let whole = |name: &'static str, faults: &mut Vec<SettingFault>| {
            let written = string(name)?;
            let number = written.trim().parse::<i32>().ok();
            if number.is_none() {
                faults.push(SettingFault::NotWhole(name, written));
            }
            number
        };
        let default = string("Default").filter(|default| !default.is_empty());
        let taken = match kind.as_str() {
            "text" | "file" | "timezone" => true,
            "switch" => default
                .as_deref()
                .is_none_or(|default| ["true", "false"].contains(&default)),
            "number" => {
                let min = whole("Min", &mut faults).unwrap_or(0);
                let max = whole("Max", &mut faults).unwrap_or(100);
                default.as_deref().is_none_or(|default| {
                    default
                        .parse::<i32>()
                        .is_ok_and(|number| (min.min(max)..=min.max(max)).contains(&number))
                })
            }
            "choice" => match keyfile.string_list(group, "Choices") {
                Ok(choices) if !choices.is_empty() => {
                    if let Ok(names) = keyfile.locale_string_list(group, "ChoiceNames", None)
                        && names.len() != choices.len()
                    {
                        faults.push(SettingFault::ChoiceNames(names.len(), choices.len()));
                    }
                    default
                        .as_deref()
                        .is_none_or(|default| choices.iter().any(|choice| choice == default))
                }
                _ => return vec![SettingFault::NoChoices],
            },
            "color" => default.as_deref().is_none_or(|default| {
                default.strip_prefix('#').is_some_and(|hex| {
                    hex.len() == 6 && hex.chars().all(|digit| digit.is_ascii_hexdigit())
                })
            }),
            "secret" => default.is_none(),
            _ => return vec![SettingFault::Type(kind)],
        };
        if !taken && let Some(default) = default {
            faults.push(SettingFault::Default(default));
        }
        faults
    }

    fn takes(&self, value: &Variant) -> bool {
        match &self.kind {
            Kind::Switch => value.get::<bool>().is_some(),
            Kind::Number(min, max) => value
                .get::<i32>()
                .is_some_and(|number| (*min..=*max).contains(&number)),
            Kind::Choice(choices) => value
                .str()
                .is_some_and(|chosen| choices.iter().any(|(choice, _)| choice == chosen)),
            _ => value.str().is_some(),
        }
    }
}

/// What is wrong with a setting a manifest describes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingFault {
    #[error("it names no key")]
    NoKey,
    #[error("it has no Type, so it is left out")]
    NoType,
    #[error(
        "its Type {0:?} is none of text, switch, number, choice, color, file, timezone and \
         secret, so it is left out"
    )]
    Type(String),
    #[error("it is a choice with no Choices, so it is left out")]
    NoChoices,
    #[error("it names {0} choices of {1}")]
    ChoiceNames(usize, usize),
    #[error("its {0} {1:?} is not a whole number")]
    NotWhole(&'static str, String),
    #[error("its Default {0:?} is not one it takes")]
    Default(String),
}

/// The settings of the applets that come with the shell, by kind.
pub fn built_in(kind: &str) -> Vec<Setting> {
    match kind {
        "clock" => vec![Setting {
            key: "timezone".to_owned(),
            name: gettext("City"),
            kind: Kind::TimeZone,
            default: "".to_variant(),
        }],
        "system-monitor" => {
            let mut settings = vec![Setting {
                key: "shown-as".to_owned(),
                name: gettext("Shown As"),
                kind: Kind::Choice(vec![
                    ("numbers".to_owned(), gettext("Numbers")),
                    ("graphs".to_owned(), gettext("Graphs")),
                ]),
                default: "numbers".to_variant(),
            }];
            settings.push(switch("labels", gettext("Show Labels"), true));
            settings.extend(
                [
                    ("cpu", gettext("Processor"), true),
                    ("memory", gettext("Memory"), true),
                    ("gpu", gettext("Graphics"), true),
                    ("vram", gettext("Video Memory"), false),
                    ("temperature", gettext("Temperature"), false),
                    ("network", gettext("Network"), false),
                ]
                .map(|(key, name, on)| switch(key, name, on)),
            );
            settings
        }
        "space" => vec![
            Setting {
                key: SPACE_WIDTH.to_owned(),
                name: gettext("Width"),
                kind: Kind::Number(0, 200),
                default: 16.to_variant(),
            },
            Setting {
                key: SPACE_UNIT.to_owned(),
                name: gettext("Measured In"),
                kind: Kind::Choice(vec![
                    ("pixels".to_owned(), gettext("Pixels")),
                    ("percent".to_owned(), gettext("Percent of the Display")),
                ]),
                default: "pixels".to_variant(),
            },
        ],
        "now-playing" => vec![
            switch("visualizer", gettext("Moving Bars"), true),
            switch("cover-color", gettext("Colored by the Cover"), true),
            switch("always-shown", gettext("Shown While Nothing Plays"), false),
        ],
        _ => Vec::new(),
    }
}

const SPACE_WIDTH: &str = "width";
const SPACE_UNIT: &str = "unit";
/// The most of a display's length one Space takes, so that what is beside
/// it keeps some room.
const SPACE_MOST_PERCENT: i32 = 50;

/// How wide a Space is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceWidth {
    Pixels(i32),
    /// Of the display's length along the bar or the dock it is on.
    Percent(i32),
}

impl SpaceWidth {
    /// The width of the Space `instance`, as `settings` keep it.
    pub fn of(settings: &gio::Settings, instance: &str) -> Self {
        let values = values(settings, instance, &built_in("space"));
        let value = |key: &str| {
            values
                .iter()
                .find(|(kept, _)| kept == key)
                .map(|(_, value)| value.clone())
        };
        let width = value(SPACE_WIDTH)
            .and_then(|width| width.get::<i32>())
            .unwrap_or_default();
        if value(SPACE_UNIT)
            .and_then(|unit| unit.get::<String>())
            .as_deref()
            == Some("percent")
        {
            Self::Percent(width.min(SPACE_MOST_PERCENT))
        } else {
            Self::Pixels(width)
        }
    }

    /// How many pixels it takes on a display `length` pixels long along
    /// what it is on.
    pub fn along(self, length: f32) -> f32 {
        match self {
            #[expect(clippy::cast_precision_loss, reason = "a few hundred pixels")]
            Self::Pixels(pixels) => pixels as f32,
            #[expect(clippy::cast_precision_loss, reason = "a share of a hundred")]
            Self::Percent(percent) => (length * percent as f32 / 100.0).round(),
        }
    }
}

fn switch(key: &str, name: String, on: bool) -> Setting {
    Setting {
        key: key.to_owned(),
        name,
        kind: Kind::Switch,
        default: on.to_variant(),
    }
}

/// What `instance` keeps, by key.
pub fn kept(settings: &gio::Settings, instance: &str) -> HashMap<String, Variant> {
    settings
        .value(APPLET_SETTINGS)
        .get::<HashMap<String, HashMap<String, Variant>>>()
        .unwrap_or_default()
        .remove(instance)
        .unwrap_or_default()
}

/// The value of each of `specs` for `instance`: what it keeps where that is
/// one the setting takes, else the default.
pub fn values(
    settings: &gio::Settings,
    instance: &str,
    specs: &[Setting],
) -> Vec<(String, Variant)> {
    let kept = kept(settings, instance);
    specs
        .iter()
        .map(|spec| {
            let value = kept
                .get(&spec.key)
                .filter(|value| spec.takes(value))
                .cloned()
                .unwrap_or_else(|| spec.default.clone());
            (spec.key.clone(), value)
        })
        .collect()
}

/// The value of each setting of the built-in applet `instance` is of, as
/// `panel` keeps them, or the defaults without it.
pub fn built_in_values(panel: Option<&gio::Settings>, instance: &str) -> Vec<(String, Variant)> {
    let specs = built_in(crate::kind(instance));
    match panel {
        Some(panel) => values(panel, instance, &specs),
        None => specs
            .into_iter()
            .map(|spec| (spec.key, spec.default))
            .collect(),
    }
}

/// `values` as a program is told them, in JSON: strings, booleans and
/// numbers.
pub fn json(values: &[(String, Variant)]) -> serde_json::Value {
    let settings = values.iter().map(|(key, value)| {
        let value = if let Some(flag) = value.get::<bool>() {
            serde_json::Value::from(flag)
        } else if let Some(number) = value.get::<i32>() {
            serde_json::Value::from(number)
        } else {
            serde_json::Value::from(value.str().unwrap_or_default())
        };
        (key.clone(), value)
    });
    serde_json::Value::Object(settings.collect())
}

/// The value of `key` among `values`.
pub fn find<'a>(values: &'a [(String, Variant)], key: &str) -> Option<&'a Variant> {
    values
        .iter()
        .find(|(kept, _)| kept == key)
        .map(|(_, value)| value)
}

/// Keeps `value` as the setting `key` of `instance`.
pub fn set(settings: &gio::Settings, instance: &str, key: &str, value: &Variant) {
    change(settings, |all| {
        all.entry(instance.to_owned())
            .or_default()
            .insert(key.to_owned(), value.clone());
    });
}

/// Forgets what `instance` kept, its settings, its secrets and its
/// folders, once it is no longer placed.
pub fn forget(settings: &gio::Settings, instance: &str) {
    let kept_secrets = kept(settings, instance).values().any(|value| {
        value
            .str()
            .is_some_and(|marked| marked.starts_with(SECRET_KEPT))
    });
    change(settings, |all| {
        all.remove(instance);
    });
    crate::folders::delete(instance);
    if kept_secrets {
        let instance = instance.to_owned();
        glib::spawn_future_local(async move {
            if let Err(error) = crate::secrets::delete(&instance, None).await {
                tracing::warn!("the secrets of {instance} stay in the keyring: {error}");
            }
        });
    }
}

/// How what is kept for a secret setting starts while the keyring keeps
/// one.
pub const SECRET_KEPT: &str = "kept ";

/// What is kept for a secret setting once the keyring keeps a new one: a
/// mark of when, never the secret.
pub fn secret_kept() -> Variant {
    let now = glib::real_time();
    format!("{SECRET_KEPT}{now}").to_variant()
}

fn change(
    settings: &gio::Settings,
    change: impl FnOnce(&mut HashMap<String, HashMap<String, Variant>>),
) {
    let mut all = settings
        .value(APPLET_SETTINGS)
        .get::<HashMap<String, HashMap<String, Variant>>>()
        .unwrap_or_default();
    change(&mut all);
    if let Err(error) = settings.set_value(APPLET_SETTINGS, &all.to_variant()) {
        tracing::warn!("keeping the applets' settings: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(group: &str) -> Option<Setting> {
        let keyfile = glib::KeyFile::new();
        keyfile
            .load_from_data(group, glib::KeyFileFlags::NONE)
            .expect("a key file");
        let name = keyfile.groups().first()?.to_string();
        Setting::read(&keyfile, &name)
    }

    fn panel(directory: &std::path::Path) -> gio::Settings {
        let status = std::process::Command::new("glib-compile-schemas")
            .arg("--targetdir")
            .arg(directory)
            .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data"))
            .status()
            .expect("glib-compile-schemas runs");
        assert!(status.success());
        let schema = gio::SettingsSchemaSource::from_directory(directory, None, false)
            .expect("the schemas compiled")
            .lookup(crate::PANEL_SCHEMA, false)
            .expect("the panel's schema");
        gio::Settings::new_full(&schema, Some(&gio::memory_settings_backend_new()), None)
    }

    #[test]
    fn a_space_is_as_wide_as_set_in_pixels_or_as_a_share_of_the_display() {
        let directory = tempfile::tempdir().unwrap();
        let panel = panel(directory.path());
        assert_eq!(SpaceWidth::of(&panel, "space"), SpaceWidth::Pixels(16));
        let kept = glib::Variant::parse(
            None,
            "{'space#2': {'width': <10>, 'unit': <'percent'>}, \
             'space#3': {'width': <80>, 'unit': <'percent'>}}",
        )
        .unwrap();
        panel.set_value(APPLET_SETTINGS, &kept).unwrap();
        assert_eq!(SpaceWidth::of(&panel, "space#2"), SpaceWidth::Percent(10));
        assert_eq!(SpaceWidth::of(&panel, "space#3"), SpaceWidth::Percent(50));
        assert!((SpaceWidth::Percent(10).along(1200.0) - 120.0).abs() < f32::EPSILON);
        assert!((SpaceWidth::Pixels(16).along(1200.0) - 16.0).abs() < f32::EPSILON);
    }

    #[test]
    fn a_setting_is_typed_with_a_default_of_its_type() {
        let units = read(
            "[Setting units]\nType=choice\nName=Units\nChoices=metric;imperial;\n\
             ChoiceNames=Metric;Imperial;\nDefault=imperial\n",
        )
        .expect("a setting");
        assert_eq!(units.key, "units");
        assert_eq!(
            units.kind,
            Kind::Choice(vec![
                ("metric".to_owned(), "Metric".to_owned()),
                ("imperial".to_owned(), "Imperial".to_owned())
            ])
        );
        assert_eq!(units.default, "imperial".to_variant());
        let every =
            read("[Setting every]\nType=number\nMin=5\nMax=60\nDefault=600\n").expect("a setting");
        assert_eq!(every.default, 60.to_variant());
        assert!(read("[Setting odd]\nType=sound\n").is_none());
    }

    fn faults(group: &str) -> Vec<SettingFault> {
        let keyfile = glib::KeyFile::new();
        keyfile
            .load_from_data(group, glib::KeyFileFlags::NONE)
            .expect("a key file");
        let name = keyfile.groups().first().expect("a group").to_string();
        Setting::faults(&keyfile, &name)
    }

    #[test]
    fn a_setting_left_out_or_read_otherwise_than_written_is_told_why() {
        assert_eq!(
            faults("[Setting units]\nType=choice\nChoices=metric;imperial;\nDefault=metric\n"),
            []
        );
        assert_eq!(
            faults("[Setting every]\nType=number\nMin=5\nMax=60\nDefault=30\n"),
            []
        );
        assert_eq!(faults("[Setting odd]\nName=Odd\n"), [SettingFault::NoType]);
        assert_eq!(
            faults("[Setting odd]\nType=sound\n"),
            [SettingFault::Type("sound".to_owned())]
        );
        assert_eq!(
            faults("[Setting units]\nType=choice\n"),
            [SettingFault::NoChoices]
        );
        assert_eq!(
            faults(
                "[Setting units]\nType=choice\nChoices=metric;imperial;\nChoiceNames=Metric;\n\
                 Default=kelvin\n"
            ),
            [
                SettingFault::ChoiceNames(1, 2),
                SettingFault::Default("kelvin".to_owned())
            ]
        );
        assert_eq!(
            faults("[Setting every]\nType=number\nMin=five\nMax=60\nDefault=600\n"),
            [
                SettingFault::NotWhole("Min", "five".to_owned()),
                SettingFault::Default("600".to_owned())
            ]
        );
        assert_eq!(
            faults("[Setting every]\nType=number\nMin=60\nMax=5\nDefault=10\n"),
            []
        );
        assert_eq!(
            faults("[Setting on]\nType=switch\nDefault=yes\n"),
            [SettingFault::Default("yes".to_owned())]
        );
        assert_eq!(
            faults("[Setting tint]\nType=color\nDefault=red\n"),
            [SettingFault::Default("red".to_owned())]
        );
        assert_eq!(
            faults("[Setting token]\nType=secret\nDefault=hunter2\n"),
            [SettingFault::Default("hunter2".to_owned())]
        );
    }

    #[test]
    fn a_file_setting_asks_for_a_file_or_a_folder_among_what_its_filters_match() {
        let picture =
            read("[Setting picture]\nType=file\nFilters=image/png;*.jpg;\n").expect("a setting");
        assert_eq!(
            picture.kind,
            Kind::File {
                folder: false,
                filters: vec!["image/png".to_owned(), "*.jpg".to_owned()]
            }
        );
        let folder = read("[Setting folder]\nType=file\nFolder=true\n").expect("a setting");
        assert_eq!(
            folder.kind,
            Kind::File {
                folder: true,
                filters: Vec::new()
            }
        );
    }

    #[test]
    fn a_number_whose_bounds_are_written_the_wrong_way_round_takes_them_in_order() {
        let every =
            read("[Setting every]\nType=number\nMin=60\nMax=5\nDefault=90\n").expect("a setting");
        assert_eq!(every.kind, Kind::Number(5, 60));
        assert_eq!(every.default, 60.to_variant());
    }

    #[test]
    fn a_value_kept_that_the_setting_does_not_take_is_its_default() {
        let every =
            read("[Setting every]\nType=number\nMin=5\nMax=60\nDefault=10\n").expect("a setting");
        assert!(every.takes(&30.to_variant()));
        assert!(!every.takes(&90.to_variant()));
        assert!(!every.takes(&"30".to_variant()));
    }
}

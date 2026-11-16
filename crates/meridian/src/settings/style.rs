//! `meridian style`: the look as the session's settings hold it, read and
//! set on the settings thread, as listing themes reads many files.

use gio::prelude::*;
use meridian_accent::NAMED;
use meridian_themes::{
    Theme, Wallpaper, cursor_themes, folders, gtk_themes, icon_themes, sound_themes,
};

use crate::control::{
    Response, StyleAsk, StyleChoice, StyleCursor, StyleInUse, StyleKind, StylePictures, StyleSide,
    Switch,
};

const INTERFACE: &str = "org.gnome.desktop.interface";
const APPEARANCE: &str = "org.meridian.appearance";
const BACKGROUND: &str = "org.gnome.desktop.background";

const COLOR_SCHEME: &str = "color-scheme";
const ACCENT_FROM_WALLPAPER: &str = "accent-from-wallpaper";
const CURSOR_LIGHT: &str = "cursor-theme-light";
const CURSOR_DARK: &str = "cursor-theme-dark";
const WALLPAPER_ACCENT: &str = "wallpaper";
const IN_USE: &str = "in use";
const LIGHT: &str = "light";
const DARK: &str = "dark";

pub(super) struct Keys {
    schemas: Option<gio::SettingsSchemaSource>,
    backend: Option<gio::SettingsBackend>,
    config: Option<meridian_config::Store>,
}

impl Keys {
    pub(super) fn new(
        schemas: Option<gio::SettingsSchemaSource>,
        backend: Option<gio::SettingsBackend>,
        config: Option<meridian_config::Store>,
    ) -> Self {
        Self {
            schemas,
            backend,
            config,
        }
    }

    fn config(&self) -> Result<&meridian_config::Store, String> {
        self.config
            .as_ref()
            .ok_or_else(|| "no settings files here".to_owned())
    }

    fn sound_theme(&self) -> Result<String, String> {
        Ok(self.config()?.get::<meridian_config::groups::Sound>().theme)
    }

    pub(super) fn answer(&self, ask: StyleAsk) -> Result<Response, String> {
        match ask {
            StyleAsk::InUse => self
                .in_use()
                .map(|in_use| Response::StyleInUse(Box::new(in_use))),
            StyleAsk::Go(switch) => self.go(switch),
            StyleAsk::Choices(kind) => self.choices(kind).map(Response::StyleChoices),
            StyleAsk::Pick(kind, name) => self.pick(kind, &name).map(|()| Response::Done),
            StyleAsk::Cursor { name, side, size } => self
                .cursor(name.as_deref(), side, size)
                .map(|()| Response::Done),
            StyleAsk::Wallpaper { name, side } => {
                self.wallpaper(&name, side).map(|()| Response::Done)
            }
        }
    }

    fn settings(&self, schema: &str, keys: &[&str]) -> Result<gio::Settings, String> {
        let found = self
            .schemas
            .as_ref()
            .and_then(|schemas| schemas.lookup(schema, true))
            .filter(|found| keys.iter().all(|key| found.has_key(key)))
            .ok_or_else(|| {
                format!("settings schema {schema} is not installed or lacks {keys:?}")
            })?;
        Ok(gio::Settings::new_full(&found, self.backend.as_ref(), None))
    }

    fn interface(&self, key: &str) -> Result<gio::Settings, String> {
        self.settings(INTERFACE, &[key])
    }

    fn dark(&self) -> Result<bool, String> {
        Ok(self.interface(COLOR_SCHEME)?.string(COLOR_SCHEME) == "prefer-dark")
    }

    fn go(&self, switch: Switch) -> Result<Response, String> {
        let dark = switch.apply(self.dark()?);
        let scheme = if dark { "prefer-dark" } else { "default" };
        set(&self.interface(COLOR_SCHEME)?, COLOR_SCHEME, scheme)?;
        Ok(Response::StyleIs { dark })
    }

    fn accent(&self) -> Result<String, String> {
        let from_wallpaper = self
            .settings(APPEARANCE, &[ACCENT_FROM_WALLPAPER])
            .is_ok_and(|appearance| appearance.boolean(ACCENT_FROM_WALLPAPER));
        if from_wallpaper {
            return Ok(WALLPAPER_ACCENT.to_owned());
        }
        Ok(self
            .interface("accent-color")?
            .string("accent-color")
            .into())
    }

    fn cursors(&self) -> Result<(String, String), String> {
        let shown: String = self
            .interface("cursor-theme")?
            .string("cursor-theme")
            .into();
        let kept = |key: &str| {
            self.settings(APPEARANCE, &[key])
                .ok()
                .map(|appearance| appearance.string(key).to_string())
                .filter(|kept| !kept.is_empty())
                .unwrap_or_else(|| shown.clone())
        };
        Ok((kept(CURSOR_LIGHT), kept(CURSOR_DARK)))
    }

    fn pictures(&self) -> Result<(String, String), String> {
        let background = self.settings(BACKGROUND, &["picture-uri", "picture-uri-dark"])?;
        Ok((
            background.string("picture-uri").into(),
            background.string("picture-uri-dark").into(),
        ))
    }

    fn in_use(&self) -> Result<StyleInUse, String> {
        let (cursor_light, cursor_dark) = self.cursors()?;
        let (picture_light, picture_dark) = self.pictures()?;
        Ok(StyleInUse {
            style: style_word(self.dark()?),
            accent: self.accent()?,
            gtk: self.interface("gtk-theme")?.string("gtk-theme").into(),
            icon: self.interface("icon-theme")?.string("icon-theme").into(),
            cursor: StyleCursor {
                light: cursor_light,
                dark: cursor_dark,
                size: self.interface("cursor-size")?.int("cursor-size"),
            },
            wallpaper: StylePictures {
                light: picture_light,
                dark: picture_dark,
            },
            sound: self.sound_theme()?,
        })
    }

    fn choices(&self, kind: StyleKind) -> Result<Vec<StyleChoice>, String> {
        Ok(match kind {
            StyleKind::Gtk => one_in_use(
                gtk_themes(&folders("themes")),
                &self.interface("gtk-theme")?.string("gtk-theme"),
            ),
            StyleKind::Icon => one_in_use(
                icon_themes(&folders("icons")),
                &self.interface("icon-theme")?.string("icon-theme"),
            ),
            StyleKind::Sound => one_in_use(sound_themes(&folders("sounds")), &self.sound_theme()?),
            StyleKind::Accent => {
                let in_use = self.accent()?;
                NAMED
                    .iter()
                    .map(|preset| preset.name)
                    .chain([WALLPAPER_ACCENT])
                    .map(|name| StyleChoice {
                        id: name.to_owned(),
                        name: name.to_owned(),
                        uses: if name == in_use {
                            vec![IN_USE]
                        } else {
                            Vec::new()
                        },
                    })
                    .collect()
            }
            StyleKind::Cursor => {
                let (light, dark) = self.cursors()?;
                by_style(cursor_themes(&folders("icons")), &light, &dark)
            }
            StyleKind::Wallpaper => {
                let (light, dark) = self.pictures()?;
                wallpaper_choices(&listed_wallpapers(), &light, &dark)
            }
        })
    }

    fn pick(&self, kind: StyleKind, name: &str) -> Result<(), String> {
        match kind {
            StyleKind::Gtk => {
                listed(kind, &gtk_themes(&folders("themes")), name)?;
                set(&self.interface("gtk-theme")?, "gtk-theme", name)
            }
            StyleKind::Icon => {
                listed(kind, &icon_themes(&folders("icons")), name)?;
                set(&self.interface("icon-theme")?, "icon-theme", name)
            }
            StyleKind::Sound => {
                listed(kind, &sound_themes(&folders("sounds")), name)?;
                self.config()?
                    .update::<meridian_config::groups::Sound>(|sound| {
                        name.clone_into(&mut sound.theme);
                    })
                    .map(drop)
                    .map_err(|error| format!("cannot set the sound theme to {name}: {error}"))
            }
            StyleKind::Accent => self.pick_accent(name),
            StyleKind::Cursor => self.cursor(Some(name), None, None),
            StyleKind::Wallpaper => self.wallpaper(name, None),
        }
    }

    fn pick_accent(&self, name: &str) -> Result<(), String> {
        let appearance = self.settings(APPEARANCE, &[ACCENT_FROM_WALLPAPER]);
        if name == WALLPAPER_ACCENT {
            return appearance?
                .set_boolean(ACCENT_FROM_WALLPAPER, true)
                .map_err(|error| format!("cannot take the accent from the wallpaper: {error}"));
        }
        if !NAMED.iter().any(|preset| preset.name == name) {
            return Err(format!(
                "no accent called {name}: `meridian style accent` lists them"
            ));
        }
        // Turned off first: meanwhile the shell keeps accent-color at the one
        // nearest to the wallpaper's.
        if let Ok(appearance) = appearance {
            appearance
                .set_boolean(ACCENT_FROM_WALLPAPER, false)
                .map_err(|error| format!("cannot leave the wallpaper's accent: {error}"))?;
        }
        set(&self.interface("accent-color")?, "accent-color", name)
    }

    fn cursor(
        &self,
        name: Option<&str>,
        side: Option<StyleSide>,
        pixels: Option<i32>,
    ) -> Result<(), String> {
        if let Some(pixels) = pixels {
            self.interface("cursor-size")?
                .set_int("cursor-size", pixels)
                .map_err(|error| format!("cannot set the cursor size to {pixels}: {error}"))?;
        }
        let Some(name) = name else {
            return Ok(());
        };
        listed(StyleKind::Cursor, &cursor_themes(&folders("icons")), name)?;
        let (light, dark) = self.cursors()?;
        let (light, dark) = sided(name, side, &light, &dark);
        // Once the styles have one theme, it is only the one in use.
        let (kept_light, kept_dark) = if light == dark {
            set(&self.interface("cursor-theme")?, "cursor-theme", light)?;
            ("", "")
        } else {
            (light, dark)
        };
        // Both at once, for the shell never to see one without the other.
        let appearance = self.settings(APPEARANCE, &[CURSOR_LIGHT, CURSOR_DARK])?;
        appearance.delay();
        set(&appearance, CURSOR_LIGHT, kept_light)?;
        set(&appearance, CURSOR_DARK, kept_dark)?;
        appearance.apply();
        Ok(())
    }

    fn wallpaper(&self, name: &str, side: Option<StyleSide>) -> Result<(), String> {
        let wallpapers = listed_wallpapers();
        let (light, dark) = if let Some(wallpaper) = wallpaper_by_name(&wallpapers, name) {
            (wallpaper.light.clone(), wallpaper.dark.clone())
        } else {
            let uri = copied_picture(name)?;
            (uri.clone(), uri)
        };
        let (light, dark) = self.pictures().map(|(kept_light, kept_dark)| match side {
            None => (light, dark),
            Some(StyleSide::Light) => (light, kept_dark),
            Some(StyleSide::Dark) => (kept_light, dark),
        })?;
        let change = self.settings(BACKGROUND, &["picture-uri", "picture-uri-dark"])?;
        meridian_themes::set(&change, &light, &dark);
        Ok(())
    }
}

fn sided<'a>(
    name: &'a str,
    side: Option<StyleSide>,
    light: &'a str,
    dark: &'a str,
) -> (&'a str, &'a str) {
    match side {
        None => (name, name),
        Some(StyleSide::Light) => (name, dark),
        Some(StyleSide::Dark) => (light, name),
    }
}

fn style_word(dark: bool) -> &'static str {
    if dark { DARK } else { LIGHT }
}

fn set(settings: &gio::Settings, key: &str, value: &str) -> Result<(), String> {
    settings
        .set_string(key, value)
        .map_err(|error| format!("cannot set {key} to {value}: {error}"))
}

fn listed(kind: StyleKind, themes: &[Theme], name: &str) -> Result<(), String> {
    if themes.iter().any(|theme| theme.id == name) {
        return Ok(());
    }
    let kind = kind.word();
    Err(format!(
        "no {kind} theme called {name}: `meridian style {kind}` lists them"
    ))
}

fn choice(theme: Theme, uses: Vec<&'static str>) -> StyleChoice {
    StyleChoice {
        id: theme.id,
        name: theme.name,
        uses,
    }
}

fn one_in_use(themes: Vec<Theme>, in_use: &str) -> Vec<StyleChoice> {
    themes
        .into_iter()
        .map(|theme| {
            let uses = if theme.id == in_use {
                vec![IN_USE]
            } else {
                Vec::new()
            };
            choice(theme, uses)
        })
        .collect()
}

fn uses(id: &str, light: &str, dark: &str) -> Vec<&'static str> {
    [(light, LIGHT), (dark, DARK)]
        .into_iter()
        .filter(|(used, _)| *used == id)
        .map(|(_, word)| word)
        .collect()
}

fn by_style(themes: Vec<Theme>, light: &str, dark: &str) -> Vec<StyleChoice> {
    themes
        .into_iter()
        .map(|theme| {
            let uses = uses(&theme.id, light, dark);
            choice(theme, uses)
        })
        .collect()
}

fn listed_wallpapers() -> Vec<Wallpaper> {
    let mut wallpapers = meridian_themes::installed();
    wallpapers.extend(meridian_themes::added());
    wallpapers
}

fn wallpaper_by_name<'a>(wallpapers: &'a [Wallpaper], name: &str) -> Option<&'a Wallpaper> {
    wallpapers.iter().find(|wallpaper| wallpaper.name == name)
}

fn wallpaper_choices(wallpapers: &[Wallpaper], light: &str, dark: &str) -> Vec<StyleChoice> {
    let marked = |wallpaper: &Wallpaper| {
        let mut marks = Vec::new();
        if light == wallpaper.light {
            marks.push(LIGHT);
        }
        if dark == wallpaper.dark {
            marks.push(DARK);
        }
        marks
    };
    let mut choices: Vec<StyleChoice> = wallpapers
        .iter()
        .map(|wallpaper| StyleChoice {
            id: wallpaper.name.clone(),
            name: wallpaper.name.clone(),
            uses: marked(wallpaper),
        })
        .collect();
    let mut elsewhere = |uri: &str, word: &'static str| {
        let known = wallpapers.iter().any(|wallpaper| match word {
            LIGHT => wallpaper.light == uri,
            _ => wallpaper.dark == uri,
        });
        if uri.is_empty() || known {
            return;
        }
        let id = gio::File::for_uri(uri)
            .path()
            .map_or_else(|| uri.to_owned(), |path| path.display().to_string());
        if let Some(listed) = choices.iter_mut().find(|choice| choice.id == id) {
            listed.uses.push(word);
        } else {
            choices.push(StyleChoice {
                name: id.clone(),
                id,
                uses: vec![word],
            });
        }
    };
    elsewhere(light, LIGHT);
    elsewhere(dark, DARK);
    choices
}

/// The file `name` copied among the pictures added, as Settings copies one,
/// so that it stays when the file is moved or deleted; its URI.
fn copied_picture(name: &str) -> Result<String, String> {
    let path = std::path::Path::new(name);
    if !path.is_file() {
        return Err(format!(
            "no wallpaper called {name}, and no such file: `meridian style wallpaper` lists them"
        ));
    }
    let copy = meridian_themes::add(path)
        .map_err(|error| format!("cannot copy {name} among the wallpapers: {error}"))?;
    Ok(gio::File::for_path(copy).uri().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(id: &str) -> Theme {
        Theme {
            id: id.to_owned(),
            name: id.to_owned(),
        }
    }

    #[test]
    fn a_cursor_list_tells_which_style_shows_each() {
        let choices = by_style(vec![theme("a"), theme("b"), theme("c")], "a", "b");
        let marks: Vec<_> = choices.iter().map(|choice| choice.uses.clone()).collect();
        assert_eq!(marks, [vec![LIGHT], vec![DARK], vec![]]);
        let shared = by_style(vec![theme("a")], "a", "a");
        assert_eq!(shared[0].uses, [LIGHT, DARK]);
    }

    #[test]
    fn a_pick_is_for_both_styles_unless_told_one() {
        assert_eq!(sided("new", None, "a", "b"), ("new", "new"));
        assert_eq!(sided("new", Some(StyleSide::Light), "a", "b"), ("new", "b"));
        assert_eq!(sided("new", Some(StyleSide::Dark), "a", "b"), ("a", "new"));
    }

    #[test]
    fn a_picture_in_use_from_elsewhere_is_listed_too() {
        let installed = Wallpaper {
            name: "Pair".to_owned(),
            light: "file:///pair-l.png".to_owned(),
            dark: "file:///pair-d.png".to_owned(),
            added: false,
        };
        let choices = wallpaper_choices(&[installed], "file:///pair-l.png", "file:///mine.png");
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0].uses, [LIGHT]);
        assert_eq!(choices[1].id, "/mine.png");
        assert_eq!(choices[1].uses, [DARK]);
    }

    #[test]
    fn a_name_nothing_has_is_refused_saying_where_to_look() {
        let refused = listed(StyleKind::Icon, &[theme("a")], "b").unwrap_err();
        assert!(refused.contains("meridian style icon"), "{refused}");
        assert!(listed(StyleKind::Icon, &[theme("a")], "a").is_ok());
    }
}

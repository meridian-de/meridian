use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

use futures_util::{Stream, StreamExt};
use meridian_config::{
    Group, Store,
    groups::{Appearance, Corners, Fonts, Glass, Motion, Style, Surfaces, Themes, WallpaperAccent},
};

use zbus::{Connection, Message, zvariant::OwnedValue};

use crate::{Choices, Scheme};

/// The choices the appearance, glass and surface settings hold, with the
/// accents the shell took from the `wallpaper`.
pub fn choices(
    appearance: &Appearance,
    wallpaper: &WallpaperAccent,
    glass: &Glass,
    surfaces: &Surfaces,
) -> Choices {
    Choices {
        scheme: match appearance.style {
            Style::Light => Scheme::Light,
            Style::Dark => Scheme::Dark,
        },
        accent: meridian_accent::of(appearance, wallpaper),
        glass: glass.enabled,
        app: false,
        glass_tint: glass_tint(glass.tint, glass.tint_strength),
        surface_tint: surface_tint(surfaces.tint, surfaces.tint_strength),
        glass_clarity: glass.clarity as f32,
        glass_refraction: glass.refraction as f32,
        glass_refraction_outward: glass.refraction_outward,
        shell_dark: appearance.shell_dark,
        corner_scale: appearance.corners.scale(),
        simple_corners: appearance.simple_corners,
        shadows: surfaces.shadows,
    }
}

fn glass_tint(tint: bool, strength: f64) -> f32 {
    if tint {
        meridian_accent::glass_tint(strength)
    } else {
        0.0
    }
}

fn surface_tint(tint: bool, strength: f64) -> f32 {
    if tint {
        meridian_accent::surface_tint(strength)
    } else {
        0.0
    }
}

/// The session's settings the look is chosen by: its settings files, as
/// the session's own parts read them, or the Settings
/// portal, which an app reads them through in a sandbox or under another
/// desktop.
pub struct Session(Source);

enum Source {
    Settings {
        config: Store,
        following: RefCell<Vec<meridian_loop::Source>>,
        cached_choices: Rc<Cell<Option<Choices>>>,
    },
    Portal(Rc<Portal>),
}

/// How the session has an app that draws itself draw: how glyphs are
/// fitted to the pixel grid, the icon theme, whether animations play, at
/// what speed, and whether less motion is asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Rendering {
    pub hinting: String,
    pub icon_theme: String,
    pub animations: bool,
    pub speed: f64,
    pub reduced_motion: bool,
}

const INTERFACE: &str = "org.gnome.desktop.interface";
const APPEARANCE: &str = "org.freedesktop.appearance";
const MERIDIAN_APPEARANCE: &str = "org.meridian.appearance";
const MERIDIAN_GLASS: &str = "org.meridian.glass";
const MERIDIAN_MOTION: &str = "org.meridian.motion";
const MERIDIAN_SURFACES: &str = "org.meridian.surfaces";
const LOOK_KEYS: [&str; 19] = [
    "color-scheme",
    "accent-color",
    "font-name",
    "text-scaling-factor",
    "font-hinting",
    "icon-theme",
    "enable-animations",
    "speed",
    "reduced-motion",
    "contrast",
    "corners",
    "simple-corners",
    "enabled",
    "clarity",
    "refraction",
    "refraction-outward",
    "tint",
    "tint-strength",
    "shadows",
];

const FOLLOWED_GROUPS: &[&str] = &[
    Appearance::NAME,
    Fonts::NAME,
    Glass::NAME,
    Motion::NAME,
    Surfaces::NAME,
    Themes::NAME,
    WallpaperAccent::NAME,
];

fn config_text(config: &Store) -> (String, f64) {
    let fonts = config.get::<Fonts>();
    (fonts.interface, fonts.text_scaling)
}

fn config_rendering(config: &Store) -> Rendering {
    let motion = config.get::<Motion>();
    Rendering {
        hinting: config.get::<Fonts>().hinting.name().to_owned(),
        icon_theme: config.get::<Themes>().icons,
        animations: motion.animations,
        speed: motion.speed,
        reduced_motion: motion.reduced_motion,
    }
}

impl Session {
    /// The session's own settings, from its settings files.
    pub fn open() -> Self {
        Self(Source::Settings {
            config: Store::desktop(),
            following: RefCell::default(),
            cached_choices: Rc::new(Cell::new(None)),
        })
    }

    /// The Settings portal's, read asynchronously on `read_on` and followed on
    /// `followed` on the thread's loop. Starts from local/default settings and
    /// notifies listeners once the portal answers.
    pub fn portal(followed: &Connection, read_on: &Connection) -> Self {
        let portal = Rc::new(Portal::pending());
        let weak = Rc::downgrade(&portal);
        let followed = followed.clone();
        let read_on = read_on.clone();
        portal
            .changes
            .replace(Some(meridian_loop::Task::start(start_portal(
                weak, followed, read_on,
            ))));
        Self(Source::Portal(portal))
    }

    /// The Settings portal's on the session bus, connecting and reading
    /// asynchronously on the thread's loop without blocking startup.
    pub fn portal_session() -> Self {
        let portal = Rc::new(Portal::pending());
        let weak = Rc::downgrade(&portal);
        portal
            .changes
            .replace(Some(meridian_loop::Task::start(start_session_portal(weak))));
        Self(Source::Portal(portal))
    }

    pub fn choices(&self) -> Choices {
        match &self.0 {
            Source::Settings {
                config,
                following,
                cached_choices,
            } => {
                if !following.borrow().is_empty()
                    && let Some(cached) = cached_choices.get()
                {
                    return cached;
                }
                let loaded = choices(&config.get(), &config.get(), &config.get(), &config.get());
                if !following.borrow().is_empty() {
                    cached_choices.set(Some(loaded));
                }
                loaded
            }
            Source::Portal(portal) => portal.choices(),
        }
    }

    /// The interface font as its description, empty when none is set, and
    /// how much larger than chosen all text is.
    pub fn text(&self) -> (String, f64) {
        match &self.0 {
            Source::Settings { config, .. } => config_text(config),
            Source::Portal(portal) if !portal.ready.get() => config_text(&portal.fallback),
            Source::Portal(_) => {
                let font = self.string(INTERFACE, "font-name").unwrap_or_default();
                let scale = self
                    .value(INTERFACE, "text-scaling-factor")
                    .and_then(|value| f64::try_from(value).ok())
                    .unwrap_or(1.0);
                (font, scale)
            }
        }
    }

    pub fn rendering(&self) -> Rendering {
        match &self.0 {
            Source::Settings { config, .. } => config_rendering(config),
            Source::Portal(portal) if !portal.ready.get() => config_rendering(&portal.fallback),
            Source::Portal(portal) => Rendering {
                hinting: self.string(INTERFACE, "font-hinting").unwrap_or_default(),
                icon_theme: self.string(INTERFACE, "icon-theme").unwrap_or_default(),
                animations: self
                    .value(INTERFACE, "enable-animations")
                    .and_then(|value| bool::try_from(value).ok())
                    .unwrap_or(true),
                speed: portal
                    .value(MERIDIAN_MOTION, "speed")
                    .and_then(|value| f64::try_from(value).ok())
                    .filter(|speed| speed.is_finite() && *speed > 0.0)
                    .unwrap_or(1.0),
                reduced_motion: portal
                    .value(APPEARANCE, "reduced-motion")
                    .and_then(|value| u32::try_from(value).ok())
                    == Some(1),
            },
        }
    }

    fn value(&self, schema: &str, key: &str) -> Option<OwnedValue> {
        match &self.0 {
            Source::Settings { .. } => None,
            Source::Portal(portal) => portal.value(schema, key),
        }
    }

    fn string(&self, schema: &str, key: &str) -> Option<String> {
        String::try_from(self.value(schema, key)?).ok()
    }

    /// Calls `changed` whenever a key the choices, the text or the
    /// rendering are read from changes.
    pub fn connect_changed(&self, changed: impl Fn() + Clone + 'static) {
        match &self.0 {
            Source::Settings {
                config,
                following,
                cached_choices,
            } => {
                cached_choices.set(None);
                let invalidate = Rc::clone(cached_choices);
                following.borrow_mut().extend(meridian_loop::follow(
                    config,
                    FOLLOWED_GROUPS,
                    move |_| {
                        invalidate.set(None);
                        changed();
                    },
                ));
            }
            Source::Portal(portal) => {
                portal.told.borrow_mut().push(Box::new(changed));
                portal.follow_fallback();
            }
        }
    }
}

struct Portal {
    ready: Cell<bool>,
    failed: Cell<bool>,
    fallback: Store,
    following: RefCell<Vec<meridian_loop::Source>>,
    values: RefCell<HashMap<(String, String), OwnedValue>>,
    told: RefCell<Vec<Box<dyn Fn()>>>,
    changes: RefCell<Option<meridian_loop::Task>>,
}

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.portal.Settings";

type Namespaces = HashMap<String, HashMap<String, OwnedValue>>;

impl Portal {
    /// Reads the namespaces on `read_on`, waiting for the portal as a
    /// toolkit does as it starts, so the first frame is drawn in the
    /// session's look; and their changes on `followed` from before they
    /// were read. The two connections order nothing between them, so every
    /// change from before the answer is kept: for each key the last is
    /// what the portal holds now.
    async fn read(
        followed: &Connection,
        read_on: &Connection,
    ) -> Option<(Namespaces, impl Stream<Item = Message> + Unpin + use<>)> {
        let mut changes = Box::pin(
            meridian_loop::bus::signals(
                followed,
                (Some(PORTAL), PORTAL_PATH, SETTINGS),
                Some("SettingChanged"),
            )
            .await
            .ok()?,
        );
        let namespaces = vec![
            APPEARANCE,
            INTERFACE,
            MERIDIAN_APPEARANCE,
            MERIDIAN_GLASS,
            MERIDIAN_MOTION,
            MERIDIAN_SURFACES,
        ];
        let asked = (namespaces,);
        let read_all =
            read_on.call_method(Some(PORTAL), PORTAL_PATH, Some(SETTINGS), "ReadAll", &asked);
        let mut early = Vec::new();
        let (read,): (Namespaces,) =
            meridian_loop::bus::draining(read_all, &mut changes, |change| early.push(change))
                .await
                .ok()?
                .body()
                .deserialize()
                .ok()?;
        Some((read, futures_util::stream::iter(early).chain(changes)))
    }

    fn pending() -> Self {
        Self {
            ready: Cell::new(false),
            failed: Cell::new(false),
            fallback: desktop_settings(),
            following: RefCell::default(),
            values: RefCell::default(),
            told: RefCell::default(),
            changes: RefCell::default(),
        }
    }

    #[cfg(test)]
    fn of(read: Namespaces) -> Self {
        Self {
            ready: Cell::new(true),
            failed: Cell::new(false),
            fallback: desktop_settings(),
            following: RefCell::default(),
            values: RefCell::new(flatten_namespaces(read)),
            told: RefCell::default(),
            changes: RefCell::default(),
        }
    }

    fn notify(&self) {
        // Taken out while told, so that one told may follow it too.
        let told = self.told.take();
        for changed in &told {
            changed();
        }
        let added = self.told.replace(told);
        self.told.borrow_mut().extend(added);
    }

    fn mark_failed(self: &Rc<Self>) {
        self.failed.set(true);
        self.follow_fallback();
    }

    fn follow_fallback(self: &Rc<Self>) {
        if !self.failed.get()
            || !self.following.borrow().is_empty()
            || self.told.borrow().is_empty()
        {
            return;
        }
        let weak = Rc::downgrade(self);
        self.following.borrow_mut().extend(meridian_loop::follow(
            &self.fallback,
            FOLLOWED_GROUPS,
            move |_| {
                if let Some(portal) = weak.upgrade() {
                    portal.notify();
                }
            },
        ));
    }

    fn value(&self, namespace: &str, key: &str) -> Option<OwnedValue> {
        self.values
            .borrow()
            .get(&(namespace.to_owned(), key.to_owned()))?
            .try_clone()
            .ok()
    }

    fn choices(&self) -> Choices {
        if !self.ready.get() {
            return choices(
                &self.fallback.get(),
                &self.fallback.get(),
                &self.fallback.get(),
                &self.fallback.get(),
            );
        }
        self.choices_with(&self.fallback)
    }

    fn choices_with(&self, fallback: &Store) -> Choices {
        let defaults = Choices::default();
        let scheme = match self
            .value(APPEARANCE, "color-scheme")
            .and_then(|value| u32::try_from(value).ok())
        {
            Some(1) => Scheme::Dark,
            _ => Scheme::Light,
        };
        let accent = self
            .value(APPEARANCE, "accent-color")
            .and_then(|value| <(f64, f64, f64)>::try_from(value).ok())
            .filter(|(red, green, blue)| {
                [red, green, blue]
                    .iter()
                    .all(|channel| (0.0..=1.0).contains(*channel))
            })
            .map_or(defaults.accent, |(red, green, blue)| {
                let byte = |channel: f64| (channel * 255.0).round() as u32;
                byte(red) << 16 | byte(green) << 8 | byte(blue)
            });
        let (corner_scale, simple_corners) = self.corners(fallback);
        let (surface_tint, shadows) = self.surfaces(fallback);
        let glass = self.glass(fallback);
        Choices {
            scheme,
            accent,
            glass: glass.enabled,
            glass_tint: glass_tint(glass.tint, glass.tint_strength),
            surface_tint,
            glass_clarity: glass.clarity as f32,
            glass_refraction: glass.refraction as f32,
            glass_refraction_outward: glass.refraction_outward,
            corner_scale,
            simple_corners,
            shadows,
            ..defaults
        }
    }

    fn corners(&self, fallback: &Store) -> (f32, bool) {
        let told = self
            .value(MERIDIAN_APPEARANCE, "corners")
            .and_then(|value| String::try_from(value).ok());
        let Some(told) = told else {
            let appearance = fallback.get::<Appearance>();
            return (appearance.corners.scale(), appearance.simple_corners);
        };
        let corners = Corners::ALL
            .into_iter()
            .find(|corners| corners.name() == told)
            .unwrap_or_default();
        let simple = self
            .value(MERIDIAN_APPEARANCE, "simple-corners")
            .and_then(|value| bool::try_from(value).ok())
            .unwrap_or(false);
        (corners.scale(), simple)
    }

    fn surfaces(&self, fallback: &Store) -> (f32, bool) {
        let tint = self
            .value(MERIDIAN_SURFACES, "tint")
            .and_then(|value| bool::try_from(value).ok());
        let strength = self
            .value(MERIDIAN_SURFACES, "tint-strength")
            .and_then(|value| f64::try_from(value).ok());
        let shadows = self
            .value(MERIDIAN_SURFACES, "shadows")
            .and_then(|value| bool::try_from(value).ok());
        if tint.is_none() && strength.is_none() && shadows.is_none() {
            let surfaces = fallback.get::<Surfaces>();
            return (
                surface_tint(surfaces.tint, surfaces.tint_strength),
                surfaces.shadows,
            );
        }
        (
            surface_tint(tint.unwrap_or(false), strength.unwrap_or(0.5)),
            shadows.unwrap_or(true),
        )
    }

    fn glass(&self, fallback: &Store) -> Glass {
        let enabled = self
            .value(MERIDIAN_GLASS, "enabled")
            .and_then(|value| bool::try_from(value).ok());
        let clarity = self
            .value(MERIDIAN_GLASS, "clarity")
            .and_then(|value| f64::try_from(value).ok())
            .filter(|value| value.is_finite())
            .map(|value| value.clamp(0.0, 1.0));
        let refraction = self
            .value(MERIDIAN_GLASS, "refraction")
            .and_then(|value| f64::try_from(value).ok())
            .filter(|value| value.is_finite())
            .map(|value| value.clamp(0.0, 1.0));
        let refraction_outward = self
            .value(MERIDIAN_GLASS, "refraction-outward")
            .and_then(|value| bool::try_from(value).ok());
        let tint = self
            .value(MERIDIAN_GLASS, "tint")
            .and_then(|value| bool::try_from(value).ok());
        let tint_strength = self
            .value(MERIDIAN_GLASS, "tint-strength")
            .and_then(|value| f64::try_from(value).ok());
        if enabled.is_none()
            && clarity.is_none()
            && refraction.is_none()
            && refraction_outward.is_none()
            && tint.is_none()
            && tint_strength.is_none()
        {
            return fallback.get::<Glass>();
        }
        let defaults = Glass::default();
        Glass {
            enabled: enabled.unwrap_or(defaults.enabled),
            clarity: clarity.unwrap_or(defaults.clarity),
            refraction: refraction.unwrap_or(defaults.refraction),
            refraction_outward: refraction_outward.unwrap_or(defaults.refraction_outward),
            tint: tint.unwrap_or(defaults.tint),
            tint_strength: tint_strength.unwrap_or(defaults.tint_strength),
        }
    }
}

/// The desktop's settings as an app reads them under another desktop. A
/// sandbox's configuration folder is its own, so there the person's
/// folder is read where it is in the home, which it sees once shared.
fn desktop_settings() -> Store {
    if std::path::Path::new("/.flatpak-info").exists() {
        let home = meridian_dirs::home();
        Store::desktop_in(&home.join(".config"), &home.join(".local/state"))
    } else {
        Store::desktop()
    }
}

fn flatten_namespaces(read: Namespaces) -> HashMap<(String, String), OwnedValue> {
    read.into_iter()
        .flat_map(|(namespace, values)| {
            values
                .into_iter()
                .map(move |(key, value)| ((namespace.clone(), key), value))
        })
        .collect()
}

async fn start_session_portal(weak: Weak<Portal>) {
    let buses = async {
        Ok::<_, zbus::Error>((
            meridian_loop::bus::session().await?,
            Connection::session().await?,
        ))
    }
    .await;
    match buses {
        Ok((followed, read_on)) => start_portal(weak, followed, read_on).await,
        Err(_) => {
            if let Some(portal) = weak.upgrade() {
                portal.mark_failed();
            }
        }
    }
}

async fn start_portal(weak: Weak<Portal>, followed: Connection, read_on: Connection) {
    let Some((read, changes)) = Portal::read(&followed, &read_on).await else {
        if let Some(portal) = weak.upgrade() {
            portal.mark_failed();
        }
        return;
    };
    let Some(portal) = weak.upgrade() else {
        return;
    };
    portal.values.replace(flatten_namespaces(read));
    portal.ready.set(true);
    portal.following.borrow_mut().clear();
    portal.notify();
    drop(portal);
    follow(weak, changes).await;
}

async fn follow(portal: Weak<Portal>, mut changes: impl Stream<Item = Message> + Unpin) {
    while let Some(change) = changes.next().await {
        let Some(portal) = portal.upgrade() else {
            return;
        };
        let Ok((namespace, key, value)) =
            change.body().deserialize::<(String, String, OwnedValue)>()
        else {
            continue;
        };
        if ![
            APPEARANCE,
            INTERFACE,
            MERIDIAN_APPEARANCE,
            MERIDIAN_GLASS,
            MERIDIAN_MOTION,
            MERIDIAN_SURFACES,
        ]
        .contains(&namespace.as_str())
        {
            continue;
        }
        let looks = LOOK_KEYS.contains(&key.as_str());
        portal.values.borrow_mut().insert((namespace, key), value);
        if looks {
            portal.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::choices;
    use crate::Scheme;

    #[test]
    fn the_portal_s_scheme_accent_and_rendering_are_chosen() {
        use std::{collections::HashMap, rc::Rc};

        use zbus::zvariant::{OwnedValue, Value};

        use super::{Portal, Rendering, Session, Source};

        let values = |values: Vec<(&str, Value<'static>)>| -> HashMap<String, OwnedValue> {
            values
                .into_iter()
                .map(|(key, value)| (key.to_owned(), OwnedValue::try_from(value).unwrap()))
                .collect()
        };
        let appearance = values(vec![
            ("color-scheme", 1u32.into()),
            ("accent-color", (0.0, 0.5, 1.0).into()),
            ("reduced-motion", 1u32.into()),
        ]);
        let interface = values(vec![
            ("font-name", "Inter 11".into()),
            ("text-scaling-factor", 1.25.into()),
            ("font-hinting", "full".into()),
            ("icon-theme", "Papirus".into()),
        ]);
        let meridian = values(vec![
            ("corners", "large".into()),
            ("simple-corners", true.into()),
        ]);
        let motion = values(vec![("speed", 2.0.into())]);
        let surfaces = values(vec![("tint", true.into()), ("tint-strength", 0.0.into())]);
        let reply = HashMap::from([
            ("org.freedesktop.appearance".to_owned(), appearance),
            ("org.gnome.desktop.interface".to_owned(), interface),
            ("org.meridian.appearance".to_owned(), meridian),
            ("org.meridian.motion".to_owned(), motion),
            ("org.meridian.surfaces".to_owned(), surfaces),
        ]);
        let session = Session(Source::Portal(Rc::new(Portal::of(reply))));
        let chosen = session.choices();
        assert_eq!((chosen.scheme, chosen.accent), (Scheme::Dark, 0x0080ff));
        assert!((chosen.corner_scale - 1.5).abs() < f32::EPSILON);
        assert!(chosen.simple_corners);
        assert!((chosen.surface_tint - 0.02).abs() < 1e-6);
        assert_eq!(session.text(), ("Inter 11".to_owned(), 1.25));
        assert_eq!(
            session.rendering(),
            Rendering {
                hinting: "full".to_owned(),
                icon_theme: "Papirus".to_owned(),
                animations: true,
                speed: 2.0,
                reduced_motion: true,
            }
        );
    }

    #[test]
    fn the_appearance_s_style_and_accent_are_chosen() {
        use meridian_config::groups::{
            Accent, Appearance, Corners, Glass, Style, Surfaces, WallpaperAccent,
        };
        let (wallpaper, glass, surfaces) = (
            WallpaperAccent::default(),
            Glass::default(),
            Surfaces::default(),
        );
        assert_eq!(
            choices(&Appearance::default(), &wallpaper, &glass, &surfaces).scheme,
            Scheme::Light
        );
        let appearance = Appearance {
            style: Style::Dark,
            accent: Accent::Blue,
            shell_dark: true,
            corners: Corners::None,
            simple_corners: true,
            ..Appearance::default()
        };
        let chosen = choices(&appearance, &wallpaper, &glass, &surfaces);
        assert_eq!((chosen.scheme, chosen.accent), (Scheme::Dark, 0x2f6fed));
        assert!(chosen.shell_dark);
        assert!(chosen.corner_scale.abs() < f32::EPSILON && chosen.simple_corners);
        assert!(chosen.glass);
        assert!(chosen.glass_tint.abs() < f32::EPSILON);
        assert!(chosen.surface_tint.abs() < f32::EPSILON);
    }

    #[test]
    fn surfaces_are_tinted_whether_or_not_there_is_glass() {
        use meridian_config::groups::{Appearance, Glass, Surfaces, WallpaperAccent};
        let tinted = Surfaces {
            tint: true,
            tint_strength: 1.0,
            ..Surfaces::default()
        };
        for enabled in [true, false] {
            let glass = Glass {
                enabled,
                tint: false,
                ..Glass::default()
            };
            let chosen = choices(
                &Appearance::default(),
                &WallpaperAccent::default(),
                &glass,
                &tinted,
            );
            assert!((chosen.surface_tint - 0.08).abs() < 1e-6);
            assert!(chosen.glass_tint.abs() < f32::EPSILON);
        }
        let glass = Glass {
            tint: true,
            ..Glass::default()
        };
        let chosen = choices(
            &Appearance::default(),
            &WallpaperAccent::default(),
            &glass,
            &Surfaces::default(),
        );
        assert!(chosen.surface_tint.abs() < f32::EPSILON && chosen.glass_tint > 0.0);
    }

    #[test]
    fn session_choices_caches_while_following_and_invalidates_on_change() {
        use super::{Cell, Rc, RefCell, Session, Source};
        use meridian_config::{
            Store,
            groups::{Appearance, Style},
        };

        let mut looping = meridian_loop::Loop::new().expect("loop");
        let dir = tempfile::tempdir().unwrap();
        let config = Store::at(dir.path());
        let cached = Rc::new(Cell::new(None));
        let session = Session(Source::Settings {
            config: config.clone(),
            following: RefCell::default(),
            cached_choices: Rc::clone(&cached),
        });

        let notified = Rc::new(Cell::new(0_usize));
        let bump = Rc::clone(&notified);
        session.connect_changed(move || bump.set(bump.get() + 1));

        assert_eq!(session.choices().scheme, Scheme::Light);
        assert!(
            cached.get().is_some(),
            "Session::choices must cache parsed TOML while file watcher is active"
        );

        config
            .update::<Appearance>(|appearance| appearance.style = Style::Dark)
            .unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while notified.get() == 0 && std::time::Instant::now() < deadline {
            looping
                .turn(Some(std::time::Duration::from_millis(20)))
                .unwrap();
        }
        assert!(notified.get() > 0, "watcher must fire on Appearance update");
        assert!(
            cached.get().is_none(),
            "watcher must invalidate cached choices before next read"
        );
        assert_eq!(session.choices().scheme, Scheme::Dark);
        assert_eq!(cached.get().map(|c| c.scheme), Some(Scheme::Dark));
    }

    #[test]
    fn the_portal_reads_glass_settings() {
        use std::collections::HashMap;

        use zbus::zvariant::{OwnedValue, Value};

        use super::Portal;

        let values = |entries: Vec<(&str, Value<'static>)>| -> HashMap<String, OwnedValue> {
            entries
                .into_iter()
                .map(|(key, value)| {
                    (
                        key.to_owned(),
                        OwnedValue::try_from(value).expect("zvariant"),
                    )
                })
                .collect()
        };
        let glass = values(vec![
            ("enabled", false.into()),
            ("clarity", 0.25_f64.into()),
            ("refraction", 0.75_f64.into()),
            ("refraction-outward", true.into()),
            ("tint", true.into()),
            ("tint-strength", 1.0_f64.into()),
        ]);
        let reply = HashMap::from([("org.meridian.glass".to_owned(), glass)]);
        let chosen = Portal::of(reply).choices();
        assert!(
            !chosen.glass,
            "portal org.meridian.glass enabled must apply"
        );
        assert!((chosen.glass_clarity - 0.25).abs() < 1e-6);
        assert!((chosen.glass_refraction - 0.75).abs() < 1e-6);
        assert!(chosen.glass_refraction_outward);
        assert!((chosen.glass_tint - 0.16).abs() < 1e-6);
    }

    #[test]
    fn the_portal_falls_back_to_local_surface_and_glass_settings_when_absent() {
        use std::collections::HashMap;

        use meridian_config::{
            Store,
            groups::{Glass, Surfaces},
        };

        use super::Portal;

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::at(dir.path());
        store
            .update::<Surfaces>(|surfaces| {
                surfaces.tint = true;
                surfaces.tint_strength = 1.0;
                surfaces.shadows = false;
            })
            .expect("write surfaces");
        store
            .update::<Glass>(|glass| {
                glass.enabled = false;
                glass.clarity = 0.2;
                glass.refraction = 0.8;
                glass.refraction_outward = true;
                glass.tint = true;
                glass.tint_strength = 1.0;
            })
            .expect("write glass");

        let chosen = Portal::of(HashMap::new()).choices_with(&store);
        assert!((chosen.surface_tint - 0.08).abs() < 1e-6);
        assert!(!chosen.shadows);
        assert!(!chosen.glass);
        assert!((chosen.glass_clarity - 0.2).abs() < 1e-6);
        assert!((chosen.glass_refraction - 0.8).abs() < 1e-6);
        assert!(chosen.glass_refraction_outward);
        assert!((chosen.glass_tint - 0.16).abs() < 1e-6);
    }
}

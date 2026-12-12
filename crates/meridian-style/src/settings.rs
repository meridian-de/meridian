use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

use futures_util::{Stream, StreamExt};
use meridian_config::{
    Group, Store,
    groups::{
        Appearance, Corners, Fonts, Glass, Motion, StandaloneAppearance, Style, Surfaces, Themes,
        WallpaperAccent,
    },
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
/// compositor.
///
/// When the portal does not serve `org.meridian.appearance` (on another
/// compositor), corner shape comes from
/// `$XDG_CONFIG_HOME/meridian/standalone-appearance.toml` (or
/// `~/.config/meridian/standalone-appearance.toml`), defaulting to
/// `corners = "default"` (`corner_scale = 1.0`) and `simple-corners = true`
/// while color scheme and accent still follow the portal.
pub struct Session(Source);

#[derive(Default)]
struct Cached {
    choices: Option<Choices>,
    text: Option<(String, f64)>,
    monospace: Option<String>,
    rendering: Option<Rendering>,
}

impl Cached {
    fn clear(&mut self) {
        self.choices = None;
        self.text = None;
        self.monospace = None;
        self.rendering = None;
    }
}

enum Source {
    Settings {
        config: Store,
        following: RefCell<Vec<meridian_loop::Source>>,
        cached: Rc<RefCell<Cached>>,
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
const LOOK_KEYS: [&str; 20] = [
    "color-scheme",
    "accent-color",
    "font-name",
    "monospace-font-name",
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

const STANDALONE_FOLLOWED_GROUPS: &[&str] =
    &[StandaloneAppearance::NAME, Surfaces::NAME, Glass::NAME];

fn config_text(config: &Store) -> (String, f64) {
    let fonts = config.get::<Fonts>();
    (fonts.interface, fonts.text_scaling)
}

fn config_monospace(config: &Store) -> String {
    config.get::<Fonts>().monospace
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

fn read_cached<T: Clone>(
    cache: &RefCell<Cached>,
    watched: bool,
    slot: impl Fn(&mut Cached) -> &mut Option<T>,
    load: impl FnOnce() -> T,
) -> T {
    if watched && let Some(value) = slot(&mut cache.borrow_mut()).as_ref() {
        return value.clone();
    }
    let loaded = load();
    if watched {
        *slot(&mut cache.borrow_mut()) = Some(loaded.clone());
    }
    loaded
}

fn cached_choices(config: &Store, watched: bool, cache: &RefCell<Cached>) -> Choices {
    read_cached(
        cache,
        watched,
        |cached| &mut cached.choices,
        || choices(&config.get(), &config.get(), &config.get(), &config.get()),
    )
}

fn cached_text(config: &Store, watched: bool, cache: &RefCell<Cached>) -> (String, f64) {
    read_cached(
        cache,
        watched,
        |cached| &mut cached.text,
        || config_text(config),
    )
}

fn cached_monospace(config: &Store, watched: bool, cache: &RefCell<Cached>) -> String {
    read_cached(
        cache,
        watched,
        |cached| &mut cached.monospace,
        || config_monospace(config),
    )
}

fn cached_rendering(config: &Store, watched: bool, cache: &RefCell<Cached>) -> Rendering {
    read_cached(
        cache,
        watched,
        |cached| &mut cached.rendering,
        || config_rendering(config),
    )
}

impl Session {
    /// The session's own settings, from its settings files.
    pub fn open() -> Self {
        Self(Source::Settings {
            config: Store::desktop(),
            following: RefCell::default(),
            cached: Rc::new(RefCell::new(Cached::default())),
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
                cached,
            } => cached_choices(config, !following.borrow().is_empty(), cached),
            Source::Portal(portal) => portal.choices(),
        }
    }

    /// The interface font as its description, empty when none is set, and
    /// how much larger than chosen all text is.
    pub fn text(&self) -> (String, f64) {
        match &self.0 {
            Source::Settings {
                config,
                following,
                cached,
            } => cached_text(config, !following.borrow().is_empty(), cached),
            Source::Portal(portal) if !portal.ready.get() => cached_text(
                &portal.fallback,
                !portal.following.borrow().is_empty(),
                &portal.cached,
            ),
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

    /// The monospace font as its description, empty when none is set.
    pub fn monospace_font(&self) -> String {
        match &self.0 {
            Source::Settings {
                config,
                following,
                cached,
            } => cached_monospace(config, !following.borrow().is_empty(), cached),
            Source::Portal(portal) if !portal.ready.get() => cached_monospace(
                &portal.fallback,
                !portal.following.borrow().is_empty(),
                &portal.cached,
            ),
            Source::Portal(_) => self
                .string(INTERFACE, "monospace-font-name")
                .unwrap_or_default(),
        }
    }

    pub fn rendering(&self) -> Rendering {
        match &self.0 {
            Source::Settings {
                config,
                following,
                cached,
            } => cached_rendering(config, !following.borrow().is_empty(), cached),
            Source::Portal(portal) if !portal.ready.get() => cached_rendering(
                &portal.fallback,
                !portal.following.borrow().is_empty(),
                &portal.cached,
            ),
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
                cached,
            } => {
                cached.borrow_mut().clear();
                let invalidate = Rc::clone(cached);
                following.borrow_mut().extend(meridian_loop::follow(
                    config,
                    FOLLOWED_GROUPS,
                    move |_| {
                        invalidate.borrow_mut().clear();
                        changed();
                    },
                ));
            }
            Source::Portal(portal) => {
                portal.told.borrow_mut().push(Box::new(changed));
                portal.follow_local();
            }
        }
    }
}

struct Portal {
    ready: Cell<bool>,
    failed: Cell<bool>,
    fallback: Store,
    following: RefCell<Vec<meridian_loop::Source>>,
    cached: RefCell<Cached>,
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
            .inspect_err(|error| {
                tracing::debug!(
                    "settings portal signal subscription failed, falling back to local config: {error}"
                );
            })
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
                .inspect_err(|error| {
                    tracing::debug!(
                        "settings portal ReadAll failed, falling back to local config: {error}"
                    );
                })
                .ok()?
                .body()
                .deserialize()
                .inspect_err(|error| {
                    tracing::debug!(
                        "settings portal reply invalid, falling back to local config: {error}"
                    );
                })
                .ok()?;
        Some((read, futures_util::stream::iter(early).chain(changes)))
    }

    fn pending() -> Self {
        Self {
            ready: Cell::new(false),
            failed: Cell::new(false),
            fallback: desktop_settings(),
            following: RefCell::default(),
            cached: RefCell::default(),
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
            cached: RefCell::default(),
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
        self.cached.borrow_mut().clear();
        self.follow_local();
    }

    fn has_meridian_appearance(&self) -> bool {
        self.values
            .borrow()
            .keys()
            .any(|(namespace, _)| namespace == MERIDIAN_APPEARANCE)
    }

    fn follow_local(self: &Rc<Self>) {
        if !self.following.borrow().is_empty() || self.told.borrow().is_empty() {
            return;
        }
        let groups = if self.failed.get() {
            FOLLOWED_GROUPS
        } else if self.ready.get() && !self.has_meridian_appearance() {
            STANDALONE_FOLLOWED_GROUPS
        } else {
            return;
        };
        self.cached.borrow_mut().clear();
        let weak = Rc::downgrade(self);
        self.following.borrow_mut().extend(meridian_loop::follow(
            &self.fallback,
            groups,
            move |_| {
                if let Some(portal) = weak.upgrade() {
                    portal.cached.borrow_mut().clear();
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
            return cached_choices(
                &self.fallback,
                !self.following.borrow().is_empty(),
                &self.cached,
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
        if !self.has_meridian_appearance() {
            let standalone = fallback.get::<StandaloneAppearance>();
            return (standalone.corners.scale(), standalone.simple_corners);
        }
        let defaults = Appearance::default();
        let corners = self
            .value(MERIDIAN_APPEARANCE, "corners")
            .and_then(|value| String::try_from(value).ok())
            .and_then(|told| {
                Corners::ALL
                    .into_iter()
                    .find(|corners| corners.name() == told)
            })
            .unwrap_or(defaults.corners);
        let simple = self
            .value(MERIDIAN_APPEARANCE, "simple-corners")
            .and_then(|value| bool::try_from(value).ok())
            .unwrap_or(defaults.simple_corners);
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
        let defaults = Surfaces::default();
        (
            surface_tint(
                tint.unwrap_or(defaults.tint),
                strength.unwrap_or(defaults.tint_strength),
            ),
            shadows.unwrap_or(defaults.shadows),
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
        Err(error) => {
            tracing::debug!(
                "session bus unavailable for settings portal, falling back to local config: {error}"
            );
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
    portal.cached.borrow_mut().clear();
    portal.follow_local();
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
        let meridian_appearance = namespace == MERIDIAN_APPEARANCE;
        portal.values.borrow_mut().insert((namespace, key), value);
        if meridian_appearance {
            portal.following.borrow_mut().clear();
        }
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
            ("icon-theme", "example-icons".into()),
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
                icon_theme: "example-icons".to_owned(),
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
        assert!((chosen.glass_tint - meridian_accent::glass_tint(0.5)).abs() < 1e-6);
        assert!((chosen.surface_tint - meridian_accent::surface_tint(0.5)).abs() < 1e-6);
        assert!(!chosen.shadows);
        assert_eq!(
            choices(&Appearance::default(), &wallpaper, &glass, &surfaces),
            crate::Choices::default()
        );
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
        let untinted_surfaces = Surfaces {
            tint: false,
            ..Surfaces::default()
        };
        let chosen = choices(
            &Appearance::default(),
            &WallpaperAccent::default(),
            &glass,
            &untinted_surfaces,
        );
        assert!(chosen.surface_tint.abs() < f32::EPSILON && chosen.glass_tint > 0.0);
    }

    fn wait_for_notification(
        looping: &mut meridian_loop::Loop,
        notified: &std::cell::Cell<usize>,
        expected: usize,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while notified.get() < expected && std::time::Instant::now() < deadline {
            looping
                .turn(Some(std::time::Duration::from_millis(20)))
                .expect("loop turn");
        }
        assert!(
            notified.get() >= expected,
            "watcher must fire at least {expected} times"
        );
    }

    #[test]
    fn session_choices_caches_while_following_and_invalidates_on_change() {
        use meridian_config::{
            Store,
            groups::{Appearance, Style},
        };

        use super::{Cached, Cell, Rc, RefCell, Session, Source};

        let mut looping = meridian_loop::Loop::new().expect("loop");
        let dir = tempfile::tempdir().expect("tempdir");
        let config = Store::at(dir.path());
        let cached = Rc::new(RefCell::new(Cached::default()));
        let session = Session(Source::Settings {
            config: config.clone(),
            following: RefCell::default(),
            cached: Rc::clone(&cached),
        });

        let notified = Rc::new(Cell::new(0_usize));
        let bump = Rc::clone(&notified);
        session.connect_changed(move || bump.set(bump.get() + 1));

        assert_eq!(session.choices().scheme, Scheme::Light);
        assert!(
            cached.borrow().choices.is_some(),
            "Session::choices must cache parsed TOML while file watcher is active"
        );

        config
            .update::<Appearance>(|appearance| appearance.style = Style::Dark)
            .expect("update appearance");

        wait_for_notification(&mut looping, &notified, 1);
        assert!(
            cached.borrow().choices.is_none(),
            "watcher must invalidate cached choices before next read"
        );
        assert_eq!(session.choices().scheme, Scheme::Dark);
        assert_eq!(
            cached.borrow().choices.map(|c| c.scheme),
            Some(Scheme::Dark)
        );
    }

    #[test]
    fn session_text_and_rendering_cache_while_following_and_invalidate_on_change() {
        use meridian_config::{
            Store,
            groups::{Fonts, Motion, Themes},
        };

        use super::{Cached, Cell, Rc, RefCell, Session, Source};

        let mut looping = meridian_loop::Loop::new().expect("loop");
        let dir = tempfile::tempdir().expect("tempdir");
        let config = Store::at(dir.path());
        let cached = Rc::new(RefCell::new(Cached::default()));
        let session = Session(Source::Settings {
            config: config.clone(),
            following: RefCell::default(),
            cached: Rc::clone(&cached),
        });

        let notified = Rc::new(Cell::new(0_usize));
        let bump = Rc::clone(&notified);
        session.connect_changed(move || bump.set(bump.get() + 1));

        let _ = session.text();
        let _ = session.rendering();
        assert!(cached.borrow().text.is_some());
        assert!(cached.borrow().rendering.is_some());

        let before = notified.get();
        config
            .update::<Motion>(|motion| {
                motion.speed = 2.0;
                motion.reduced_motion = true;
            })
            .expect("update motion");
        wait_for_notification(&mut looping, &notified, before + 1);
        assert!(cached.borrow().text.is_none());
        assert!(cached.borrow().rendering.is_none());
        let rendering = session.rendering();
        assert!((rendering.speed - 2.0).abs() < f64::EPSILON);
        assert!(rendering.reduced_motion);
        assert!(cached.borrow().rendering.is_some());

        let before = notified.get();
        config
            .update::<Fonts>(|fonts| {
                fonts.interface = "Inter 12".to_owned();
                fonts.monospace = "JetBrains Mono 11".to_owned();
                fonts.text_scaling = 1.25;
            })
            .expect("update fonts");
        wait_for_notification(&mut looping, &notified, before + 1);
        assert!(cached.borrow().text.is_none());
        assert!(cached.borrow().monospace.is_none());
        assert!(cached.borrow().rendering.is_none());
        assert_eq!(session.text(), ("Inter 12".to_owned(), 1.25));
        assert_eq!(session.monospace_font(), "JetBrains Mono 11");
        assert!(cached.borrow().text.is_some());
        assert!(cached.borrow().monospace.is_some());

        let before = notified.get();
        config
            .update::<Themes>(|themes| themes.icons = "TestIcons".to_owned())
            .expect("update themes");
        wait_for_notification(&mut looping, &notified, before + 1);
        assert!(cached.borrow().rendering.is_none());
        assert_eq!(session.rendering().icon_theme, "TestIcons");
        assert!(cached.borrow().rendering.is_some());
    }

    #[test]
    fn unwatched_session_does_not_cache_and_reads_fresh_updates() {
        use meridian_config::{
            Store,
            groups::{Appearance, Fonts, Motion, Style},
        };

        use super::{Cached, Rc, RefCell, Session, Source};

        let dir = tempfile::tempdir().expect("tempdir");
        let config = Store::at(dir.path());
        let cached = Rc::new(RefCell::new(Cached::default()));
        let session = Session(Source::Settings {
            config: config.clone(),
            following: RefCell::default(),
            cached: Rc::clone(&cached),
        });

        assert_eq!(session.choices().scheme, Scheme::Light);
        let _ = session.text();
        assert!(session.rendering().animations);
        assert!(cached.borrow().choices.is_none());
        assert!(cached.borrow().text.is_none());
        assert!(cached.borrow().rendering.is_none());

        config
            .update::<Appearance>(|appearance| appearance.style = Style::Dark)
            .expect("update appearance");
        config
            .update::<Fonts>(|fonts| {
                fonts.interface = "Sans 13".to_owned();
                fonts.text_scaling = 1.5;
            })
            .expect("update fonts");
        config
            .update::<Motion>(|motion| motion.animations = false)
            .expect("update motion");

        assert_eq!(session.choices().scheme, Scheme::Dark);
        assert_eq!(session.text(), ("Sans 13".to_owned(), 1.5));
        assert!(!session.rendering().animations);
        assert!(cached.borrow().choices.is_none());
        assert!(cached.borrow().text.is_none());
        assert!(cached.borrow().rendering.is_none());
    }

    #[test]
    fn portal_fallback_caches_while_following_and_invalidates_on_change() {
        use meridian_config::{
            Store,
            groups::{Appearance, Fonts, Motion, Style},
        };

        use super::{Cell, Portal, Rc, RefCell, Session, Source};

        let mut looping = meridian_loop::Loop::new().expect("loop");
        let dir = tempfile::tempdir().expect("tempdir");
        let config = Store::at(dir.path());
        let portal = Rc::new(Portal {
            ready: Cell::new(false),
            failed: Cell::new(false),
            fallback: config.clone(),
            following: RefCell::default(),
            cached: RefCell::default(),
            values: RefCell::default(),
            told: RefCell::default(),
            changes: RefCell::default(),
        });
        let session = Session(Source::Portal(Rc::clone(&portal)));

        let _ = session.choices();
        let _ = session.text();
        let _ = session.rendering();
        assert!(portal.cached.borrow().choices.is_none());
        assert!(portal.cached.borrow().text.is_none());
        assert!(portal.cached.borrow().rendering.is_none());

        let notified = Rc::new(Cell::new(0_usize));
        let bump = Rc::clone(&notified);
        session.connect_changed(move || bump.set(bump.get() + 1));
        portal.mark_failed();

        assert_eq!(session.choices().scheme, Scheme::Light);
        let _ = session.text();
        assert!(!session.rendering().reduced_motion);
        assert!(portal.cached.borrow().choices.is_some());
        assert!(portal.cached.borrow().text.is_some());
        assert!(portal.cached.borrow().rendering.is_some());

        config
            .update::<Appearance>(|appearance| appearance.style = Style::Dark)
            .expect("update appearance");
        config
            .update::<Fonts>(|fonts| fonts.text_scaling = 1.25)
            .expect("update fonts");
        config
            .update::<Motion>(|motion| motion.reduced_motion = true)
            .expect("update motion");

        wait_for_notification(&mut looping, &notified, 1);
        assert!(portal.cached.borrow().choices.is_none());
        assert!(portal.cached.borrow().text.is_none());
        assert!(portal.cached.borrow().rendering.is_none());
        assert_eq!(session.choices().scheme, Scheme::Dark);
        assert!((session.text().1 - 1.25).abs() < f64::EPSILON);
        assert!(session.rendering().reduced_motion);
        assert!(portal.cached.borrow().choices.is_some());
        assert!(portal.cached.borrow().text.is_some());
        assert!(portal.cached.borrow().rendering.is_some());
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

    #[test]
    fn non_meridian_portal_uses_standalone_defaults_ignoring_appearance_toml() {
        use std::collections::HashMap;

        use meridian_config::{
            Store,
            groups::{Appearance, Corners},
        };
        use zbus::zvariant::{OwnedValue, Value};

        use super::{APPEARANCE, Portal};

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::at(dir.path());
        store
            .update::<Appearance>(|appearance| {
                appearance.corners = Corners::Largest;
                appearance.simple_corners = false;
            })
            .expect("write appearance");

        let freedesktop: HashMap<String, OwnedValue> = HashMap::from([
            (
                "color-scheme".to_owned(),
                OwnedValue::try_from(Value::from(1u32)).expect("zvariant"),
            ),
            (
                "accent-color".to_owned(),
                OwnedValue::try_from(Value::from((0.0_f64, 0.5_f64, 1.0_f64))).expect("zvariant"),
            ),
        ]);
        let portal = Portal::of(HashMap::from([(APPEARANCE.to_owned(), freedesktop)]));
        let chosen = portal.choices_with(&store);

        assert_eq!((chosen.scheme, chosen.accent), (Scheme::Dark, 0x0080ff));
        assert!(
            (chosen.corner_scale - 1.0).abs() < f32::EPSILON,
            "expected standalone corner_scale 1.0, got {}",
            chosen.corner_scale
        );
        assert!(
            chosen.simple_corners,
            "expected standalone simple_corners = true"
        );
    }

    #[test]
    fn non_meridian_portal_honors_valid_standalone_appearance_toml() {
        use std::{collections::HashMap, fs};

        use meridian_config::Store;

        use super::Portal;

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::at(dir.path());
        let file = store.file("standalone-appearance");
        fs::create_dir_all(file.parent().expect("config folder")).expect("create config folder");
        fs::write(&file, "corners = \"large\"\nsimple-corners = false\n")
            .expect("write standalone-appearance.toml");

        let chosen = Portal::of(HashMap::new()).choices_with(&store);
        assert!((chosen.corner_scale - 1.5).abs() < f32::EPSILON);
        assert!(!chosen.simple_corners);
    }

    #[test]
    fn non_meridian_portal_falls_back_on_malformed_standalone_appearance_toml() {
        use std::{collections::HashMap, fs};

        use meridian_config::Store;

        use super::Portal;

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::at(dir.path());
        let file = store.file("standalone-appearance");
        fs::create_dir_all(file.parent().expect("config folder")).expect("create config folder");
        fs::write(&file, "corners = [broken\n")
            .expect("write malformed standalone-appearance.toml");

        let chosen = Portal::of(HashMap::new()).choices_with(&store);
        assert!((chosen.corner_scale - 1.0).abs() < f32::EPSILON);
        assert!(chosen.simple_corners);
    }

    #[test]
    fn meridian_session_uses_appearance_defaults() {
        use std::collections::HashMap;

        use meridian_config::Store;
        use zbus::zvariant::{OwnedValue, Value};

        use super::{MERIDIAN_APPEARANCE, Portal, cached_choices};

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::at(dir.path());

        let direct = cached_choices(&store, false, &std::cell::RefCell::default());
        assert!((direct.corner_scale - 1.5).abs() < f32::EPSILON);
        assert!(!direct.simple_corners);

        let meridian: HashMap<String, OwnedValue> = HashMap::from([(
            "corners".to_owned(),
            OwnedValue::try_from(Value::from("large")).expect("zvariant"),
        )]);
        let chosen = Portal::of(HashMap::from([(MERIDIAN_APPEARANCE.to_owned(), meridian)]))
            .choices_with(&store);
        assert!((chosen.corner_scale - 1.5).abs() < f32::EPSILON);
        assert!(!chosen.simple_corners);
    }

    #[test]
    fn non_meridian_portal_watches_and_reloads_standalone_appearance_toml() {
        use std::fs;

        use meridian_config::Store;

        use super::{Cell, Portal, Rc, RefCell, Session, Source};

        let mut looping = meridian_loop::Loop::new().expect("loop");
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::at(dir.path());
        let portal = Rc::new(Portal {
            ready: Cell::new(true),
            failed: Cell::new(false),
            fallback: store.clone(),
            following: RefCell::default(),
            cached: RefCell::default(),
            values: RefCell::default(),
            told: RefCell::default(),
            changes: RefCell::default(),
        });
        let session = Session(Source::Portal(Rc::clone(&portal)));
        let notified = Rc::new(Cell::new(0_usize));
        let bump = Rc::clone(&notified);
        session.connect_changed(move || bump.set(bump.get() + 1));

        let initial = session.choices();
        assert!((initial.corner_scale - 1.0).abs() < f32::EPSILON);
        assert!(initial.simple_corners);

        let file = store.file("standalone-appearance");
        fs::create_dir_all(file.parent().expect("config folder")).expect("create config folder");
        fs::write(&file, "corners = \"small\"\nsimple-corners = false\n")
            .expect("write standalone-appearance.toml");

        wait_for_notification(&mut looping, &notified, 1);
        let updated = session.choices();
        assert!((updated.corner_scale - 0.5).abs() < f32::EPSILON);
        assert!(!updated.simple_corners);
    }
}

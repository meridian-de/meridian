//! What the keyboard keeps of how it was set out: its mode, how tall its
//! keys are along the bottom, how wide the centered ones are and where the
//! floating one is, apart for landscape and portrait, the side the one-handed one keeps to and the
//! rows it adds; the room windows keep from the display's sides, which the
//! keys along the bottom keep too, whether the keys are pinned up, and the
//! gesture handle's strip along a Mobile display's bottom.

use std::rc::Rc;

use gio::prelude::*;

use crate::layout::Extras;

const SCHEMA: &str = "org.meridian.keyboard";
const BEHAVIOUR: &str = "org.meridian.behaviour";
const MOBILE: &str = "org.meridian.mobile";
const GESTURE_HANDLE: &str = "gesture-handle";
const HANDLE_HEIGHT: &str = "gesture-handle-height";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Along the bottom of the display.
    Docked,
    /// Along the bottom, the keys a block in its middle.
    Centred,
    Floating,
    /// Along the bottom, in two halves.
    Split,
    /// Along the bottom, narrowed to one side.
    OneHanded,
}

impl Mode {
    pub const ALL: [Self; 5] = [
        Self::Docked,
        Self::Centred,
        Self::Floating,
        Self::Split,
        Self::OneHanded,
    ];

    fn nick(self) -> &'static str {
        match self {
            Self::Docked => "docked",
            Self::Centred => "centred",
            Self::Floating => "floating",
            Self::Split => "split",
            Self::OneHanded => "one-handed",
        }
    }

    fn from_nick(nick: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|mode| mode.nick() == nick)
            .unwrap_or(Self::Docked)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    Landscape,
    Portrait,
}

impl Orientation {
    pub fn of(width: i32, height: i32) -> Self {
        if width >= height {
            Self::Landscape
        } else {
            Self::Portrait
        }
    }

    fn key(self, name: &str) -> String {
        match self {
            Self::Landscape => format!("{name}-landscape"),
            Self::Portrait => format!("{name}-portrait"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub fn other(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

/// The floating keyboard's place and size: how far from the left and the
/// bottom of the display, how wide its keys and how tall their rows; each
/// none until moved or resized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Floating {
    pub left: Option<i32>,
    pub bottom: Option<i32>,
    pub width: Option<i32>,
    pub row: Option<i32>,
}

/// The keyboard's settings, or defaults kept in memory where they are not
/// installed.
pub struct Kept {
    settings: Option<gio::Settings>,
    behaviour: Option<gio::Settings>,
    mobile: Option<gio::Settings>,
}

fn installed(schema: &str) -> bool {
    gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(schema, true))
        .is_some()
}

impl Kept {
    pub fn new() -> Self {
        let installed_here = installed(SCHEMA);
        if !installed_here {
            tracing::warn!("{SCHEMA} is not installed, so nothing is kept");
        }
        Self {
            settings: installed_here.then(|| gio::Settings::new(SCHEMA)),
            behaviour: installed(BEHAVIOUR).then(|| gio::Settings::new(BEHAVIOUR)),
            mobile: installed(MOBILE)
                .then(|| gio::Settings::new(MOBILE))
                .filter(|mobile| {
                    mobile.settings_schema().is_some_and(|schema| {
                        schema.has_key(GESTURE_HANDLE) && schema.has_key(HANDLE_HEIGHT)
                    })
                }),
        }
    }

    /// How tall the gesture handle's strip along the bottom of a Mobile
    /// display is: none while the handle is off or not installed.
    pub fn handle_strip(&self) -> i32 {
        self.mobile
            .as_ref()
            .filter(|mobile| mobile.boolean(GESTURE_HANDLE))
            .map_or(0, |mobile| mobile.int(HANDLE_HEIGHT))
    }

    /// The room windows filling the display keep from its sides and bottom
    /// while they tile, as the keys along the bottom do to line up with
    /// them; none otherwise.
    pub fn docked_gap(&self) -> i32 {
        self.behaviour
            .as_ref()
            .filter(|behaviour| {
                behaviour.boolean("edge-tiling") && behaviour.boolean("window-gaps")
            })
            .map_or(0, |behaviour| behaviour.int("tile-gap-outer").max(1))
    }

    /// The mode kept for `orientation`, else the device's default.
    pub fn mode(&self, orientation: Orientation) -> Mode {
        self.settings.as_ref().map_or(Mode::Docked, |settings| {
            let mode = meridian_device::value(settings, &orientation.key("mode"));
            Mode::from_nick(mode.str().unwrap_or_default())
        })
    }

    pub fn set_mode(&self, orientation: Orientation, mode: Mode) {
        self.write(&orientation.key("mode"), &mode.nick().to_variant());
    }

    /// How tall the keys are along the bottom, of the height that suits
    /// the display.
    pub fn height(&self, orientation: Orientation) -> f64 {
        self.settings
            .as_ref()
            .map_or(1.0, |settings| settings.double(&orientation.key("height")))
    }

    pub fn set_height(&self, orientation: Orientation, height: f64) {
        self.write(&orientation.key("height"), &height.to_variant());
    }

    /// How wide the centered keys are, none until resized.
    pub fn centred_width(&self, orientation: Orientation) -> Option<i32> {
        self.settings
            .as_ref()
            .map(|settings| settings.int(&orientation.key("centred-width")))
            .filter(|width| *width >= 0)
    }

    pub fn set_centred_width(&self, orientation: Orientation, width: Option<i32>) {
        self.write(
            &orientation.key("centred-width"),
            &width.unwrap_or(-1).to_variant(),
        );
    }

    pub fn floating(&self, orientation: Orientation) -> Floating {
        let Some(settings) = &self.settings else {
            return Floating::default();
        };
        let (left, bottom, width, row): (i32, i32, i32, i32) =
            settings.get(&orientation.key("floating"));
        let set = |value: i32| (value >= 0).then_some(value);
        Floating {
            left: set(left),
            bottom: set(bottom),
            width: set(width),
            row: set(row),
        }
    }

    pub fn set_floating(&self, orientation: Orientation, floating: Floating) {
        let unset = |value: Option<i32>| value.unwrap_or(-1);
        let value = (
            unset(floating.left),
            unset(floating.bottom),
            unset(floating.width),
            unset(floating.row),
        );
        self.write(&orientation.key("floating"), &value.to_variant());
    }

    pub fn side(&self) -> Side {
        match self
            .settings
            .as_ref()
            .map(|settings| settings.string("one-handed-side"))
        {
            Some(side) if side == "left" => Side::Left,
            _ => Side::Right,
        }
    }

    pub fn set_side(&self, side: Side) {
        let nick = match side {
            Side::Left => "left",
            Side::Right => "right",
        };
        self.write("one-handed-side", &nick.to_variant());
    }

    pub fn extras(&self) -> Extras {
        self.settings
            .as_ref()
            .map_or_else(Extras::default, |settings| Extras {
                keys: settings.boolean("extra-keys"),
                digits: settings.boolean("number-row"),
            })
    }

    /// Whether a finger moving across the letters glides a word.
    pub fn glides(&self) -> bool {
        self.settings
            .as_ref()
            .is_none_or(|settings| settings.boolean("glide"))
    }

    /// Whether a trail follows the gliding finger.
    pub fn glide_trail(&self) -> bool {
        self.settings
            .as_ref()
            .is_none_or(|settings| settings.boolean("glide-trail"))
    }

    /// Whether words are offered as one is typed, and whether space
    /// corrects one the words do not know.
    pub fn completes(&self) -> bool {
        self.settings
            .as_ref()
            .is_none_or(|settings| settings.boolean("completions"))
    }

    pub fn corrects(&self) -> bool {
        self.settings
            .as_ref()
            .is_none_or(|settings| settings.boolean("autocorrect"))
    }

    /// The words the user added.
    pub fn own_words(&self) -> Vec<String> {
        self.settings
            .as_ref()
            .map(|settings| {
                settings
                    .strv("words")
                    .iter()
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn keep_word(&self, word: &str) {
        let mut words = self.own_words();
        if !words.iter().any(|kept| kept == word) {
            words.push(word.to_owned());
            self.write("words", &words.to_variant());
        }
    }

    pub fn set_extra_keys(&self, shown: bool) {
        self.write("extra-keys", &shown.to_variant());
    }

    /// Whether the keys are pinned up, staying until sent down by hand.
    pub fn pinned(&self) -> bool {
        self.behaviour
            .as_ref()
            .is_some_and(|behaviour| behaviour.boolean("on-screen-keyboard-pinned"))
    }

    pub fn set_pinned(&self, pinned: bool) {
        if let Some(behaviour) = &self.behaviour
            && let Err(error) = behaviour.set_boolean("on-screen-keyboard-pinned", pinned)
        {
            tracing::warn!("cannot keep the keys pinned: {error}");
        }
    }

    /// Runs `changed` as any of it changes, here or elsewhere.
    pub fn connect_changed(&self, changed: impl Fn() + 'static) {
        let changed = Rc::new(changed);
        if let Some(settings) = &self.settings {
            let changed = Rc::clone(&changed);
            settings.connect_changed(None, move |_, _| changed());
        }
        if let Some(behaviour) = &self.behaviour {
            let changed = Rc::clone(&changed);
            behaviour.connect_changed(None, move |_, key| {
                if matches!(
                    key,
                    "edge-tiling"
                        | "window-gaps"
                        | "tile-gap-outer"
                        | "on-screen-keyboard-pinned"
                        | meridian_device::DEVICE_TYPE
                ) {
                    changed();
                }
            });
        }
        if let Some(mobile) = &self.mobile {
            mobile.connect_changed(None, move |_, key| {
                if matches!(key, GESTURE_HANDLE | HANDLE_HEIGHT) {
                    changed();
                }
            });
        }
    }

    fn write(&self, key: &str, value: &glib::Variant) {
        if let Some(settings) = &self.settings
            && let Err(error) = settings.set_value(key, value)
        {
            tracing::warn!("cannot keep the keyboard's {key}: {error}");
        }
    }
}

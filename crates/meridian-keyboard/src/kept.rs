//! What the keyboard keeps of how it was set out: its mode, how tall its
//! keys are along the bottom, how wide the centered ones are and where the
//! floating one is, apart for landscape and portrait, the side the one-handed one keeps to and the
//! rows it adds; the room windows keep from the display's sides, which the
//! keys along the bottom keep too, and whether the keys are pinned up.

use std::{
    cell::RefCell,
    os::fd::{AsFd, AsRawFd},
    rc::Rc,
};

use gio::prelude::*;
use meridian_config::{
    Group, Store,
    groups::{self, FloatingKeys, KeysMode},
};

use crate::layout::Extras;

const BEHAVIOUR: &str = "org.meridian.behaviour";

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

/// The keyboard's settings, read once until they change.
pub struct Kept {
    keyboard: Rc<RefCell<Option<groups::Keyboard>>>,
    windows: Rc<RefCell<Option<groups::Windows>>>,
    behaviour: Option<gio::Settings>,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
}

fn installed(schema: &str) -> bool {
    gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(schema, true))
        .is_some()
}

fn store() -> Store {
    Store::desktop().on(meridian_device::current())
}

impl From<KeysMode> for Mode {
    fn from(mode: KeysMode) -> Self {
        match mode {
            KeysMode::Docked => Self::Docked,
            KeysMode::Centred => Self::Centred,
            KeysMode::Floating => Self::Floating,
            KeysMode::Split => Self::Split,
            KeysMode::OneHanded => Self::OneHanded,
        }
    }
}

impl From<Mode> for KeysMode {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Docked => Self::Docked,
            Mode::Centred => Self::Centred,
            Mode::Floating => Self::Floating,
            Mode::Split => Self::Split,
            Mode::OneHanded => Self::OneHanded,
        }
    }
}

impl Orientation {
    fn kept_in(
        self,
        keyboard: &mut groups::Keyboard,
    ) -> (&mut KeysMode, &mut f64, &mut Option<u32>, &mut FloatingKeys) {
        match self {
            Self::Landscape => (
                &mut keyboard.mode_landscape,
                &mut keyboard.height_landscape,
                &mut keyboard.centred_width_landscape,
                &mut keyboard.floating_landscape,
            ),
            Self::Portrait => (
                &mut keyboard.mode_portrait,
                &mut keyboard.height_portrait,
                &mut keyboard.centred_width_portrait,
                &mut keyboard.floating_portrait,
            ),
        }
    }
}

impl Kept {
    pub fn new() -> Self {
        Self {
            keyboard: Rc::default(),
            windows: Rc::default(),
            behaviour: installed(BEHAVIOUR).then(|| gio::Settings::new(BEHAVIOUR)),
            changed: RefCell::new(None),
        }
    }

    fn read(&self) -> groups::Keyboard {
        if let Some(keyboard) = &*self.keyboard.borrow() {
            return keyboard.clone();
        }
        let keyboard = store().get::<groups::Keyboard>();
        self.keyboard.replace(Some(keyboard.clone()));
        keyboard
    }

    fn change(&self, change: impl FnOnce(&mut groups::Keyboard)) {
        match store().update(change) {
            Ok(keyboard) => {
                self.keyboard.replace(Some(keyboard));
                let changed = self.changed.borrow().clone();
                if let Some(changed) = changed {
                    changed();
                }
            }
            Err(error) => tracing::warn!("the keyboard's settings were not kept: {error}"),
        }
    }

    /// The room windows filling the display keep from its sides and bottom
    /// while they tile, as the keys along the bottom do to line up with
    /// them; none otherwise.
    pub fn docked_gap(&self) -> i32 {
        let windows = self
            .windows
            .borrow_mut()
            .get_or_insert_with(|| Store::desktop().get())
            .clone();
        if windows.edge_tiling {
            i32::try_from(windows.gaps().1).unwrap_or(0)
        } else {
            0
        }
    }

    /// The mode kept for `orientation`, else the device's default.
    pub fn mode(&self, orientation: Orientation) -> Mode {
        Mode::from(*orientation.kept_in(&mut self.read()).0)
    }

    pub fn set_mode(&self, orientation: Orientation, mode: Mode) {
        self.change(|keyboard| *orientation.kept_in(keyboard).0 = mode.into());
    }

    /// How tall the keys are along the bottom, of the height that suits
    /// the display.
    pub fn height(&self, orientation: Orientation) -> f64 {
        let heights = groups::Keyboard::HEIGHTS;
        (*orientation.kept_in(&mut self.read()).1).clamp(*heights.start(), *heights.end())
    }

    pub fn set_height(&self, orientation: Orientation, height: f64) {
        self.change(|keyboard| *orientation.kept_in(keyboard).1 = height);
    }

    /// How wide the centered keys are, none until resized.
    pub fn centred_width(&self, orientation: Orientation) -> Option<i32> {
        (*orientation.kept_in(&mut self.read()).2).and_then(|width| i32::try_from(width).ok())
    }

    pub fn set_centred_width(&self, orientation: Orientation, width: Option<i32>) {
        let width = width.and_then(|width| u32::try_from(width).ok());
        self.change(|keyboard| *orientation.kept_in(keyboard).2 = width);
    }

    pub fn floating(&self, orientation: Orientation) -> Floating {
        let kept = *orientation.kept_in(&mut self.read()).3;
        Floating {
            left: kept.left,
            bottom: kept.bottom,
            width: kept.width,
            row: kept.row,
        }
    }

    pub fn set_floating(&self, orientation: Orientation, floating: Floating) {
        let kept = FloatingKeys {
            left: floating.left,
            bottom: floating.bottom,
            width: floating.width,
            row: floating.row,
        };
        self.change(|keyboard| *orientation.kept_in(keyboard).3 = kept);
    }

    pub fn side(&self) -> Side {
        match self.read().one_handed_side {
            groups::Side::Left => Side::Left,
            groups::Side::Right => Side::Right,
        }
    }

    pub fn set_side(&self, side: Side) {
        let side = match side {
            Side::Left => groups::Side::Left,
            Side::Right => groups::Side::Right,
        };
        self.change(|keyboard| keyboard.one_handed_side = side);
    }

    pub fn extras(&self) -> Extras {
        let keyboard = self.read();
        Extras {
            keys: keyboard.extra_keys,
            digits: keyboard.number_row,
        }
    }

    /// Whether a finger moving across the letters glides a word.
    pub fn glides(&self) -> bool {
        self.read().glide
    }

    /// Whether a trail follows the gliding finger.
    pub fn glide_trail(&self) -> bool {
        self.read().glide_trail
    }

    /// Whether words are offered as one is typed, and whether space
    /// corrects one the words do not know.
    pub fn completes(&self) -> bool {
        self.read().completions
    }

    pub fn corrects(&self) -> bool {
        self.read().autocorrect
    }

    /// The words the user added.
    pub fn own_words(&self) -> Vec<String> {
        self.read().words
    }

    pub fn keep_word(&self, word: &str) {
        self.change(|keyboard| {
            if !keyboard.words.iter().any(|kept| kept == word) {
                keyboard.words.push(word.to_owned());
            }
        });
    }

    pub fn set_extra_keys(&self, shown: bool) {
        self.change(|keyboard| keyboard.extra_keys = shown);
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
        let changed: Rc<dyn Fn()> = Rc::new(changed);
        self.changed.replace(Some(Rc::clone(&changed)));
        match Store::desktop().watch() {
            Ok(mut watcher) => {
                let (keyboard, windows) = (Rc::clone(&self.keyboard), Rc::clone(&self.windows));
                let changed = Rc::clone(&changed);
                glib_unix::unix_fd_add_local(
                    watcher.as_fd().as_raw_fd(),
                    glib::IOCondition::IN,
                    move |_, _| {
                        let written = watcher.changed();
                        if written.iter().any(|name| name == groups::Keyboard::NAME) {
                            keyboard.take();
                            changed();
                        } else if written.iter().any(|name| name == groups::Windows::NAME) {
                            windows.take();
                            changed();
                        }
                        glib::ControlFlow::Continue
                    },
                );
            }
            Err(error) => tracing::warn!("the keyboard's settings are not followed: {error}"),
        }
        if let Some(behaviour) = &self.behaviour {
            let keyboard = Rc::clone(&self.keyboard);
            behaviour.connect_changed(None, move |_, key| {
                if key == meridian_device::DEVICE_TYPE {
                    // Its defaults are another device's.
                    keyboard.take();
                }
                if matches!(
                    key,
                    "on-screen-keyboard-pinned" | meridian_device::DEVICE_TYPE
                ) {
                    changed();
                }
            });
        }
    }
}

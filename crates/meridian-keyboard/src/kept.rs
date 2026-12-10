//! What the keyboard keeps of how it was set out: its mode, how tall its
//! keys are along the bottom, how wide the centered ones are and where the
//! floating one is, apart for landscape and portrait, the side the one-handed one keeps to and the
//! rows it adds; the room windows keep from the display's sides, which the
//! keys along the bottom keep too, and whether the keys are pinned up.

use std::{cell::RefCell, rc::Rc};

use meridian_config::{
    Group, Store,
    groups::{self, FloatingKeys, KeysMode},
};
use meridian_loop::SettingsWriter;

use crate::layout::Extras;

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

type Notify = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// The keyboard's settings, read once until they change.
pub struct Kept {
    keyboard: Rc<RefCell<Option<groups::Keyboard>>>,
    windows: Rc<RefCell<Option<groups::Windows>>>,
    /// Whether the keys are pinned up, among the toggles, read once until
    /// they change.
    toggles: Rc<RefCell<Option<groups::Toggles>>>,
    writer: Rc<RefCell<Option<SettingsWriter>>>,
    changed: Notify,
    read_only: bool,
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
    pub fn new(read_only: bool) -> Self {
        Self {
            keyboard: Rc::default(),
            windows: Rc::default(),
            toggles: Rc::default(),
            writer: Rc::default(),
            changed: Rc::default(),
            read_only,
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

    fn read_toggles(&self) -> groups::Toggles {
        self.toggles
            .borrow_mut()
            .get_or_insert_with(|| Store::desktop().get())
            .clone()
    }

    fn notify(&self) {
        let changed = self.changed.borrow().clone();
        if let Some(changed) = changed {
            changed();
        }
    }

    fn with_writer<T>(&self, use_writer: impl FnOnce(&SettingsWriter) -> Option<T>) -> Option<T> {
        let mut slot = self.writer.borrow_mut();
        let writer = if let Some(writer) = slot.as_ref() {
            writer
        } else {
            let keyboard = Rc::clone(&self.keyboard);
            let toggles = Rc::clone(&self.toggles);
            let changed = Rc::clone(&self.changed);
            let started = SettingsWriter::start(move |name, last| {
                if !last {
                    return;
                }
                if name == groups::Keyboard::NAME {
                    keyboard.take();
                } else if name == groups::Toggles::NAME {
                    toggles.take();
                }
                let notify = changed.borrow().clone();
                if let Some(notify) = notify {
                    notify();
                }
            });
            match started {
                Ok(writer) => slot.insert(writer),
                Err(error) => {
                    tracing::warn!("the settings writer's thread did not start: {error}");
                    return None;
                }
            }
        };
        use_writer(writer)
    }

    fn change(&self, change: impl FnOnce(&mut groups::Keyboard) + Clone + Send + 'static) {
        if self.read_only {
            return;
        }
        let was = self.read();
        let updated = self.with_writer(|writer| writer.change(store(), &was, change));
        if let Some(now) = updated {
            self.keyboard.replace(Some(now));
            self.notify();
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
        self.change(move |keyboard| *orientation.kept_in(keyboard).0 = mode.into());
    }

    /// How tall the keys are along the bottom, of the height that suits
    /// the display.
    pub fn height(&self, orientation: Orientation) -> f64 {
        *orientation.kept_in(&mut self.read()).1
    }

    /// Keeps the keys as a resize left them, in one write: their height,
    /// brought within the heights they take, the centered keys' width, and
    /// where they float.
    pub fn set_size(
        &self,
        orientation: Orientation,
        height: f64,
        centred_width: Option<i32>,
        floating: Floating,
    ) {
        let heights = groups::Keyboard::HEIGHTS;
        let height = height.clamp(*heights.start(), *heights.end());
        let centred_width = centred_width.and_then(|width| u32::try_from(width).ok());
        self.change(move |keyboard| {
            let (_, kept_height, kept_width, kept_floating) = orientation.kept_in(keyboard);
            *kept_height = height;
            *kept_width = centred_width;
            *kept_floating = floating.into();
        });
    }

    /// How wide the centered keys are, none until resized.
    pub fn centred_width(&self, orientation: Orientation) -> Option<i32> {
        (*orientation.kept_in(&mut self.read()).2).and_then(|width| i32::try_from(width).ok())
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
        self.change(move |keyboard| *orientation.kept_in(keyboard).3 = floating.into());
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
        self.change(move |keyboard| keyboard.one_handed_side = side);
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
        let word = word.to_owned();
        self.change(move |keyboard| {
            if !keyboard.words.iter().any(|kept| kept == &word) {
                keyboard.words.push(word);
            }
        });
    }

    pub fn set_extra_keys(&self, shown: bool) {
        self.change(move |keyboard| keyboard.extra_keys = shown);
    }

    /// Whether the keys are pinned up, staying until sent down by hand.
    pub fn pinned(&self) -> bool {
        self.read_toggles().on_screen_keyboard_pinned
    }

    pub fn set_pinned(&self, pinned: bool) {
        if self.read_only {
            return;
        }
        let was = self.read_toggles();
        let updated = self.with_writer(|writer| {
            writer.change(
                Store::desktop(),
                &was,
                move |toggles: &mut groups::Toggles| {
                    toggles.on_screen_keyboard_pinned = pinned;
                },
            )
        });
        if let Some(now) = updated {
            self.toggles.replace(Some(now));
            self.notify();
        }
    }

    /// Runs `changed` as any of it changes, here or elsewhere.
    pub fn connect_changed(&self, changed: impl Fn() + 'static) {
        let changed: Rc<dyn Fn()> = Rc::new(changed);
        self.changed.replace(Some(Rc::clone(&changed)));
        let (keyboard, windows, toggles, writer) = (
            Rc::clone(&self.keyboard),
            Rc::clone(&self.windows),
            Rc::clone(&self.toggles),
            Rc::clone(&self.writer),
        );
        let following = meridian_loop::follow(
            &Store::desktop(),
            &[
                groups::DeviceSettings::NAME,
                groups::Keyboard::NAME,
                groups::Toggles::NAME,
                groups::Windows::NAME,
            ],
            move |written| {
                let any = |group: &str| written.iter().any(|name| name == group);
                let pending = |name: &str| {
                    writer
                        .borrow()
                        .as_ref()
                        .is_some_and(|writer| writer.is_pending(name))
                };
                if any(groups::DeviceSettings::NAME) {
                    meridian_device::forget();
                }
                // The device type gives the keyboard another device's defaults.
                if (any(groups::Keyboard::NAME) || any(groups::DeviceSettings::NAME))
                    && !pending(groups::Keyboard::NAME)
                {
                    keyboard.take();
                }
                if any(groups::Windows::NAME) {
                    windows.take();
                }
                if any(groups::Toggles::NAME) && !pending(groups::Toggles::NAME) {
                    toggles.take();
                }
                changed();
            },
        );
        if let Some(following) = following {
            following.keep();
        }
    }
}

impl From<Floating> for FloatingKeys {
    fn from(floating: Floating) -> Self {
        Self {
            left: floating.left,
            bottom: floating.bottom,
            width: floating.width,
            row: floating.row,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_kept_ignores_mutations_without_starting_writer() {
        let kept = Kept::new(true);
        kept.set_mode(Orientation::Landscape, Mode::Floating);
        kept.set_extra_keys(true);
        kept.set_pinned(true);
        kept.keep_word("secret");
        assert!(kept.writer.borrow().is_none());
    }
}

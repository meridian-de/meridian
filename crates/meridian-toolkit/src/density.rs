//! How roomy rows and controls are: tighter under a pointer, roomier while
//! the app is used by touch, as the input it took last asks. Each app keeps
//! its own and is described again when it changes; its views read it as
//! they are made, the description being the only thing running then.

use std::cell::Cell;

use crate::{seat::Input, view::Finger};

thread_local! {
    static TOUCH: Cell<bool> = const { Cell::new(false) };
}

/// Whether the app being described was last used by touch.
#[must_use]
pub fn touch_density() -> bool {
    TOUCH.get()
}

pub(crate) fn describing(touch: bool) {
    TOUCH.set(touch);
}

/// `pointer`, or `touch` while the app is used by touch.
#[must_use]
pub fn density_sized(pointer: f32, touch: f32) -> f32 {
    if touch_density() { touch } else { pointer }
}

pub(crate) fn used_by_touch(input: &Input) -> Option<bool> {
    Some(match input {
        Input::Down { by, .. } => matches!(by, Finger::Touch(_)),
        Input::Moved {
            by: Finger::Pointer,
            ..
        }
        | Input::Scroll { .. }
        | Input::Secondary { .. }
        | Input::Middle { .. } => false,
        _ => return None,
    })
}

pub(crate) fn with_touch<R>(touch: bool, f: impl FnOnce() -> R) -> R {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            TOUCH.set(self.0);
        }
    }
    let _reset = Reset(TOUCH.replace(touch));
    f()
}

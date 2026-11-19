//! How roomy rows and controls are: tighter under a pointer, roomier while
//! the app is used by touch, as the input it took last asks. Each app keeps
//! its own and is described again when it changes; its views read it as
//! they are made, the description being the only thing running then.

use std::cell::Cell;

use crate::{seat::Input, view::Finger};

thread_local! {
    static TOUCH: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn touch() -> bool {
    TOUCH.get()
}

pub(crate) fn describing(touch: bool) {
    TOUCH.set(touch);
}

pub(crate) fn sized(pointer: f32, touch: f32) -> f32 {
    if self::touch() { touch } else { pointer }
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

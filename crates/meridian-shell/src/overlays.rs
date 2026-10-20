//! Show Apps, the clipboard history, the emoji picker and the color picked
//! come over everything else, one at a time: opening one closes the one
//! open.

use std::cell::RefCell;

type Open = (&'static str, Box<dyn Fn()>);

#[derive(Default)]
pub struct Overlays {
    open: RefCell<Option<Open>>,
}

impl Overlays {
    /// `name` is opening, and `close` closes it; the one open before, if
    /// another, is closed.
    pub fn opening(&self, name: &'static str, close: impl Fn() + 'static) {
        let before = self.open.replace(Some((name, Box::new(close))));
        if let Some((other, close)) = before
            && other != name
        {
            close();
        }
    }

    /// `name` has closed.
    pub fn closed(&self, name: &'static str) {
        self.open.borrow_mut().take_if(|(open, _)| *open == name);
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use super::Overlays;

    #[test]
    fn opening_one_closes_the_other() {
        let overlays = Overlays::default();
        let closed = Rc::new(Cell::new(0));
        let counted = Rc::clone(&closed);
        overlays.opening("apps", move || counted.set(counted.get() + 1));
        overlays.opening("apps", || {});
        assert_eq!(closed.get(), 0, "the same one again");
        let counted = Rc::clone(&closed);
        overlays.opening("clipboard", move || counted.set(counted.get() + 1));
        overlays.opening("emoji", || {});
        assert_eq!(closed.get(), 1);
        overlays.closed("emoji");
        overlays.opening("apps", || {});
        assert_eq!(closed.get(), 1, "none open to close");
    }
}

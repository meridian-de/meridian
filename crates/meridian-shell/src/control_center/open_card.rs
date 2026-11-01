//! Where the Control Center's card is while it is open, on its display, for
//! the dock to give way to it.

use std::cell::RefCell;

use crate::wayland::Rect;

#[derive(Default)]
pub struct OpenCard {
    place: RefCell<Option<(String, Rect)>>,
    followers: RefCell<Vec<Box<dyn Fn()>>>,
}

impl OpenCard {
    /// `follower` is told each time the card moves, grows, opens or closes.
    pub fn follow(&self, follower: impl Fn() + 'static) {
        self.followers.borrow_mut().push(Box::new(follower));
    }

    /// The card is at `place` on the display of that name, or closed.
    pub fn set(&self, place: Option<(String, Rect)>) {
        if *self.place.borrow() == place {
            return;
        }
        self.place.replace(place);
        for follower in self.followers.borrow().iter() {
            follower();
        }
    }

    /// Whether the card, open on the display `output`, is over `rect` there.
    pub fn over(&self, output: &str, rect: &Rect) -> bool {
        self.place
            .borrow()
            .as_ref()
            .is_some_and(|(on, place)| on == output && place.intersects(rect))
    }
}

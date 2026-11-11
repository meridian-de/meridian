//! Home on a Mobile display recedes as an app grows over it out of its
//! icon, and comes forward again as one goes back into it: as far as the
//! app covers it.

use std::time::Instant;

use crate::{animation::Kind, outputs::Output, shell::output_area, state::Shell};

impl Shell {
    /// How far home on `output` is covered, from 0 where nothing is over it
    /// to 1 where an app fills it: by a launch's card as it grows, and by
    /// an app's window as it comes out of its icon or goes back in.
    pub fn home_covered(&self, output: &Output, now: Instant) -> f64 {
        let name = output.name();
        let area = output_area(output).to_f64();
        let cards = self
            .launches
            .cards
            .iter()
            .filter(|card| card.output == name)
            .map(|card| card.covering(now));
        let windows = self
            .held_on(output)
            .map(|window| window.motion.map_or(1.0, |motion| motion.shown(now)));
        let closing = self
            .closing
            .iter()
            .filter(|closing| {
                closing.motion.kind == Kind::Minimize
                    && closing.snapshot.pose().frame.overlaps(area)
            })
            .map(|closing| closing.motion.shown(now));
        cards.chain(windows).chain(closing).fold(0.0, f64::max)
    }
}

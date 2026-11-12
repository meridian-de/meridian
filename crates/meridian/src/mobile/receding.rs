//! Home on a Mobile display recedes as an app grows over it out of its
//! icon, and comes forward again as one goes back into it: as far as the
//! app covers it.

use std::time::Instant;

use crate::{animation::Kind, outputs::Output, shell::output_area, state::Shell};

impl Shell {
    /// How far home on `output` is covered, from 0 where nothing is over it
    /// to 1 where an app fills it: by a launch's card as it grows, and by
    /// an app's window as it comes out of its icon or goes back in; and
    /// whether one of them rests over all of it, hiding it.
    pub fn home_covered(&self, output: &Output, now: Instant) -> (f64, bool) {
        let name = output.name();
        let area = output_area(output).to_f64();
        let cards = self
            .launches
            .cards
            .iter()
            .filter(|card| card.output == name)
            .map(|card| {
                let covering = card.covering(now);
                (covering, covering >= 1.0)
            });
        let windows = self.held_on(output).map(|window| {
            let shown = window.motion.map_or(1.0, |motion| motion.shown(now));
            (shown, shown >= 1.0)
        });
        // One held in its middle covers it with glass, never whole.
        let centred = self
            .windows
            .iter()
            .filter(|window| {
                window.held_centred
                    && self.shows(window)
                    && self.workspaces.output_of(window.workspace) == Some(name.as_str())
            })
            .map(|window| (window.motion.map_or(1.0, |motion| motion.shown(now)), false));
        // Put aside as they set out, those going home still cover it on
        // their way, from wherever they set out: from a card, not whole.
        let going = self
            .windows
            .iter()
            .filter(|window| {
                window.aside
                    && (window.held_filling && window.filling() == Some(output)
                        || window.held_centred
                            && self.workspaces.output_of(window.workspace) == Some(name.as_str()))
            })
            .filter_map(|window| window.motion)
            .map(|motion| (motion.shown(now), false));
        let closing = self
            .closing
            .iter()
            .filter(|closing| {
                closing.motion.kind == Kind::Minimize
                    && closing.snapshot.pose().frame.overlaps(area)
            })
            .map(|closing| (closing.motion.shown(now), false));
        cards
            .chain(windows)
            .chain(centred)
            .chain(going)
            .chain(closing)
            .fold((0.0, false), |(share, hidden), (covering, whole)| {
                (share.max(covering), hidden || whole)
            })
    }
}

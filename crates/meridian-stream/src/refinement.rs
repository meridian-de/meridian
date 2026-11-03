//! A still display's last frame coded again until the encoder has nothing finer
//! to add. The first picture of a change gets what the rate allows one picture,
//! and a display drawing nothing new would leave it so, blurred and blocky. Each
//! refinement is predicted from the picture before, and rate control lowers its
//! quantizer as the bits it was not given come back to it, down to the finest
//! it may choose. There some pictures, fine text above all, never come out
//! empty: the encoder goes on coding about as much each time, and refinement
//! ends once a picture is no smaller than the one before.
//!
//! A refinement goes a quarter of a refresh after a frame would have come had
//! the display changed, so that a frame coming next finds the encoder done with
//! it so the new frame never queues behind it. That only holds where the encoder codes a
//! picture in the rest of the refresh, so nothing is refined where it cannot.

use std::time::{Duration, Instant};

/// Pictures in a row coded with nothing in them, after which a picture whose
/// quantizer cannot be read is taken to be as fine as it gets.
const EMPTY_IN_A_ROW: u32 = 3;
/// What the shortest refresh is taken to be, so that a refresh of nothing never
/// stalls the count of them.
const SHORTEST_PERIOD: Duration = Duration::from_millis(1);

#[derive(Debug, Default)]
pub struct Refinement {
    next: Option<Instant>,
    period: Duration,
    left: u32,
    empty_in_a_row: u32,
    finest_bytes: Option<usize>,
}

impl Refinement {
    /// A frame told at `told` was encoded, the display refreshing every
    /// `period`: at most `most` refinements may follow it.
    pub fn changed(&mut self, told: Instant, period: Duration, most: u32) {
        self.period = period.max(SHORTEST_PERIOD);
        self.next = Some(told + self.period + self.period / 4);
        self.left = most;
        self.empty_in_a_row = 0;
        self.finest_bytes = None;
    }

    /// Takes in what a picture came to: its quantizer where it could be read,
    /// the finest rate control may choose, its size, the most a picture with
    /// nothing in it takes, and how long the encoder took over it. One at the
    /// finest quantizer with nothing in it, or no smaller than the one before,
    /// is as fine as the picture gets.
    pub fn coded(
        &mut self,
        quantizer: Option<i32>,
        finest: i32,
        bytes: usize,
        empty: usize,
        took: Duration,
    ) {
        let nothing_in_it = bytes <= empty;
        self.empty_in_a_row = if nothing_in_it {
            self.empty_in_a_row + 1
        } else {
            0
        };
        let at_finest = quantizer.is_some_and(|quantizer| quantizer <= finest);
        let finished = match quantizer {
            Some(_) => {
                at_finest
                    && (nothing_in_it || self.finest_bytes.is_some_and(|before| bytes >= before))
            }
            None => self.empty_in_a_row >= EMPTY_IN_A_ROW,
        };
        self.finest_bytes = at_finest.then_some(bytes);
        let fits = took <= self.period * 3 / 4;
        if finished || !fits || self.left == 0 {
            self.next = None;
        }
    }

    /// When the next refinement goes, if one is left.
    pub fn next(&self) -> Option<Instant> {
        self.next
    }

    pub fn is_due(&self, now: Instant) -> bool {
        self.next.is_some_and(|next| now >= next)
    }

    /// A refinement was encoded by `now`: the next goes at the same point of a
    /// later refresh.
    pub fn refined(&mut self, now: Instant) {
        self.left = self.left.saturating_sub(1);
        if let Some(next) = &mut self.next {
            while *next <= now {
                *next += self.period;
            }
        }
        if self.left == 0 {
            self.next = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERIOD: Duration = Duration::from_micros(11_111);
    const FINEST: i32 = 12;
    const EMPTY: usize = 300;
    const QUICK: Duration = Duration::from_millis(3);

    fn changed(at: Instant) -> Refinement {
        let mut refinement = Refinement::default();
        refinement.changed(at, PERIOD, 90);
        refinement
    }

    #[test]
    fn a_change_is_refined_until_the_encoder_has_nothing_finer_to_add() {
        let start = Instant::now();
        let mut refinement = changed(start);
        refinement.coded(Some(27), FINEST, 30_000, EMPTY, QUICK);
        let mut at = start + PERIOD * 2;
        for (quantizer, bytes) in [(30, 80), (24, 4000), (14, 24_000), (12, 2000)] {
            assert!(refinement.is_due(at), "{quantizer} {bytes}");
            refinement.refined(at);
            refinement.coded(Some(quantizer), FINEST, bytes, EMPTY, QUICK);
            at += PERIOD;
        }
        assert!(refinement.is_due(at));
        refinement.refined(at);
        refinement.coded(Some(12), FINEST, 90, EMPTY, QUICK);
        assert_eq!(refinement.next(), None);
    }

    #[test]
    fn a_frame_with_nothing_left_to_add_is_not_refined() {
        let start = Instant::now();
        let mut refinement = changed(start);
        refinement.coded(Some(FINEST), FINEST, 120, EMPTY, QUICK);
        assert_eq!(refinement.next(), None);
    }

    #[test]
    fn refinements_go_a_quarter_refresh_after_frames_would_have() {
        let start = Instant::now();
        let mut refinement = changed(start);
        refinement.coded(Some(30), FINEST, 30_000, EMPTY, QUICK);
        assert!(!refinement.is_due(start + PERIOD));
        assert_eq!(refinement.next(), Some(start + PERIOD + PERIOD / 4));
        refinement.refined(start + PERIOD + PERIOD / 2);
        assert_eq!(refinement.next(), Some(start + PERIOD * 2 + PERIOD / 4));
    }

    #[test]
    fn a_refinement_running_late_moves_the_next_to_a_later_refresh() {
        let start = Instant::now();
        let mut refinement = changed(start);
        refinement.coded(Some(30), FINEST, 30_000, EMPTY, QUICK);
        refinement.refined(start + PERIOD * 3);
        assert_eq!(refinement.next(), Some(start + PERIOD * 3 + PERIOD / 4));
    }

    #[test]
    fn without_a_quantizer_pictures_with_nothing_in_them_finish_it() {
        let start = Instant::now();
        let mut refinement = changed(start);
        refinement.coded(None, FINEST, 30_000, EMPTY, QUICK);
        for _ in 0..EMPTY_IN_A_ROW - 1 {
            refinement.coded(None, FINEST, 100, EMPTY, QUICK);
            assert!(refinement.next().is_some());
        }
        refinement.coded(None, FINEST, 100, EMPTY, QUICK);
        assert_eq!(refinement.next(), None);
    }

    #[test]
    fn a_picture_at_the_finest_quantizer_no_smaller_than_the_one_before_finishes_it() {
        let start = Instant::now();
        let mut refinement = changed(start);
        refinement.coded(Some(27), FINEST, 60_000, EMPTY, QUICK);
        for bytes in [66_000, 33_000, 19_000, 10_700] {
            refinement.coded(Some(FINEST), FINEST, bytes, EMPTY, QUICK);
            assert!(refinement.next().is_some(), "{bytes}");
        }
        refinement.coded(Some(FINEST), FINEST, 10_710, EMPTY, QUICK);
        assert_eq!(refinement.next(), None);
    }

    #[test]
    fn nothing_is_refined_where_the_encoder_would_hold_up_the_next_frame() {
        let start = Instant::now();
        let mut refinement = changed(start);
        refinement.coded(Some(30), FINEST, 30_000, EMPTY, PERIOD * 4 / 5);
        assert_eq!(refinement.next(), None);
    }

    #[test]
    fn it_gives_up_after_the_most_it_may() {
        let start = Instant::now();
        let mut refinement = Refinement::default();
        refinement.changed(start, PERIOD, 2);
        refinement.coded(Some(30), FINEST, 30_000, EMPTY, QUICK);
        for at in 1..=2 {
            assert!(refinement.next().is_some());
            refinement.refined(start + PERIOD * at * 2);
            refinement.coded(Some(30), FINEST, 30_000, EMPTY, QUICK);
        }
        assert_eq!(refinement.next(), None);
    }
}

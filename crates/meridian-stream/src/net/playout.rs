//! Sound between the network and the speakers: as little kept as gets through
//! what the network does, and the two machines' clocks evened out a sample at a
//! time.

use std::collections::VecDeque;

pub const RATE: usize = 48_000;
pub const CHANNELS: usize = 2;
const MS: usize = RATE / 1000;
/// What is kept at the start, the frames of samples.
const START: usize = 15 * MS;
const LEAST: usize = 10 * MS;
const MOST: usize = 100 * MS;
const STEP: usize = 5 * MS;
const NEAR: usize = 5 * MS;
/// A frame dropped or said twice this often can not be heard.
const EVENING_EVERY: usize = 100;
const TOO_FAR: usize = 150 * MS;
const STARVED_FOR_LESS_THAN: usize = 100 * MS;
const STEADY_FOR: usize = 30 * RATE;
const REST_AFTER: usize = RATE;

#[derive(Debug)]
pub struct Playout {
    samples: VecDeque<f32>,
    wanted: usize,
    playing: bool,
    /// Frames played out since the last evening, and since it last ran out.
    since_evened: usize,
    since_short: usize,
    starved: Option<usize>,
    quiet: usize,
}

impl Default for Playout {
    fn default() -> Self {
        Self {
            samples: VecDeque::new(),
            wanted: START,
            playing: false,
            since_evened: 0,
            since_short: 0,
            starved: None,
            quiet: 0,
        }
    }
}

impl Playout {
    fn frames(&self) -> usize {
        self.samples.len() / CHANNELS
    }

    /// Whether nothing has come to play for long enough that the speakers need
    /// not be fed silence any more.
    pub const fn rests(&self) -> bool {
        self.quiet >= REST_AFTER
    }

    /// Takes in samples as they arrive.
    pub fn push(&mut self, samples: &[f32]) {
        if !samples.is_empty() {
            self.quiet = 0;
        }
        if let Some(starved) = self.starved.take()
            && starved < STARVED_FOR_LESS_THAN
        {
            self.wanted = (self.wanted + STEP).min(MOST);
            self.since_short = 0;
            tracing::debug!(
                starved,
                wanted = self.wanted,
                "the speakers ran out of sound"
            );
        }
        self.samples.extend(samples);
        if self.frames() > self.wanted + TOO_FAR {
            let extra = (self.frames() - self.wanted) * CHANNELS;
            self.samples.drain(..extra);
        }
    }

    /// Fills `out` with what is next.
    pub fn pull(&mut self, out: &mut [f32]) {
        if !self.playing && self.frames() >= self.wanted {
            self.playing = true;
            self.starved = None;
        }
        for frame in out.as_chunks_mut::<CHANNELS>().0 {
            if self.samples.is_empty() {
                self.quiet = self.quiet.saturating_add(1);
            }
            if !self.playing {
                frame.fill(0.0);
                if let Some(starved) = &mut self.starved {
                    *starved += 1;
                }
                continue;
            }
            if self.frames() == 0 {
                self.playing = false;
                self.starved = Some(1);
                frame.fill(0.0);
                continue;
            }
            self.even_out();
            for sample in frame.iter_mut() {
                *sample = self.samples.pop_front().unwrap_or(0.0);
            }
            self.since_short += 1;
            if self.since_short >= STEADY_FOR {
                self.since_short = 0;
                self.wanted = self.wanted.saturating_sub(STEP).max(LEAST);
            }
        }
    }

    fn even_out(&mut self) {
        self.since_evened += 1;
        if self.since_evened < EVENING_EVERY {
            return;
        }
        self.since_evened = 0;
        let frames = self.frames();
        if frames > self.wanted + NEAR && frames > 1 {
            self.samples.drain(..CHANNELS);
        } else if frames + NEAR < self.wanted {
            for at in (0..CHANNELS).rev() {
                let sample = self.samples.get(at).copied().unwrap_or(0.0);
                self.samples.push_front(sample);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counting(from: usize, frames: usize) -> Vec<f32> {
        (from..from + frames)
            .flat_map(|at| [at as f32, at as f32])
            .collect()
    }

    fn pulled(playout: &mut Playout, frames: usize) -> Vec<f32> {
        let mut out = vec![-1.0; frames * CHANNELS];
        playout.pull(&mut out);
        out
    }

    #[test]
    fn nothing_plays_until_enough_is_there() {
        let mut playout = Playout::default();
        playout.push(&counting(1, START - 1));
        assert!(pulled(&mut playout, 10).iter().all(|&sample| sample == 0.0));
        playout.push(&counting(START, 1));
        assert_eq!(pulled(&mut playout, 2), [1.0, 1.0, 2.0, 2.0]);
    }

    #[test]
    fn running_out_is_silence_and_keeps_more_from_then_on() {
        let mut playout = Playout::default();
        playout.push(&counting(1, START));
        // What it says twice as it runs low comes out too.
        pulled(&mut playout, START * 2);
        assert!(pulled(&mut playout, 3).iter().all(|&sample| sample == 0.0));
        playout.push(&counting(1, 1));
        assert_eq!(playout.wanted, START + STEP);
    }

    #[test]
    fn sound_stopping_keeps_no_more_for_it() {
        let mut playout = Playout::default();
        playout.push(&counting(1, START));
        pulled(&mut playout, START * 2 + STARVED_FOR_LESS_THAN);
        playout.push(&counting(1, 1));
        assert_eq!(playout.wanted, START);
    }

    #[test]
    fn sound_steady_for_long_keeps_less() {
        let mut playout = Playout::default();
        // A few more for what is kept at the start.
        for _ in 0..=STEADY_FOR / 240 + START / 240 {
            playout.push(&counting(1, 240));
            if playout.frames() >= playout.wanted {
                pulled(&mut playout, 240);
            }
        }
        assert_eq!(playout.wanted, START - STEP);
    }

    #[test]
    fn a_faster_pc_is_evened_out_by_dropping() {
        let mut playout = Playout::default();
        playout.push(&counting(1, START * 2));
        let before = playout.frames();
        pulled(&mut playout, EVENING_EVERY * 4);
        assert!(before - playout.frames() > EVENING_EVERY * 4);
    }

    #[test]
    fn a_slower_pc_is_evened_out_by_saying_a_frame_twice() {
        let mut playout = Playout::default();
        playout.push(&counting(1, START));
        pulled(&mut playout, 1);
        playout.samples.truncate((START - NEAR - 20) * CHANNELS);
        let before = playout.frames();
        pulled(&mut playout, EVENING_EVERY);
        assert_eq!(before - playout.frames(), EVENING_EVERY - 1);
    }

    #[test]
    fn the_speakers_rest_a_while_after_sound_stops_and_not_before() {
        let mut playout = Playout::default();
        pulled(&mut playout, REST_AFTER - 1);
        assert!(!playout.rests());
        pulled(&mut playout, 1);
        assert!(playout.rests(), "nothing ever came");
        playout.push(&counting(1, START));
        assert!(!playout.rests());
        let played = pulled(&mut playout, START * 2);
        let ran_out = played.iter().rposition(|&sample| sample != 0.0).unwrap() / CHANNELS + 1;
        pulled(&mut playout, ran_out + REST_AFTER - START * 2 - 1);
        assert!(!playout.rests());
        pulled(&mut playout, 1);
        assert!(playout.rests(), "a second after it stopped");
    }

    #[test]
    fn what_piled_up_in_an_outage_goes() {
        let mut playout = Playout::default();
        playout.push(&counting(1, START + TOO_FAR + 1));
        assert_eq!(playout.frames(), START);
    }
}

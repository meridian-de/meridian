//! A picture cut into shards that each fit a datagram, with enough recovery
//! shards that a few lost on the way can be worked out again.

use std::{collections::BTreeMap, time::Instant};

use reed_solomon_simd::{ReedSolomonDecoder, ReedSolomonEncoder};

use super::{DATAGRAM, wire::ShardHeader};

const SEALING: usize = 1 + 8 + super::secure::TAG;
/// A picture's bytes in one shard: even, as the coding needs.
pub const SHARD_BYTES: usize = (DATAGRAM - SEALING - ShardHeader::SIZE) & !1;
const MOST_SHARDS: usize = 32_000;
/// Pictures still coming at once: past this the oldest is hopeless anyway, and
/// memory is not the PC's to fill.
const MOST_COMING: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum ShardError {
    #[error("a picture of {0} bytes is too large to send")]
    TooLarge(usize),
    #[error("the coding failed: {0}")]
    Coding(#[from] reed_solomon_simd::Error),
}

/// How many shards a picture of `bytes` takes, and how many recovery shards
/// go with them for `overhead` more: at least one, and enough for a run of
/// lost ones on a small picture.
pub fn counts(bytes: usize, overhead: f32) -> (usize, usize) {
    let originals = bytes.div_ceil(SHARD_BYTES).max(1);
    let recovery = ((originals as f32 * overhead).ceil() as usize).max(2);
    (originals, recovery)
}

/// The shards of a picture: its own, then those to recover them from.
///
/// # Errors
/// When it is too large to send.
pub fn cut(picture: &[u8], overhead: f32) -> Result<Vec<Vec<u8>>, ShardError> {
    let (originals, recovery) = counts(picture.len(), overhead);
    if originals + recovery > MOST_SHARDS {
        return Err(ShardError::TooLarge(picture.len()));
    }
    let mut shards: Vec<Vec<u8>> = picture
        .chunks(SHARD_BYTES)
        .map(|chunk| {
            let mut shard = vec![0; SHARD_BYTES];
            shard[..chunk.len()].copy_from_slice(chunk);
            shard
        })
        .collect();
    if shards.is_empty() {
        shards.push(vec![0; SHARD_BYTES]);
    }
    let mut encoder = ReedSolomonEncoder::new(originals, recovery, SHARD_BYTES)?;
    for shard in &shards {
        encoder.add_original_shard(shard)?;
    }
    let result = encoder.encode()?;
    shards.extend(result.recovery_iter().map(<[u8]>::to_vec));
    Ok(shards)
}

struct Coming {
    refers_to: Option<u32>,
    refines: bool,
    bytes: usize,
    originals: usize,
    recovery: usize,
    told_us: u64,
    after_input: u32,
    shards: BTreeMap<u16, Vec<u8>>,
    first: Instant,
    last: Instant,
}

/// A picture whole again.
#[derive(Debug)]
pub struct Whole {
    pub number: u32,
    pub refers_to: Option<u32>,
    pub refines: bool,
    pub bytes: Vec<u8>,
    pub told_us: u64,
    pub after_input: u32,
    pub first: Instant,
    pub last: Instant,
}

/// Puts pictures together from the shards that arrive, in their order. What
/// has passed a picture lost is given up on by the caller, through `give_up`.
#[derive(Default)]
pub struct Assembler {
    coming: BTreeMap<u32, Coming>,
    next: u32,
    pub got: u64,
    pub missed: u64,
}

impl Assembler {
    /// Takes in a shard. A picture is whole once as many shards have come as it
    /// has of its own, whichever they are.
    ///
    /// # Errors
    /// When the coding fails on what came, which a genuine sender never causes.
    pub fn take(
        &mut self,
        header: &ShardHeader,
        bytes: &[u8],
        now: Instant,
    ) -> Result<Option<Whole>, ShardError> {
        let originals = usize::from(header.originals);
        let recovery = usize::from(header.recovery);
        let shape_is_sound = bytes.len() == SHARD_BYTES
            && originals >= 1
            && originals + recovery <= MOST_SHARDS
            && usize::from(header.index) < originals + recovery
            && header.bytes as usize <= originals * SHARD_BYTES;
        if !shape_is_sound || header.number < self.next {
            return Ok(None);
        }
        self.got += 1;
        if !self.coming.contains_key(&header.number) && self.coming.len() >= MOST_COMING {
            self.coming.pop_first();
        }
        let coming = self.coming.entry(header.number).or_insert_with(|| Coming {
            refers_to: header.refers_to,
            refines: header.refines,
            bytes: header.bytes as usize,
            originals,
            recovery,
            told_us: header.told_us,
            after_input: header.after_input,
            shards: BTreeMap::new(),
            first: now,
            last: now,
        });
        coming.last = now;
        coming
            .shards
            .entry(header.index)
            .or_insert_with(|| bytes.to_vec());
        if coming.shards.len() < coming.originals {
            return Ok(None);
        }
        let Some(coming) = self.coming.remove(&header.number) else {
            return Ok(None);
        };
        Ok(Some(Whole {
            number: header.number,
            refers_to: coming.refers_to,
            refines: coming.refines,
            told_us: coming.told_us,
            after_input: coming.after_input,
            first: coming.first,
            last: coming.last,
            bytes: restored(&coming)?,
        }))
    }

    /// Whether anything of a picture has come.
    #[cfg(test)]
    pub fn is_coming(&self, number: u32) -> bool {
        self.coming.contains_key(&number)
    }

    /// When the newest shard of the oldest picture still coming arrived.
    pub fn oldest(&self) -> Option<(u32, Instant)> {
        let (number, coming) = self.coming.first_key_value()?;
        Some((*number, coming.last))
    }

    /// Stops waiting for pictures before `number`, counting what they missed.
    pub fn give_up_before(&mut self, number: u32) {
        let kept = self.coming.split_off(&number);
        for coming in self.coming.values() {
            self.missed += (coming.originals - coming.shards.len()) as u64;
        }
        self.coming = kept;
        self.next = self.next.max(number);
    }

    /// Marks everything up to and including `number` as dealt with.
    pub fn done_with(&mut self, number: u32) {
        self.give_up_before(number.saturating_add(1));
    }
}

fn restored(coming: &Coming) -> Result<Vec<u8>, ShardError> {
    let originals = u16::try_from(coming.originals).unwrap_or(u16::MAX);
    let mut bytes = vec![0; coming.originals * SHARD_BYTES];
    let mut lost = false;
    for index in 0..originals {
        match coming.shards.get(&index) {
            Some(shard) => {
                let at = usize::from(index) * SHARD_BYTES;
                bytes[at..at + SHARD_BYTES].copy_from_slice(shard);
            }
            None => lost = true,
        }
    }
    if lost {
        let mut decoder = ReedSolomonDecoder::new(coming.originals, coming.recovery, SHARD_BYTES)?;
        for (index, shard) in &coming.shards {
            let index = usize::from(*index);
            if index < coming.originals {
                decoder.add_original_shard(index, shard)?;
            } else {
                decoder.add_recovery_shard(index - coming.originals, shard)?;
            }
        }
        let result = decoder.decode()?;
        for (index, shard) in result.restored_original_iter() {
            let at = index * SHARD_BYTES;
            bytes[at..at + SHARD_BYTES].copy_from_slice(shard);
        }
    }
    bytes.truncate(coming.bytes);
    Ok(bytes)
}

/// The header of each shard of a picture.
pub fn headers(
    number: u32,
    refers_to: Option<u32>,
    refines: bool,
    bytes: usize,
    told_us: u64,
    after_input: u32,
    (originals, recovery): (usize, usize),
) -> impl Iterator<Item = ShardHeader> {
    (0..originals + recovery).map(move |index| ShardHeader {
        number,
        refers_to,
        refines,
        bytes: bytes as u32,
        index: index as u16,
        originals: originals as u16,
        recovery: recovery as u16,
        told_us,
        sent_us: 0,
        after_input,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(length: usize) -> Vec<u8> {
        (0..length).map(|at| (at * 31 % 251) as u8).collect()
    }

    fn deliver(
        assembler: &mut Assembler,
        number: u32,
        length: usize,
        overhead: f32,
        lost: impl Fn(usize) -> bool,
    ) -> Option<Whole> {
        let content = picture(length);
        let shards = cut(&content, overhead).unwrap();
        let counted = counts(length, overhead);
        let now = Instant::now();
        let mut whole = None;
        for (at, (header, shard)) in headers(number, None, false, length, 0, 0, counted)
            .zip(&shards)
            .enumerate()
        {
            if !lost(at)
                && let Some(done) = assembler.take(&header, shard, now).unwrap()
            {
                whole = Some(done);
            }
        }
        whole
    }

    #[test]
    fn a_picture_with_nothing_lost_comes_out_whole() {
        let mut assembler = Assembler::default();
        let whole = deliver(&mut assembler, 0, 70_000, 0.2, |_| false).unwrap();
        assert_eq!(whole.bytes, picture(70_000));
    }

    #[test]
    fn a_picture_comes_back_from_recovery_shards() {
        let mut assembler = Assembler::default();
        // Every tenth shard, and a run of four in a row.
        let whole = deliver(&mut assembler, 0, 70_000, 0.25, |at| {
            at % 10 == 0 || (20..24).contains(&at)
        })
        .unwrap();
        assert_eq!(whole.bytes, picture(70_000));
    }

    #[test]
    fn too_many_lost_leaves_it_coming() {
        let mut assembler = Assembler::default();
        assert!(deliver(&mut assembler, 3, 70_000, 0.1, |at| at % 2 == 0).is_none());
        assert!(assembler.is_coming(3));
        assembler.give_up_before(4);
        assert!(!assembler.is_coming(3));
        assert!(assembler.missed > 0);
    }

    #[test]
    fn a_small_picture_still_has_shards_to_lose() {
        let mut assembler = Assembler::default();
        let whole = deliver(&mut assembler, 0, 10, 0.1, |at| at == 0).unwrap();
        assert_eq!(whole.bytes, picture(10));
    }

    #[test]
    fn only_so_many_pictures_are_kept_coming() {
        let mut assembler = Assembler::default();
        let shard = vec![0; SHARD_BYTES];
        let now = Instant::now();
        for number in 0..MOST_COMING as u32 * 2 {
            let header = headers(number, None, false, SHARD_BYTES * 2, 0, 0, (2, 2))
                .next()
                .unwrap();
            assert!(assembler.take(&header, &shard, now).unwrap().is_none());
        }
        assert_eq!(assembler.coming.len(), MOST_COMING);
        assert!(!assembler.is_coming(0));
        assert!(assembler.is_coming(MOST_COMING as u32 * 2 - 1));
    }

    #[test]
    fn a_picture_given_up_on_is_not_taken_again() {
        let mut assembler = Assembler::default();
        assembler.done_with(5);
        assert!(deliver(&mut assembler, 5, 100, 0.1, |_| false).is_none());
    }
}

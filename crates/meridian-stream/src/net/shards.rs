//! A picture cut into shards that each fit a datagram, with enough recovery
//! shards that a few lost on the way can be worked out again.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};

use reed_solomon_simd::{ReedSolomonDecoder, ReedSolomonEncoder};

use super::{
    DATAGRAM,
    wire::{Repair, ShardHeader},
};

const SEALING: usize = 1 + 8 + super::secure::TAG;
/// A picture's bytes in one shard of a datagram `datagram` long: even, as the
/// coding needs.
pub const fn shard_bytes(datagram: usize) -> usize {
    (datagram - SEALING - ShardHeader::SIZE) & !1
}

/// The most of a picture's bytes in one shard.
pub const SHARD_BYTES: usize = shard_bytes(DATAGRAM);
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

/// The recovery shards that go with a picture's own: a `share` of them more,
/// and at least `least`, enough for a run of lost ones on a small picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Recovery {
    pub share: f32,
    pub least: usize,
}

/// How many shards a picture of `bytes` takes, and how many recovery shards
/// go with them.
pub fn counts(bytes: usize, recovery: Recovery, shard: usize) -> (usize, usize) {
    let originals = bytes.div_ceil(shard).max(1);
    let recovering = ((originals as f32 * recovery.share).ceil() as usize).max(recovery.least);
    (originals, recovering)
}

/// How long each of a picture's shards is, of `bytes` cut in as few shards
/// of at most `most` as hold it: as long as those few need, so that a small
/// picture and its recovery shards go in small datagrams, not each in one
/// as long as any.
fn fitted(bytes: usize, most: usize) -> usize {
    let originals = bytes.div_ceil(most).max(1);
    bytes.div_ceil(originals).next_multiple_of(2).clamp(2, most)
}

/// The bytes a picture of `bytes` goes in, with its `recovery` shards, each
/// shard at most `most` long in a datagram of its own.
pub fn sent_bytes(bytes: usize, recovery: Recovery, most: usize) -> usize {
    let (originals, recovering) = counts(bytes, recovery, most);
    (originals + recovering) * (fitted(bytes, most) + SEALING + ShardHeader::SIZE)
}

/// The bytes of a picture of `bytes` that got through, of which `came` of
/// its shards came: all it went in once enough came to make it whole, its
/// recovery shards coming after those, and only those that came of one
/// left short.
pub fn bytes_through(bytes: usize, came: u16, recovery: Recovery, most: usize) -> usize {
    let (originals, _) = counts(bytes, recovery, most);
    if usize::from(came) >= originals {
        sent_bytes(bytes, recovery, most)
    } else {
        usize::from(came) * (fitted(bytes, most) + SEALING + ShardHeader::SIZE)
    }
}

/// The most bytes a picture can have and go, as [`sent_bytes`] counts, in
/// `budget`. One just over a whole number of shards can take less than one
/// just under, its shards each shorter, so every count of them is tried.
pub fn fitting(budget: usize, recovery: Recovery, most: usize) -> usize {
    let around = SEALING + ShardHeader::SIZE;
    (1..=budget / most + 1)
        .filter_map(|originals| {
            let (_, recovering) = counts(originals * most, recovery, most);
            let shard = (budget / (originals + recovering)).saturating_sub(around) & !1;
            let bytes = originals * shard.min(most);
            // Fewer bytes go in fewer shards, as counted for another count.
            (originals == 1 || bytes > (originals - 1) * most).then_some(bytes)
        })
        .max()
        .unwrap_or(0)
}

/// The shards of a picture, each at most `most` long: its own, then those
/// to recover them from.
///
/// # Errors
/// When it is too large to send.
pub fn cut(picture: &[u8], recovery: Recovery, most: usize) -> Result<Vec<Vec<u8>>, ShardError> {
    let (originals, recovering) = counts(picture.len(), recovery, most);
    let shard = fitted(picture.len(), most);
    if originals + recovering > MOST_SHARDS {
        return Err(ShardError::TooLarge(picture.len()));
    }
    let mut shards: Vec<Vec<u8>> = picture
        .chunks(shard)
        .map(|chunk| {
            let mut whole = vec![0; shard];
            whole[..chunk.len()].copy_from_slice(chunk);
            whole
        })
        .collect();
    if shards.is_empty() {
        shards.push(vec![0; shard]);
    }
    let mut encoder = ReedSolomonEncoder::new(originals, recovering, shard)?;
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
    shard: usize,
    told_us: u64,
    after_input: u32,
    first_sent_us: u64,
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
    pub first_sent_us: u64,
    pub first: Instant,
    pub last: Instant,
    /// How many of its shards came by the time it was whole.
    pub shards: u16,
}

/// How a picture still coming came so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Came {
    pub bytes: usize,
    pub first_sent_us: u64,
    pub first: Instant,
    pub last: Instant,
    pub shards: u16,
}

#[derive(Clone, Copy)]
struct Tally {
    sent: u16,
    came: u16,
}

/// Puts pictures together from the shards that arrive, in their order. What
/// has passed a picture lost is given up on by the caller, through `give_up`.
///
/// Shards are counted three ways: those lost on the way, the picture's own
/// among them that its recovery shards made up for, and those of pictures
/// given up on. A picture's shards keep their order nearly always, so how
/// many of them were lost is known once a picture two after it has started:
/// its last ones may have been lost too.
#[derive(Default)]
pub struct Assembler {
    coming: BTreeMap<u32, Coming>,
    finished: BTreeSet<u32>,
    tallies: BTreeMap<u32, Tally>,
    tallied_before: u32,
    next: u32,
    pub got: u64,
    pub lost: u64,
    pub repaired: u64,
    pub given_up: u64,
    /// Shards that came again, asked for.
    pub came_again: u64,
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
        let shard = bytes.len();
        let shape_is_sound = (2..=SHARD_BYTES).contains(&shard)
            && shard.is_multiple_of(2)
            && originals >= 1
            && originals + recovery <= MOST_SHARDS
            && usize::from(header.index) < originals + recovery
            && header.bytes as usize <= originals * shard
            && self
                .coming
                .get(&header.number)
                .is_none_or(|coming| coming.shard == shard);
        if !shape_is_sound {
            return Ok(None);
        }
        self.got += 1;
        // Shards sent again would hide what was lost of the first sending,
        // and stretch how long the picture took to arrive.
        if header.again {
            self.came_again += 1;
        } else {
            self.tally(header.number, header.originals + header.recovery);
        }
        if header.number < self.next || self.finished.contains(&header.number) {
            return Ok(None);
        }
        if !self.coming.contains_key(&header.number) && self.coming.len() >= MOST_COMING {
            self.coming.pop_first();
        }
        let coming = self.coming.entry(header.number).or_insert_with(|| Coming {
            refers_to: header.refers_to,
            refines: header.refines,
            bytes: header.bytes as usize,
            originals,
            recovery,
            shard,
            told_us: header.told_us,
            after_input: header.after_input,
            first_sent_us: header.sent_us,
            shards: BTreeMap::new(),
            first: now,
            last: now,
        });
        if !header.again {
            coming.last = now;
        }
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
        let own = coming.shards.range(..header.originals).count();
        self.repaired += (coming.originals - own) as u64;
        self.finished.insert(header.number);
        while self.finished.len() > MOST_COMING {
            self.finished.pop_first();
        }
        Ok(Some(Whole {
            number: header.number,
            refers_to: coming.refers_to,
            refines: coming.refines,
            told_us: coming.told_us,
            after_input: coming.after_input,
            first_sent_us: coming.first_sent_us,
            first: coming.first,
            last: coming.last,
            shards: u16::try_from(coming.shards.len()).unwrap_or(u16::MAX),
            bytes: restored(&coming)?,
        }))
    }

    fn tally(&mut self, number: u32, sent: u16) {
        if number < self.tallied_before {
            return;
        }
        let tally = self
            .tallies
            .entry(number)
            .or_insert(Tally { sent, came: 0 });
        tally.came = tally.came.saturating_add(1).min(tally.sent);
        self.tallied_before = self.tallied_before.max(number.saturating_sub(1));
        let known = self.tallies.split_off(&self.tallied_before);
        let settled = std::mem::replace(&mut self.tallies, known);
        for tally in settled.into_values() {
            self.lost += u64::from(tally.sent - tally.came);
        }
    }

    /// Whether anything of a picture has come.
    #[cfg(test)]
    pub fn is_coming(&self, number: u32) -> bool {
        self.coming.contains_key(&number)
    }

    /// As many of picture `number`'s shards as it is short of, of those not
    /// come, its own first: none when it is not coming, or it is short of
    /// more than can be asked for at once.
    pub fn missing(&self, number: u32) -> Option<Vec<u16>> {
        let coming = self.coming.get(&number)?;
        let short = coming.originals.checked_sub(coming.shards.len())?;
        if short == 0 || short > Repair::MOST {
            return None;
        }
        let all = u16::try_from(coming.originals + coming.recovery).ok()?;
        Some(
            (0..all)
                .filter(|index| !coming.shards.contains_key(index))
                .take(short)
                .collect(),
        )
    }

    /// When the newest shard of the oldest picture still coming arrived.
    pub fn oldest(&self) -> Option<(u32, Instant)> {
        let (number, coming) = self.coming.first_key_value()?;
        Some((*number, coming.last))
    }

    /// Stops waiting for pictures before `number`, counting what they were
    /// short of.
    pub fn give_up_before(&mut self, number: u32) {
        let kept = self.coming.split_off(&number);
        for coming in self.coming.values() {
            self.given_up += (coming.originals - coming.shards.len()) as u64;
        }
        self.coming = kept;
        self.finished = self.finished.split_off(&number);
        self.next = self.next.max(number);
    }

    /// Marks everything up to and including `number` as dealt with.
    /// How picture `number`, still coming, came so far.
    pub fn came(&self, number: u32) -> Option<Came> {
        let coming = self.coming.get(&number)?;
        Some(Came {
            bytes: coming.bytes,
            first_sent_us: coming.first_sent_us,
            first: coming.first,
            last: coming.last,
            shards: u16::try_from(coming.shards.len()).unwrap_or(u16::MAX),
        })
    }

    pub fn done_with(&mut self, number: u32) {
        self.give_up_before(number.saturating_add(1));
    }
}

fn restored(coming: &Coming) -> Result<Vec<u8>, ShardError> {
    let originals = u16::try_from(coming.originals).unwrap_or(u16::MAX);
    let shard_bytes = coming.shard;
    let mut bytes = vec![0; coming.originals * shard_bytes];
    let mut lost = false;
    for index in 0..originals {
        match coming.shards.get(&index) {
            Some(shard) => {
                let at = usize::from(index) * shard_bytes;
                bytes[at..at + shard_bytes].copy_from_slice(shard);
            }
            None => lost = true,
        }
    }
    if lost {
        let mut decoder = ReedSolomonDecoder::new(coming.originals, coming.recovery, shard_bytes)?;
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
            let at = index * shard_bytes;
            bytes[at..at + shard_bytes].copy_from_slice(shard);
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
        again: false,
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
    use crate::net::LEAST_DATAGRAM;

    const OVERHEAD_SOME: Recovery = kept(0.12);

    const fn kept(share: f32) -> Recovery {
        Recovery { share, least: 2 }
    }

    fn picture(length: usize) -> Vec<u8> {
        (0..length).map(|at| (at * 31 % 251) as u8).collect()
    }

    fn deliver(
        assembler: &mut Assembler,
        number: u32,
        length: usize,
        overhead: Recovery,
        lost: impl Fn(usize) -> bool,
    ) -> Option<Whole> {
        let content = picture(length);
        let shards = cut(&content, overhead, SHARD_BYTES).unwrap();
        let counted = counts(length, overhead, SHARD_BYTES);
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
        let whole = deliver(&mut assembler, 0, 70_000, kept(0.2), |_| false).unwrap();
        assert_eq!(whole.bytes, picture(70_000));
    }

    #[test]
    fn a_picture_comes_back_from_recovery_shards() {
        let mut assembler = Assembler::default();
        // Every tenth shard, and a run of four in a row.
        let whole = deliver(&mut assembler, 0, 70_000, kept(0.25), |at| {
            at % 10 == 0 || (20..24).contains(&at)
        })
        .unwrap();
        assert_eq!(whole.bytes, picture(70_000));
    }

    #[test]
    fn too_many_lost_leaves_it_coming() {
        let mut assembler = Assembler::default();
        assert!(deliver(&mut assembler, 3, 70_000, kept(0.1), |at| at % 2 == 0).is_none());
        assert!(assembler.is_coming(3));
        assembler.give_up_before(4);
        assert!(!assembler.is_coming(3));
        assert!(assembler.given_up > 0);
    }

    #[test]
    fn a_small_picture_still_has_shards_to_lose() {
        let mut assembler = Assembler::default();
        let whole = deliver(&mut assembler, 0, 10, kept(0.1), |at| at == 0).unwrap();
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
    fn a_picture_whole_before_the_one_ahead_counts_none_of_its_own_as_given_up() {
        let mut assembler = Assembler::default();
        assert!(deliver(&mut assembler, 0, 70_000, kept(0.1), |at| at % 2 == 0).is_none());
        let short = assembler.coming[&0].originals - assembler.coming[&0].shards.len();
        // Picture 1 is whole from its own shards; its recovery shards follow.
        assert!(deliver(&mut assembler, 1, 70_000, kept(0.1), |_| false).is_some());
        assembler.done_with(1);
        assert_eq!(assembler.given_up, short as u64);
    }

    #[test]
    fn shards_lost_on_the_way_are_counted_apart_from_those_given_up() {
        let mut assembler = Assembler::default();
        let (originals, recovery) = counts(70_000, kept(0.25), SHARD_BYTES);
        // Two of its own lost and made up for, and one recovery shard.
        let lost = |at: usize| at == 3 || at == 7 || at == originals + 1;
        assert!(deliver(&mut assembler, 0, 70_000, kept(0.25), lost).is_some());
        assembler.done_with(0);
        // Known once the next picture has started coming, as the last of a
        // picture's shards may be lost too.
        deliver(&mut assembler, 2, 100, kept(0.1), |_| false);
        assert_eq!(assembler.repaired, 2);
        assert_eq!(assembler.given_up, 0);
        assert_eq!(assembler.lost, 3);
        assert_eq!(
            assembler.got,
            (originals + recovery - 3
                + counts(100, kept(0.1), SHARD_BYTES).0
                + counts(100, kept(0.1), SHARD_BYTES).1) as u64
        );
    }

    #[test]
    fn a_picture_cut_for_the_least_datagram_comes_back_whole() {
        let shard = shard_bytes(LEAST_DATAGRAM);
        let content = picture(30_000);
        let counted = counts(content.len(), kept(0.2), shard);
        let shards = cut(&content, kept(0.2), shard).unwrap();
        let mut assembler = Assembler::default();
        let now = Instant::now();
        let whole = headers(0, None, false, content.len(), 0, 0, counted)
            .zip(&shards)
            .enumerate()
            .filter(|(at, _)| at % 7 != 3)
            .find_map(|(_, (header, shard))| assembler.take(&header, shard, now).unwrap());
        assert_eq!(whole.map(|whole| whole.bytes), Some(content));
    }

    #[test]
    fn what_fits_a_budget_goes_in_it_and_nothing_much_larger_would() {
        for bytes in [0, 1, 300, 1399, 1400, 1401, 2800, 30_000, 250_000] {
            for overhead in [OVERHEAD_SOME, kept(0.3)] {
                let sent = sent_bytes(bytes, overhead, SHARD_BYTES);
                let fits = fitting(sent, overhead, SHARD_BYTES);
                assert!(fits >= bytes, "{bytes}: {fits} in {sent}");
                assert!(sent_bytes(fits, overhead, SHARD_BYTES) <= sent, "{bytes}");
            }
        }
        // A small picture's two recovery shards make it cost three times its
        // size, a large one's barely more than its share.
        assert_eq!(
            sent_bytes(300, kept(0.1), SHARD_BYTES),
            3 * (300 + SEALING + ShardHeader::SIZE)
        );
        assert!(sent_bytes(100_000, kept(0.1), SHARD_BYTES) < 100_000 * 6 / 5);
    }

    #[test]
    fn a_picture_left_short_tells_how_many_of_its_shards_came() {
        let mut assembler = Assembler::default();
        let (originals, _) = counts(30_000, kept(0.1), SHARD_BYTES);
        assert!(deliver(&mut assembler, 0, 30_000, kept(0.1), |at| at >= 5).is_none());
        let came = assembler.came(0).unwrap();
        assert_eq!((came.bytes, came.shards), (30_000, 5));
        assert!(usize::from(came.shards) < originals);
        assert_eq!(assembler.came(1), None);
    }

    #[test]
    fn a_small_picture_goes_in_shards_its_own_size() {
        let content = picture(300);
        let shards = cut(&content, kept(0.1), SHARD_BYTES).unwrap();
        assert!(shards.iter().all(|shard| shard.len() == 300), "{shards:?}");
        let evenly = cut(&picture(SHARD_BYTES + 1), kept(0.1), SHARD_BYTES).unwrap();
        // Two shards of half as much each, not one whole and one of a byte.
        assert!(
            evenly
                .iter()
                .all(|shard| shard.len() <= SHARD_BYTES / 2 + 2)
        );
        let mut assembler = Assembler::default();
        let counted = counts(content.len(), kept(0.1), SHARD_BYTES);
        let now = Instant::now();
        let whole = headers(0, None, false, content.len(), 0, 0, counted)
            .zip(&shards)
            .skip(1)
            .find_map(|(header, shard)| assembler.take(&header, shard, now).unwrap());
        assert_eq!(whole.map(|whole| whole.bytes), Some(content));
    }

    #[test]
    fn a_shard_of_another_size_than_its_picture_s_is_not_taken() {
        let mut assembler = Assembler::default();
        let now = Instant::now();
        let mut headers = headers(0, None, false, 2000, 0, 0, (2, 2));
        let first = headers.next().unwrap();
        assert!(
            assembler
                .take(&first, &vec![1; SHARD_BYTES], now)
                .unwrap()
                .is_none()
        );
        let small = vec![1; shard_bytes(LEAST_DATAGRAM)];
        assert!(
            assembler
                .take(&headers.next().unwrap(), &small, now)
                .unwrap()
                .is_none()
        );
        assert_eq!(assembler.coming[&0].shards.len(), 1);
    }

    #[test]
    fn a_picture_short_of_shards_asks_for_as_many_as_it_lacks() {
        let mut assembler = Assembler::default();
        let (originals, recovery) = counts(70_000, kept(0.1), SHARD_BYTES);
        // Its last originals and all recovery shards lost but one.
        let lost = |at: usize| (originals - 4..originals + recovery - 1).contains(&at);
        assert!(deliver(&mut assembler, 0, 70_000, kept(0.1), lost).is_none());
        let missing = assembler.missing(0).unwrap();
        assert_eq!(
            missing,
            (originals as u16 - 4..originals as u16 - 1).collect::<Vec<_>>()
        );
        assert_eq!(assembler.missing(1), None);
    }

    #[test]
    fn shards_sent_again_make_a_picture_whole_and_hide_nothing_lost() {
        let mut assembler = Assembler::default();
        let content = picture(30_000);
        let counted = counts(content.len(), kept(0.1), SHARD_BYTES);
        let shards = cut(&content, kept(0.1), SHARD_BYTES).unwrap();
        let headers: Vec<_> = headers(0, None, false, content.len(), 0, 0, counted).collect();
        let start = Instant::now();
        let (originals, recovery) = counted;
        for at in 0..originals - 2 {
            assert!(
                assembler
                    .take(&headers[at], &shards[at], start)
                    .unwrap()
                    .is_none()
            );
        }
        let late = start + std::time::Duration::from_millis(5);
        let mut whole = None;
        for index in assembler.missing(0).unwrap() {
            let header = ShardHeader {
                again: true,
                ..headers[usize::from(index)]
            };
            whole = assembler
                .take(&header, &shards[usize::from(index)], late)
                .unwrap()
                .or(whole);
        }
        let whole = whole.unwrap();
        assert_eq!(whole.bytes, content);
        assert_eq!(whole.last, start, "the time it took the first sending");
        assert_eq!(assembler.came_again, 2);
        assembler.done_with(0);
        deliver(&mut assembler, 2, 100, kept(0.1), |_| false);
        assert_eq!(assembler.lost, (2 + recovery) as u64);
    }

    #[test]
    fn a_picture_given_up_on_is_not_taken_again() {
        let mut assembler = Assembler::default();
        assembler.done_with(5);
        assert!(deliver(&mut assembler, 5, 100, kept(0.1), |_| false).is_none());
    }
}

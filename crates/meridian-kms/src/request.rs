//! Atomic commits: properties of objects set by name, all applied at once
//! or none.

use drm::control::{
    AtomicCommitFlags, Device as _, RawResourceHandle, ResourceHandle, atomic::AtomicModeReq,
    property,
};

use crate::{Card, Device, KmsError, Props};

/// How a commit is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Commit {
    /// Whether it may turn displays on or off, or change their modes or
    /// links: a moment of black.
    pub modeset: bool,
    /// An event comes once the displays show it.
    pub event: bool,
    /// Flips immediately without waiting for vblank (tearing allowed).
    pub immediate: bool,
}

impl Commit {
    fn flags(self) -> AtomicCommitFlags {
        let mut flags = AtomicCommitFlags::empty();
        if self.modeset {
            flags |= AtomicCommitFlags::ALLOW_MODESET;
        }
        if self.event {
            flags |= AtomicCommitFlags::PAGE_FLIP_EVENT;
        }
        if self.immediate {
            flags |= AtomicCommitFlags::PAGE_FLIP_ASYNC;
        }
        flags
    }
}

#[derive(Debug, Clone, Default)]
pub struct Request(AtomicModeReq);

impl Request {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the property `name` of `object`, whose properties are `props`.
    ///
    /// # Errors
    /// When the object has no such property.
    pub fn set(
        &mut self,
        object: impl ResourceHandle,
        props: &Props,
        name: &str,
        value: property::RawValue,
    ) -> Result<(), KmsError> {
        let handle = props
            .handle(name)
            .ok_or_else(|| KmsError::NoProperty(name.to_owned()))?;
        self.set_raw(object.into(), handle, value);
        Ok(())
    }

    pub fn set_raw(
        &mut self,
        object: RawResourceHandle,
        property: property::Handle,
        value: property::RawValue,
    ) {
        self.0.add_raw_property(object, property, value);
    }
}

impl Card {
    /// Applies `request` as `how` says, returning once the displays show
    /// it.
    ///
    /// # Errors
    /// When the card refuses it; nothing of it is applied then.
    pub fn commit(&self, request: &Request, how: Commit) -> Result<(), KmsError> {
        self.atomic_commit(how.flags(), request.0.clone())
            .map_err(|error| KmsError::Call("committing", error))
    }
}

impl Device {
    /// Applies `request` as `how` says, returning once the displays show
    /// it.
    ///
    /// # Errors
    /// When the card refuses it; nothing of it is applied then.
    pub fn commit(&self, request: &Request, how: Commit) -> Result<(), KmsError> {
        self.card().commit(request, how)
    }

    /// Checks that the card would take `request` as `how` says, nothing of
    /// it applied.
    ///
    /// # Errors
    /// When the card would refuse it.
    pub fn check(&self, request: &Request, how: Commit) -> Result<(), KmsError> {
        let flags =
            (how.flags() - AtomicCommitFlags::PAGE_FLIP_EVENT) | AtomicCommitFlags::TEST_ONLY;
        self.card()
            .atomic_commit(flags, request.0.clone())
            .map_err(|error| KmsError::Call("checking a commit", error))
    }

    /// Whether the card would take `request` as `how` says, nothing of it
    /// applied.
    pub fn test(&self, request: &Request, how: Commit) -> bool {
        self.check(request, how).is_ok()
    }
}

/// Pairs each connector with a CRTC it can be driven by, as many as can
/// be: `possible` gives each one's CRTCs as a bit mask by index, `current`
/// the CRTC driving it now, kept where it can be so that a lit display
/// needs no modeset. CRTCs in `taken` are left out. The pairs, by the
/// connector's index and the CRTC's.
pub fn pair(possible: &[u32], current: &[Option<usize>], taken: u32) -> Vec<(usize, usize)> {
    let crtcs = possible.iter().fold(0, |all, &mask| all | mask) & !taken;
    let mut owner: Vec<Option<usize>> = vec![None; 32];
    // Those keeping their CRTC first, so that the search for a path for the
    // rest moves them only if there is no other way.
    let mut order: Vec<usize> = (0..possible.len()).collect();
    order.sort_by_key(|&connector| current[connector].is_none());
    for connector in order {
        let mut seen = 0u32;
        augment(connector, possible, current, crtcs, &mut owner, &mut seen);
    }
    let mut pairs: Vec<(usize, usize)> = owner
        .iter()
        .enumerate()
        .filter_map(|(crtc, connector)| connector.map(|connector| (connector, crtc)))
        .collect();
    pairs.sort_unstable();
    pairs
}

fn augment(
    connector: usize,
    possible: &[u32],
    current: &[Option<usize>],
    crtcs: u32,
    owner: &mut [Option<usize>],
    seen: &mut u32,
) -> bool {
    let mask = possible[connector] & crtcs;
    let mut candidates: Vec<usize> = (0..32).filter(|&crtc| mask & (1 << crtc) != 0).collect();
    candidates.sort_by_key(|&crtc| {
        let rank = match owner[crtc] {
            None => 0,
            Some(other) if current[other] != Some(crtc) => 1,
            Some(_) => 2,
        };
        (current[connector] != Some(crtc), rank)
    });
    for crtc in candidates {
        if *seen & (1 << crtc) != 0 {
            continue;
        }
        *seen |= 1 << crtc;
        let free = match owner[crtc] {
            None => true,
            Some(other) => augment(other, possible, current, crtcs, owner, seen),
        };
        if free {
            owner[crtc] = Some(connector);
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lit_display_keeps_the_crtc_driving_it() {
        assert_eq!(pair(&[0b11], &[Some(1)], 0), [(0, 1)]);
    }

    #[test]
    fn a_connector_with_one_possible_crtc_gets_it_from_one_with_more() {
        // The first could take either; greedily it would take CRTC 0 and
        // leave the second, which can only have 0, without one.
        assert_eq!(pair(&[0b11, 0b01], &[None, None], 0), [(0, 1), (1, 0)]);
    }

    #[test]
    fn a_lit_display_is_moved_only_when_another_has_no_other_way() {
        assert_eq!(pair(&[0b11, 0b01], &[Some(0), None], 0), [(0, 1), (1, 0)]);
        assert_eq!(pair(&[0b11, 0b11], &[Some(0), None], 0), [(0, 0), (1, 1)]);
    }

    #[test]
    fn taken_crtcs_are_left_out_and_more_connectors_than_crtcs_leave_some_unpaired() {
        assert_eq!(pair(&[0b11, 0b11], &[None, None], 0b01), [(0, 1)]);
        assert_eq!(pair(&[0b1, 0b1, 0b1], &[None, None, None], 0).len(), 1);
    }
}

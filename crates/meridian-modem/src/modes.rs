//! Which generations of network a modem may use.

/// A generation of mobile network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Generation {
    Second,
    Third,
    Fourth,
    Fifth,
}

/// `MMModemMode`'s bits, the newest first. Circuit-switched GSM counts as
/// the second generation.
const GENERATIONS: [(u32, Generation); 4] = [
    (1 << 4, Generation::Fifth),
    (1 << 3, Generation::Fourth),
    (1 << 2, Generation::Third),
    (1 << 1 | 1 << 0, Generation::Second),
];
const ANY: u32 = u32::MAX;

/// The generations a modem may use and the one it would rather, as
/// `ModemManager` tells them and takes them back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Modes {
    allowed: u32,
    preferred: u32,
}

impl Modes {
    pub(crate) fn from_raw((allowed, preferred): (u32, u32)) -> Self {
        Self { allowed, preferred }
    }

    pub(crate) fn raw(self) -> (u32, u32) {
        (self.allowed, self.preferred)
    }

    /// The newest generation among them: none for a modem that only says it
    /// may use any.
    pub fn newest(self) -> Option<Generation> {
        if self.allowed == ANY {
            return None;
        }
        GENERATIONS
            .iter()
            .find(|(bits, _)| self.allowed & bits != 0)
            .map(|&(_, generation)| generation)
    }
}

pub(crate) fn up_to(supported: &[(u32, u32)]) -> Vec<Modes> {
    GENERATIONS
        .iter()
        .filter_map(|&(bits, generation)| {
            supported
                .iter()
                .map(|&raw| Modes::from_raw(raw))
                .filter(|modes| modes.newest() == Some(generation))
                .max_by_key(|modes| {
                    (
                        modes.allowed.count_ones(),
                        modes.preferred & bits != 0,
                        modes.preferred == 0,
                    )
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const G2: u32 = 1 << 1;
    const G3: u32 = 1 << 2;
    const G4: u32 = 1 << 3;
    const G5: u32 = 1 << 4;

    #[test]
    fn each_generation_is_offered_with_the_older_ones_it_can_fall_back_to() {
        let supported = [
            (G4, 0),
            (G2, 0),
            (G2 | G3, G2),
            (G2 | G3, G3),
            (G2 | G3 | G4, 0),
            (G3 | G4, G4),
            (G2 | G3 | G4 | G5, 0),
            (G4 | G5, G5),
        ];
        assert_eq!(
            up_to(&supported),
            [
                Modes::from_raw((G2 | G3 | G4 | G5, 0)),
                Modes::from_raw((G2 | G3 | G4, 0)),
                Modes::from_raw((G2 | G3, G3)),
                Modes::from_raw((G2, 0)),
            ]
        );
    }

    #[test]
    fn a_modem_that_may_only_use_any_generation_is_offered_none() {
        assert_eq!(up_to(&[(ANY, 0)]), []);
        assert_eq!(Modes::from_raw((ANY, 0)).newest(), None);
    }

    #[test]
    fn modes_are_named_by_their_newest_generation() {
        let newest = |allowed| Modes::from_raw((allowed, 0)).newest();
        assert_eq!(newest(G4 | G5), Some(Generation::Fifth));
        assert_eq!(newest(G2 | G3 | G4), Some(Generation::Fourth));
        assert_eq!(newest(G3), Some(Generation::Third));
        assert_eq!(newest(1), Some(Generation::Second));
        assert_eq!(newest(0), None);
    }
}

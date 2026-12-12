//! What GPU memory the textures alive hold, by what each is for, for a
//! leak or a peak to show what it is made of.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

/// The textures alive for one purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Holding {
    pub what: &'static str,
    pub textures: usize,
    pub bytes: u64,
}

#[derive(Debug, Default)]
pub(crate) struct Held(Mutex<HashMap<&'static str, (usize, u64)>>);

impl Held {
    pub(crate) fn count(self: &Arc<Self>, what: &'static str, bytes: u64) -> Counted {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (textures, total) = held.entry(what).or_default();
        *textures += 1;
        *total += bytes;
        Counted {
            held: Arc::clone(self),
            what,
            bytes,
        }
    }

    pub(crate) fn holdings(&self) -> Vec<Holding> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut holdings: Vec<Holding> = held
            .iter()
            .filter(|(_, (textures, _))| *textures > 0)
            .map(|(&what, &(textures, bytes))| Holding {
                what,
                textures,
                bytes,
            })
            .collect();
        holdings.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.what.cmp(b.what)));
        holdings
    }
}

#[derive(Debug)]
pub(crate) struct Counted {
    held: Arc<Held>,
    what: &'static str,
    bytes: u64,
}

impl Counted {
    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let mut held = self.held.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((textures, total)) = held.get_mut(self.what) {
            *textures -= 1;
            *total -= self.bytes;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_texture_counts_until_it_goes() {
        let held = Arc::new(Held::default());
        let first = held.count("pictures", 100);
        let second = held.count("pictures", 50);
        let glyphs = held.count("glyphs", 400);
        assert_eq!(
            held.holdings(),
            [
                Holding {
                    what: "glyphs",
                    textures: 1,
                    bytes: 400
                },
                Holding {
                    what: "pictures",
                    textures: 2,
                    bytes: 150
                },
            ]
        );
        drop((first, glyphs));
        assert_eq!(
            held.holdings(),
            [Holding {
                what: "pictures",
                textures: 1,
                bytes: 50
            }]
        );
        drop(second);
        assert_eq!(held.holdings(), []);
    }
}

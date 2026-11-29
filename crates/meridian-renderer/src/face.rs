//! A face of a font file at a point in its variation space, as glyphs are
//! drawn from it.

use std::sync::atomic::{AtomicU64, Ordering};

use meridian_text::{Blob, FontData};
use skrifa::{
    FontRef,
    instance::{Location, NormalizedCoord},
};

const ONE: i16 = 1 << 14;

static FACES: AtomicU64 = AtomicU64::new(1);

/// A face of a font file at a point in its variation space.
pub struct Face {
    /// Unique among the faces open, for what is kept of each.
    pub id: u64,
    data: Blob<u8>,
    index: u32,
    location: Location,
}

impl std::fmt::Debug for Face {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Face")
            .field("id", &self.id)
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

impl Face {
    /// The face to read glyphs from.
    #[expect(
        clippy::missing_panics_doc,
        reason = "font index is validated when the face is opened"
    )]
    pub fn font(&self) -> FontRef<'_> {
        FontRef::from_index(self.data.data(), self.index).expect("checked as it was opened")
    }

    pub fn location(&self) -> &Location {
        &self.location
    }

    /// The face of `font` at `coords`, normalized as 2.14 fixed; none when
    /// its data has no such face.
    pub fn of(font: &FontData, coords: &[i16]) -> Option<Self> {
        FontRef::from_index(font.data.data(), font.index).ok()?;
        Some(Self::checked(font.data.clone(), font.index, coords))
    }

    /// The face `index` of `data` at `coords`, normalized as 2.14 fixed,
    /// once `data` is known to have that face.
    pub fn checked(data: Blob<u8>, index: u32, coords: &[i16]) -> Self {
        Self {
            id: FACES.fetch_add(1, Ordering::Relaxed),
            data,
            index,
            location: location(coords),
        }
    }
}

fn location(coords: &[i16]) -> Location {
    let mut location = Location::new(coords.len());
    for (to, &from) in location.coords_mut().iter_mut().zip(coords) {
        *to = NormalizedCoord::from_bits(from.clamp(-ONE, ONE));
    }
    location
}

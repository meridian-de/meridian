//! The formats and modifiers a plane scans out, as its `IN_FORMATS` blob
//! lists them.

/// The modifier of a buffer laid out as its driver chose without saying.
pub const MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;
pub const MOD_LINEAR: u64 = 0;

/// A fourcc and a modifier a buffer may have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Format {
    pub fourcc: u32,
    pub modifier: u64,
}

const HEADER: usize = 24;
/// `struct drm_format_modifier`: a u64 bitmask of formats, a u32 offset
/// into the formats, padding, and the modifier.
const ENTRY: usize = 24;

/// The formats and modifiers an `IN_FORMATS` blob lists; none when it is
/// not one of version 1.
pub fn in_formats(blob: &[u8]) -> Option<Vec<Format>> {
    let word = |at: usize| -> Option<u32> {
        Some(u32::from_ne_bytes(blob.get(at..at + 4)?.try_into().ok()?))
    };
    let long = |at: usize| -> Option<u64> {
        Some(u64::from_ne_bytes(blob.get(at..at + 8)?.try_into().ok()?))
    };
    if blob.len() < HEADER || word(0)? != 1 {
        return None;
    }
    let count_formats = word(8)? as usize;
    let formats_offset = word(12)? as usize;
    let count_modifiers = word(16)? as usize;
    let modifiers_offset = word(20)? as usize;
    let fourccs: Vec<u32> = (0..count_formats)
        .map(|index| word(formats_offset + index * 4))
        .collect::<Option<_>>()?;
    let mut formats = Vec::new();
    for index in 0..count_modifiers {
        let at = modifiers_offset + index * ENTRY;
        let mask = long(at)?;
        let offset = word(at + 8)? as usize;
        let modifier = long(at + 16)?;
        for bit in 0..64 {
            if mask & (1 << bit) == 0 {
                continue;
            }
            if let Some(&fourcc) = fourccs.get(offset + bit) {
                formats.push(Format { fourcc, modifier });
            }
        }
    }
    formats.sort_unstable();
    formats.dedup();
    Some(formats)
}

#[cfg(test)]
mod tests {
    use super::*;

    const XR24: u32 = u32::from_le_bytes(*b"XR24");
    const AR24: u32 = u32::from_le_bytes(*b"AR24");
    const AR30: u32 = u32::from_le_bytes(*b"AR30");

    fn blob(fourccs: &[u32], modifiers: &[(u64, u32, u64)]) -> Vec<u8> {
        let formats_offset = HEADER;
        let modifiers_offset = (formats_offset + fourccs.len() * 4).next_multiple_of(8);
        let mut bytes = Vec::new();
        for word in [
            1,
            0,
            fourccs.len() as u32,
            formats_offset as u32,
            modifiers.len() as u32,
            modifiers_offset as u32,
        ] {
            bytes.extend(word.to_ne_bytes());
        }
        for fourcc in fourccs {
            bytes.extend(fourcc.to_ne_bytes());
        }
        bytes.resize(modifiers_offset, 0);
        for &(mask, offset, modifier) in modifiers {
            bytes.extend(mask.to_ne_bytes());
            bytes.extend(offset.to_ne_bytes());
            bytes.extend(0u32.to_ne_bytes());
            bytes.extend(modifier.to_ne_bytes());
        }
        bytes
    }

    #[test]
    fn each_modifier_goes_with_the_formats_its_mask_names_from_its_offset() {
        const TILED: u64 = 0x0200_0000_0000_0001;
        let blob = blob(
            &[XR24, AR24, AR30],
            &[(0b111, 0, MOD_LINEAR), (0b10, 1, TILED)],
        );
        let formats = in_formats(&blob).expect("a version 1 blob");
        let pairs: Vec<(u32, u64)> = formats.iter().map(|f| (f.fourcc, f.modifier)).collect();
        // Sorted by fourcc, then modifier.
        assert_eq!(
            pairs,
            [
                (AR30, MOD_LINEAR),
                (AR30, TILED),
                (AR24, MOD_LINEAR),
                (XR24, MOD_LINEAR),
            ]
        );
    }

    #[test]
    fn a_blob_of_another_version_or_cut_short_is_refused() {
        let mut other = blob(&[XR24], &[(1, 0, MOD_LINEAR)]);
        other[0] = 2;
        assert_eq!(in_formats(&other), None);
        let whole = blob(&[XR24], &[(1, 0, MOD_LINEAR)]);
        assert_eq!(in_formats(&whole[..whole.len() - 1]), None);
    }
}

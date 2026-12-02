//! Fast, allocation-free header parsers for reading upright image dimensions
//! from encoded PNG, JPEG (with EXIF orientation), WebP, and GIF bytes.

const MAX_EXIF_ENTRIES: usize = 256;

/// Maximum JPEG markers scanned before giving up on finding an SOF frame.
const MAX_JPEG_MARKERS: usize = 512;

/// Maximum consecutive `0xFF` fill bytes before a JPEG marker; bounds
/// untrusted input scanned synchronously on the UI thread.
const MAX_JPEG_FILL: usize = 64;

/// Returns the upright `(width, height)` in pixels parsed from encoded image
/// headers (`PNG`, `JPEG` with EXIF orientation, `WebP`, `GIF`), or `None` if
/// the header is truncated, corrupt, or an unsupported format.
#[must_use]
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return png(bytes);
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        return jpeg(bytes);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return webp(bytes);
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return gif(bytes);
    }
    None
}

fn non_zero(width: u32, height: u32) -> Option<(u32, u32)> {
    (width > 0 && height > 0).then_some((width, height))
}

fn read_u16_be(bytes: &[u8], at: usize) -> Option<u16> {
    let slice: [u8; 2] = bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_be_bytes(slice))
}

fn read_u16_le(bytes: &[u8], at: usize) -> Option<u16> {
    let slice: [u8; 2] = bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(slice))
}

fn read_u32_be(bytes: &[u8], at: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_be_bytes(slice))
}

fn read_u32_le(bytes: &[u8], at: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}

fn png(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    non_zero(read_u32_be(bytes, 16)?, read_u32_be(bytes, 20)?)
}

fn gif(bytes: &[u8]) -> Option<(u32, u32)> {
    non_zero(
        u32::from(read_u16_le(bytes, 6)?),
        u32::from(read_u16_le(bytes, 8)?),
    )
}

fn webp(bytes: &[u8]) -> Option<(u32, u32)> {
    let chunk = bytes.get(12..16)?;
    match chunk {
        b"VP8X" => {
            let w = u32::from_le_bytes([*bytes.get(24)?, *bytes.get(25)?, *bytes.get(26)?, 0]) + 1;
            let h = u32::from_le_bytes([*bytes.get(27)?, *bytes.get(28)?, *bytes.get(29)?, 0]) + 1;
            non_zero(w, h)
        }
        b"VP8L" => {
            if *bytes.get(20)? != 0x2F {
                return None;
            }
            let bits = read_u32_le(bytes, 21)?;
            non_zero((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1)
        }
        b"VP8 " => {
            if bytes.get(23..26)? != [0x9D, 0x01, 0x2A] {
                return None;
            }
            let w = u32::from(read_u16_le(bytes, 26)? & 0x3FFF);
            let h = u32::from(read_u16_le(bytes, 28)? & 0x3FFF);
            non_zero(w, h)
        }
        _ => None,
    }
}

fn is_sof_marker(marker: u8) -> bool {
    matches!(
        marker,
        0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
    )
}

fn jpeg(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut pos = 2;
    let mut swap_axes = false;
    for _ in 0..MAX_JPEG_MARKERS {
        if bytes.get(pos) != Some(&0xFF) {
            return None;
        }
        let mut fill = 0;
        while bytes.get(pos) == Some(&0xFF) {
            pos += 1;
            fill += 1;
            if fill > MAX_JPEG_FILL {
                return None;
            }
        }
        let marker = *bytes.get(pos)?;
        pos += 1;
        if marker == 0x00 || marker == 0xD9 || marker == 0xDA {
            return None;
        }
        if matches!(marker, 0x01 | 0xD0..=0xD8) {
            continue;
        }
        let length = usize::from(read_u16_be(bytes, pos)?);
        if length < 2 {
            return None;
        }
        let payload = bytes.get(pos + 2..pos.checked_add(length)?)?;
        if marker == 0xE1 && !swap_axes {
            swap_axes = exif_swaps_axes(payload);
        } else if is_sof_marker(marker) {
            let height = u32::from(read_u16_be(payload, 1)?);
            let width = u32::from(read_u16_be(payload, 3)?);
            let (w, h) = if swap_axes {
                (height, width)
            } else {
                (width, height)
            };
            return non_zero(w, h);
        }
        pos = pos.checked_add(length)?;
    }
    None
}

fn exif_swaps_axes(payload: &[u8]) -> bool {
    let Some(tiff) = payload.strip_prefix(b"Exif\0\0") else {
        return false;
    };
    let little = match tiff.get(0..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return false,
    };
    let read_u16 = |at: usize| {
        if little {
            read_u16_le(tiff, at)
        } else {
            read_u16_be(tiff, at)
        }
    };
    let read_u32 = |at: usize| {
        if little {
            read_u32_le(tiff, at)
        } else {
            read_u32_be(tiff, at)
        }
    };
    if read_u16(2) != Some(42) {
        return false;
    }
    let Some(ifd_offset) = read_u32(4).and_then(|v| usize::try_from(v).ok()) else {
        return false;
    };
    let Some(count) = read_u16(ifd_offset).map(usize::from) else {
        return false;
    };
    let entries = count.min(MAX_EXIF_ENTRIES);
    for i in 0..entries {
        let Some(entry) = ifd_offset.checked_add(2 + i * 12) else {
            break;
        };
        if read_u16(entry) == Some(0x0112) && entry.checked_add(2).and_then(&read_u16) == Some(3) {
            return matches!(entry.checked_add(8).and_then(&read_u16), Some(5..=8));
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::dimensions;

    #[test]
    fn parses_png_gif_and_webp_headers() {
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1920u32.to_be_bytes());
        png.extend_from_slice(&1080u32.to_be_bytes());
        assert_eq!(dimensions(&png), Some((1920, 1080)));

        let mut gif = Vec::from(*b"GIF89a");
        gif.extend_from_slice(&320u16.to_le_bytes());
        gif.extend_from_slice(&240u16.to_le_bytes());
        assert_eq!(dimensions(&gif), Some((320, 240)));

        let mut webp_ext = Vec::from(*b"RIFF\0\0\0\0WEBPVP8X");
        webp_ext.extend_from_slice(&10u32.to_le_bytes());
        webp_ext.extend_from_slice(&[0; 4]);
        webp_ext.extend_from_slice(&[99, 0, 0, 199, 0, 0]);
        assert_eq!(dimensions(&webp_ext), Some((100, 200)));

        let mut webp_lossless = Vec::from(*b"RIFF\0\0\0\0WEBPVP8L");
        webp_lossless.extend_from_slice(&5u32.to_le_bytes());
        webp_lossless.push(0x2F);
        let bits = (640u32 - 1) | ((480u32 - 1) << 14);
        webp_lossless.extend_from_slice(&bits.to_le_bytes());
        assert_eq!(dimensions(&webp_lossless), Some((640, 480)));

        let mut webp_lossy = Vec::from(*b"RIFF\0\0\0\0WEBPVP8 ");
        webp_lossy.extend_from_slice(&10u32.to_le_bytes());
        webp_lossy.extend_from_slice(&[0, 0, 0, 0x9D, 0x01, 0x2A]);
        webp_lossy.extend_from_slice(&800u16.to_le_bytes());
        webp_lossy.extend_from_slice(&600u16.to_le_bytes());
        assert_eq!(dimensions(&webp_lossy), Some((800, 600)));
    }

    #[test]
    fn parses_jpeg_and_applies_exif_orientation() {
        let make_jpeg = |orientation: Option<(bool, u16)>| {
            let mut out = vec![0xFF, 0xD8];
            if let Some((little, orient)) = orientation {
                let mut app1 = Vec::from(*b"Exif\0\0");
                if little {
                    app1.extend_from_slice(b"II");
                    app1.extend_from_slice(&42u16.to_le_bytes());
                    app1.extend_from_slice(&8u32.to_le_bytes());
                    app1.extend_from_slice(&1u16.to_le_bytes());
                    app1.extend_from_slice(&0x0112u16.to_le_bytes());
                    app1.extend_from_slice(&3u16.to_le_bytes());
                    app1.extend_from_slice(&1u32.to_le_bytes());
                    app1.extend_from_slice(&orient.to_le_bytes());
                    app1.extend_from_slice(&0u16.to_le_bytes());
                } else {
                    app1.extend_from_slice(b"MM");
                    app1.extend_from_slice(&42u16.to_be_bytes());
                    app1.extend_from_slice(&8u32.to_be_bytes());
                    app1.extend_from_slice(&1u16.to_be_bytes());
                    app1.extend_from_slice(&0x0112u16.to_be_bytes());
                    app1.extend_from_slice(&3u16.to_be_bytes());
                    app1.extend_from_slice(&1u32.to_be_bytes());
                    app1.extend_from_slice(&orient.to_be_bytes());
                    app1.extend_from_slice(&0u16.to_be_bytes());
                }
                let len = u16::try_from(app1.len() + 2).expect("len");
                out.extend_from_slice(&[0xFF, 0xE1]);
                out.extend_from_slice(&len.to_be_bytes());
                out.extend_from_slice(&app1);
            }
            out.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 0x08]);
            out.extend_from_slice(&1200u16.to_be_bytes()); // height
            out.extend_from_slice(&1600u16.to_be_bytes()); // width
            out.extend_from_slice(&[0x03, 0x01, 0x11, 0x00]);
            out
        };

        assert_eq!(dimensions(&make_jpeg(None)), Some((1600, 1200)));
        assert_eq!(dimensions(&make_jpeg(Some((true, 1)))), Some((1600, 1200)));
        assert_eq!(dimensions(&make_jpeg(Some((true, 6)))), Some((1200, 1600)));
        assert_eq!(dimensions(&make_jpeg(Some((false, 8)))), Some((1200, 1600)));
    }

    #[test]
    fn rejects_corrupt_or_truncated_headers() {
        assert_eq!(dimensions(b""), None);
        assert_eq!(dimensions(b"\x89PNG\r\n\x1a\n"), None);
        assert_eq!(dimensions(b"RIFF\0\0\0\0WEBPVP8X"), None);
        assert_eq!(dimensions(&[0xFF, 0xD8, 0xFF, 0xD9]), None);
        // Missing 0xFF prefix before SOF marker is rejected.
        assert_eq!(
            dimensions(&[
                0xFF, 0xD8, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x10, 0x00, 0x20, 0x03, 0x01, 0x11, 0x00
            ]),
            None
        );
        // Byte-stuffed 0xFF 0x00 is not a marker.
        assert_eq!(
            dimensions(&[
                0xFF, 0xD8, 0xFF, 0x00, 0x00, 0x02, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x10, 0x00,
                0x20, 0x03, 0x01, 0x11, 0x00
            ]),
            None
        );
        // Excessive 0xFF fill padding is bounded and rejected.
        let mut padded = vec![0xFF, 0xD8];
        padded.resize(2 + super::MAX_JPEG_FILL + 2, 0xFF);
        padded.extend_from_slice(&[
            0xC0, 0x00, 0x0B, 0x08, 0x00, 0x10, 0x00, 0x20, 0x03, 0x01, 0x11, 0x00,
        ]);
        assert_eq!(dimensions(&padded), None);
        // Valid repeated 0xFF fill bytes before SOF still parse.
        let valid_fill = [
            0xFF, 0xD8, 0xFF, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x10, 0x00, 0x20, 0x03, 0x01,
            0x11, 0x00,
        ];
        assert_eq!(dimensions(&valid_fill), Some((32, 16)));
    }
}

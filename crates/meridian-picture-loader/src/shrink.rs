//! Scaling a picture down, each pixel the mean of those it covers.

use crate::Picture;

/// `picture` scaled down to `width` by `height`. The colors are weighed by
/// their alpha, as premultiplied pixels would mix, so that a clear pixel's
/// color leaves no fringe on its neighbors.
pub fn shrunk(picture: &Picture, (width, height): (u32, u32)) -> Picture {
    let (to_width, to_height) = (width as usize, height as usize);
    let (from_width, from_height) = (picture.width as usize, picture.height as usize);
    let span = |at: usize, to: usize, from: usize| {
        let start = at * from / to;
        (start, ((at + 1) * from / to).max(start + 1))
    };
    let mut shrunk = vec![0; to_width * to_height * 4];
    for y in 0..to_height {
        let (top, bottom) = span(y, to_height, from_height);
        for x in 0..to_width {
            let (left, right) = span(x, to_width, from_width);
            let (mut colour, mut alpha) = ([0_u64; 3], 0_u64);
            for row in top..bottom {
                let start = (row * from_width + left) * 4;
                let end = (row * from_width + right) * 4;
                for pixel in picture.pixels[start..end].chunks_exact(4) {
                    let weight = u64::from(pixel[3]);
                    for (total, &channel) in colour.iter_mut().zip(pixel) {
                        *total += u64::from(channel) * weight;
                    }
                    alpha += weight;
                }
            }
            let count = ((bottom - top) * (right - left)) as u64;
            let at = (y * to_width + x) * 4;
            for (channel, total) in shrunk[at..at + 3].iter_mut().zip(colour) {
                if let Some(mean) = (total + alpha / 2).checked_div(alpha) {
                    *channel = u8::try_from(mean).unwrap_or(u8::MAX);
                }
            }
            shrunk[at + 3] = u8::try_from((alpha + count / 2) / count).unwrap_or(u8::MAX);
        }
    }
    Picture {
        width,
        height,
        pixels: shrunk,
    }
}

#[cfg(test)]
mod tests {
    use super::{Picture, shrunk};

    #[test]
    fn a_clear_pixel_gives_its_neighbour_none_of_its_colour() {
        // Opaque red beside clear green, halved across.
        let picture = Picture {
            width: 2,
            height: 1,
            pixels: vec![255, 0, 0, 255, 0, 255, 0, 0],
        };
        let half = shrunk(&picture, (1, 1));
        assert_eq!(half.pixels, [255, 0, 0, 128]);
    }

    #[test]
    fn each_pixel_is_the_mean_of_those_it_covers() {
        let picture = Picture {
            width: 4,
            height: 2,
            pixels: [[0, 0, 0, 255], [200, 100, 50, 255]]
                .repeat(4)
                .into_iter()
                .flatten()
                .collect(),
        };
        let shrunk = shrunk(&picture, (2, 1));
        assert_eq!(shrunk.pixels, [100, 50, 25, 255, 100, 50, 25, 255]);
    }
}

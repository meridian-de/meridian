//! Scaling a picture down, each pixel the mean of what it covers, a pixel
//! it covers in part weighed by how much of it.

use crate::Picture;

/// `picture` scaled down to `width` by `height`. The colors are weighed by
/// their alpha, as premultiplied pixels would mix, so that a clear pixel's
/// color leaves no fringe on its neighbors.
pub fn shrunk(picture: &Picture, (width, height): (u32, u32)) -> Picture {
    let from_width = picture.width as usize;
    let columns = shares(picture.width, width);
    let rows = shares(picture.height, height);
    // How much of the picture each pixel covers.
    let area =
        f64::from(picture.width) / f64::from(width) * f64::from(picture.height) / f64::from(height);
    let mut shrunk = vec![0; width as usize * height as usize * 4];
    let mut sums = vec![[0.0_f64; 4]; width as usize];
    for (row, covered_rows) in rows.iter().enumerate() {
        sums.fill([0.0; 4]);
        for &(from_row, row_share) in covered_rows {
            let line = &picture.pixels[from_row * from_width * 4..(from_row + 1) * from_width * 4];
            for (sum, covered) in sums.iter_mut().zip(&columns) {
                for &(from_column, share) in covered {
                    let pixel = &line[from_column * 4..from_column * 4 + 4];
                    let weight = f64::from(pixel[3]) * share * row_share;
                    for (total, &channel) in sum.iter_mut().zip(&pixel[..3]) {
                        *total += f64::from(channel) * weight;
                    }
                    sum[3] += weight;
                }
            }
        }
        let start = row * width as usize * 4;
        for (pixel, sum) in shrunk[start..start + width as usize * 4]
            .chunks_exact_mut(4)
            .zip(&sums)
        {
            if sum[3] > 0.0 {
                for (channel, total) in pixel[..3].iter_mut().zip(&sum[..3]) {
                    *channel = channel_of(total / sum[3]);
                }
            }
            pixel[3] = channel_of(sum[3] / area);
        }
    }
    Picture {
        width,
        height,
        pixels: shrunk,
    }
}

fn shares(from: u32, to: u32) -> Vec<Vec<(usize, f64)>> {
    let step = f64::from(from) / f64::from(to);
    (0..to)
        .map(|at| {
            let (start, end) = (f64::from(at) * step, f64::from(at + 1) * step);
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "within the side's pixels"
            )]
            let (first, last) = (
                start.floor() as usize,
                (end.ceil() as usize).min(from as usize),
            );
            (first..last)
                .map(|pixel| {
                    #[expect(clippy::cast_precision_loss, reason = "a pixel of a picture")]
                    let pixel_start = pixel as f64;
                    let share = end.min(pixel_start + 1.0) - start.max(pixel_start);
                    (pixel, share)
                })
                .filter(|&(_, share)| share > 0.0)
                .collect()
        })
        .collect()
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to a channel's range"
)]
fn channel_of(value: f64) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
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

    #[test]
    fn a_pixel_split_between_two_gives_each_its_share() {
        // Three across into two: the middle one is half in each.
        let picture = Picture {
            width: 3,
            height: 1,
            pixels: vec![0, 0, 0, 255, 90, 90, 90, 255, 180, 180, 180, 255],
        };
        let shrunk = shrunk(&picture, (2, 1));
        assert_eq!(shrunk.pixels, [30, 30, 30, 255, 150, 150, 150, 255]);
    }
}

//! Scaling a picture down, each pixel the mean of what it covers, a pixel
//! it covers in part weighed by how much of it.

use std::sync::{Mutex, PoisonError};

use crate::Picture;

#[derive(Clone, Copy)]
struct Span {
    first: usize,
    last: usize,
    first_weight: f32,
    last_weight: f32,
}

/// `picture` scaled down to `width` by `height`, its rows shared between
/// as many as `threads` threads. The colors are weighed by their alpha,
/// as premultiplied pixels would mix, so that a clear pixel's color
/// leaves no fringe on its neighbors.
pub fn shrunk(picture: &Picture, (width, height): (u32, u32), threads: usize) -> Picture {
    let mut shrunk = vec![0; width as usize * height as usize * 4];
    if width == 0 || height == 0 || picture.width == 0 || picture.height == 0 {
        return Picture {
            width,
            height,
            pixels: shrunk,
        };
    }
    let columns = spans(picture.width, width);
    let rows = spans(picture.height, height);
    let inv_step_x = (f64::from(width) / f64::from(picture.width)) as f32;
    let inv_step_y = (f64::from(height) / f64::from(picture.height)) as f32;
    let line = width as usize * 4;
    let band = rows.len().div_ceil(threads.max(1)).max(1);
    let bands = Mutex::new(shrunk.chunks_mut(band * line).zip(rows.chunks(band)));
    let work = || {
        loop {
            let next = bands.lock().unwrap_or_else(PoisonError::into_inner).next();
            let Some((out, rows)) = next else {
                return;
            };
            shrink_rows(picture, &columns, rows, inv_step_x, inv_step_y, out);
        }
    };
    std::thread::scope(|scope| {
        // A thread that cannot be started leaves its rows to the others.
        for _ in 1..threads {
            let _ = std::thread::Builder::new().spawn_scoped(scope, work);
        }
        work();
    });
    Picture {
        width,
        height,
        pixels: shrunk,
    }
}

fn shrink_rows(
    picture: &Picture,
    columns: &[Span],
    rows: &[Span],
    inv_step_x: f32,
    inv_step_y: f32,
    out: &mut [u8],
) {
    let from_row_bytes = picture.width as usize * 4;
    let out_width = columns.len();
    let mut sums = vec![[0.0_f32; 4]; out_width];
    let mut horiz = vec![[0.0_f32; 4]; out_width];
    let mut cached_row = None;
    for (&row, line_out) in rows.iter().zip(out.chunks_exact_mut(out_width * 4)) {
        sums.fill([0.0; 4]);
        accumulate_row(
            picture,
            from_row_bytes,
            columns,
            inv_step_x,
            row.first,
            Some(row.first_weight),
            &mut cached_row,
            &mut horiz,
            &mut sums,
        );
        if row.last > row.first + 1 {
            let mid_end = row.last - 1;
            for from_row in row.first + 1..mid_end {
                accumulate_row(
                    picture,
                    from_row_bytes,
                    columns,
                    inv_step_x,
                    from_row,
                    None,
                    &mut cached_row,
                    &mut horiz,
                    &mut sums,
                );
            }
            accumulate_row(
                picture,
                from_row_bytes,
                columns,
                inv_step_x,
                mid_end,
                Some(row.last_weight),
                &mut cached_row,
                &mut horiz,
                &mut sums,
            );
        }
        write_output_row(&sums, inv_step_y, line_out);
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "reuses caller-owned horizontal and vertical scratch rows across the band"
)]
fn accumulate_row(
    picture: &Picture,
    from_row_bytes: usize,
    columns: &[Span],
    inv_step_x: f32,
    from_row: usize,
    weight: Option<f32>,
    cached_row: &mut Option<usize>,
    horiz: &mut [[f32; 4]],
    sums: &mut [[f32; 4]],
) {
    if *cached_row != Some(from_row) {
        let line = &picture.pixels[from_row * from_row_bytes..(from_row + 1) * from_row_bytes];
        shrink_horizontal_row(line, columns, inv_step_x, horiz);
        *cached_row = Some(from_row);
    }
    let Some(weight) = weight else {
        for (sum, src) in sums.iter_mut().zip(horiz.iter()) {
            sum[0] += src[0];
            sum[1] += src[1];
            sum[2] += src[2];
            sum[3] += src[3];
        }
        return;
    };
    for (sum, src) in sums.iter_mut().zip(horiz.iter()) {
        sum[0] += src[0] * weight;
        sum[1] += src[1] * weight;
        sum[2] += src[2] * weight;
        sum[3] += src[3] * weight;
    }
}

fn shrink_horizontal_row(line: &[u8], columns: &[Span], inv_step_x: f32, out: &mut [[f32; 4]]) {
    let pixels = line.as_chunks::<4>().0;
    for (dst, &span) in out.iter_mut().zip(columns) {
        let first = pixels[span.first];
        let w0 = f32::from(first[3]) * span.first_weight;
        let mut sum = [
            f32::from(first[0]) * w0,
            f32::from(first[1]) * w0,
            f32::from(first[2]) * w0,
            w0,
        ];
        if span.last > span.first + 1 {
            let mid_end = span.last - 1;
            accumulate_interior(&pixels[span.first + 1..mid_end], &mut sum);
            let last = pixels[mid_end];
            let w1 = f32::from(last[3]) * span.last_weight;
            sum[0] += f32::from(last[0]) * w1;
            sum[1] += f32::from(last[1]) * w1;
            sum[2] += f32::from(last[2]) * w1;
            sum[3] += w1;
        }
        *dst = [
            sum[0] * inv_step_x,
            sum[1] * inv_step_x,
            sum[2] * inv_step_x,
            sum[3] * inv_step_x,
        ];
    }
}

fn accumulate_interior(pixels: &[[u8; 4]], sum: &mut [f32; 4]) {
    // 4096 pixels * 255 * 255 fits well inside u32 without overflow.
    for chunk in pixels.chunks(4096) {
        let (mut r, mut g, mut b, mut a) = (0_u32, 0_u32, 0_u32, 0_u32);
        for pixel in chunk {
            let alpha = u32::from(pixel[3]);
            r += u32::from(pixel[0]) * alpha;
            g += u32::from(pixel[1]) * alpha;
            b += u32::from(pixel[2]) * alpha;
            a += alpha;
        }
        sum[0] += r as f32;
        sum[1] += g as f32;
        sum[2] += b as f32;
        sum[3] += a as f32;
    }
}

fn write_output_row(sums: &[[f32; 4]], inv_step_y: f32, line_out: &mut [u8]) {
    for (pixel, sum) in line_out.as_chunks_mut::<4>().0.iter_mut().zip(sums) {
        if sum[3] > 0.0 {
            pixel[0] = channel_of(sum[0] / sum[3]);
            pixel[1] = channel_of(sum[1] / sum[3]);
            pixel[2] = channel_of(sum[2] / sum[3]);
        } else {
            pixel[..3].fill(0);
        }
        pixel[3] = channel_of(sum[3] * inv_step_y);
    }
}

fn spans(from: u32, to: u32) -> Vec<Span> {
    let from_usize = from as usize;
    let step = f64::from(from) / f64::from(to);
    (0..to)
        .map(|at| {
            let start = f64::from(at) * step;
            let end = (f64::from(at + 1) * step).min(f64::from(from));
            let first = (start.floor() as usize).min(from_usize.saturating_sub(1));
            let mut last = (end.ceil() as usize).clamp(first + 1, from_usize);
            while last > first + 1 && end <= (last - 1) as f64 {
                last -= 1;
            }
            let first_weight = (end.min((first + 1) as f64) - start) as f32;
            let last_weight = if last > first + 1 {
                (end - (last - 1) as f64) as f32
            } else {
                0.0
            };
            Span {
                first,
                last,
                first_weight,
                last_weight,
            }
        })
        .collect()
}

fn channel_of(value: f32) -> u8 {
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
        let half = shrunk(&picture, (1, 1), 1);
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
        let shrunk = shrunk(&picture, (2, 1), 1);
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
        let shrunk = shrunk(&picture, (2, 1), 1);
        assert_eq!(shrunk.pixels, [30, 30, 30, 255, 150, 150, 150, 255]);
    }

    #[test]
    fn rows_shrunk_on_threads_are_those_shrunk_on_one() {
        let (width, height) = (37, 53);
        let pixels = (0..width * height * 4)
            .map(|at: u32| (at.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        let picture = Picture {
            width,
            height,
            pixels,
        };
        let alone = shrunk(&picture, (11, 13), 1);
        for threads in [2, 5, 16] {
            assert_eq!(shrunk(&picture, (11, 13), threads).pixels, alone.pixels);
        }
    }

    fn reference_2d_box(picture: &Picture, (width, height): (u32, u32)) -> Vec<u8> {
        let shares = |from: u32, to: u32| -> Vec<Vec<(usize, f64)>> {
            let step = f64::from(from) / f64::from(to);
            (0..to)
                .map(|at| {
                    let (start, end) = (f64::from(at) * step, f64::from(at + 1) * step);
                    let (first, last) = (
                        start.floor() as usize,
                        (end.ceil() as usize).min(from as usize),
                    );
                    (first..last)
                        .map(|pixel| {
                            let pixel_start = pixel as f64;
                            let share = end.min(pixel_start + 1.0) - start.max(pixel_start);
                            (pixel, share)
                        })
                        .filter(|&(_, share)| share > 0.0)
                        .collect()
                })
                .collect()
        };
        let columns = shares(picture.width, width);
        let rows = shares(picture.height, height);
        let area = f64::from(picture.width) / f64::from(width) * f64::from(picture.height)
            / f64::from(height);
        let from_width = picture.width as usize;
        let mut out = vec![0_u8; width as usize * height as usize * 4];
        for (y, covered_rows) in rows.iter().enumerate() {
            for (x, covered_cols) in columns.iter().enumerate() {
                let mut sum = [0.0_f64; 4];
                for &(from_row, row_share) in covered_rows {
                    for &(from_col, col_share) in covered_cols {
                        let at = (from_row * from_width + from_col) * 4;
                        let pixel = &picture.pixels[at..at + 4];
                        let weight = f64::from(pixel[3]) * col_share * row_share;
                        sum[0] += f64::from(pixel[0]) * weight;
                        sum[1] += f64::from(pixel[1]) * weight;
                        sum[2] += f64::from(pixel[2]) * weight;
                        sum[3] += weight;
                    }
                }
                let dst = (y * width as usize + x) * 4;
                if sum[3] > 0.0 {
                    for channel in 0..3 {
                        out[dst + channel] =
                            (sum[channel] / sum[3]).round().clamp(0.0, 255.0) as u8;
                    }
                }
                out[dst + 3] = (sum[3] / area).round().clamp(0.0, 255.0) as u8;
            }
        }
        out
    }

    fn pattern_picture(width: u32, height: u32) -> Picture {
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for y in 0..height {
            for x in 0..width {
                let seed = x
                    .wrapping_mul(374_761_393)
                    .wrapping_add(y.wrapping_mul(668_265_263));
                let r = (seed >> 24) as u8;
                let g = (seed.wrapping_mul(2_246_822_519) >> 24) as u8;
                let b = (seed.wrapping_mul(3_266_489_917) >> 24) as u8;
                // Mix opaque, translucent, and fully transparent pixels.
                let a = match (x + y * 3) % 7 {
                    0 => 0,
                    1 => 255,
                    _ => (seed >> 16) as u8,
                };
                pixels.extend_from_slice(&[r, g, b, a]);
            }
        }
        Picture {
            width,
            height,
            pixels,
        }
    }

    #[test]
    fn separable_box_matches_2d_reference_within_one_lsb() {
        let cases = [
            // Integer factors
            ((16, 16), (8, 8)),
            ((24, 18), (4, 3)),
            // Fractional and odd dimensions
            ((37, 53), (11, 13)),
            ((101, 79), (33, 29)),
            ((63, 47), (25, 19)),
            // Tiny scales and 1px edges
            ((5, 5), (1, 1)),
            ((17, 1), (3, 1)),
            ((1, 19), (1, 4)),
            ((2, 2), (2, 2)),
            ((9, 7), (2, 3)),
        ];
        for (src, dst) in cases {
            let picture = pattern_picture(src.0, src.1);
            let expected = reference_2d_box(&picture, dst);
            let actual = shrunk(&picture, dst, 2);
            assert_eq!(actual.pixels.len(), expected.len());
            for (idx, (&got, &want)) in actual.pixels.iter().zip(&expected).enumerate() {
                assert!(
                    got.abs_diff(want) <= 1,
                    "src={src:?} dst={dst:?} byte={idx}: got {got}, expected {want}"
                );
            }
        }
    }

    #[test]
    fn transparent_regions_stay_zero_rgb_and_zero_alpha() {
        let picture = Picture {
            width: 9,
            height: 7,
            pixels: [200, 150, 100, 0].repeat(63),
        };
        let out = shrunk(&picture, (4, 3), 2);
        assert!(out.pixels.iter().all(|&byte| byte == 0));
    }
}

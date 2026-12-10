//! Cheap image metrics on a grayscale (luma) buffer: no model, microseconds per frame.

/// 64-bit difference hash: shrink to 9x8 (box average), compare horizontal neighbours.
/// Two photos of the same scene differ by only a few bits even after small camera moves.
pub fn dhash(luma: &[u8], w: usize, h: usize) -> u64 {
    if w == 0 || h == 0 || luma.len() < w * h {
        return 0;
    }
    let mut cells = [[0f32; 9]; 8];
    for (cy, row) in cells.iter_mut().enumerate() {
        let (y0, y1) = (cy * h / 8, ((cy + 1) * h / 8).max(cy * h / 8 + 1).min(h));
        for (cx, cell) in row.iter_mut().enumerate() {
            let (x0, x1) = (cx * w / 9, ((cx + 1) * w / 9).max(cx * w / 9 + 1).min(w));
            let mut sum = 0u64;
            for y in y0..y1 {
                for x in x0..x1 {
                    sum += luma[y * w + x] as u64;
                }
            }
            *cell = sum as f32 / ((y1 - y0) * (x1 - x0)) as f32;
        }
    }
    let mut hash = 0u64;
    for row in &cells {
        for x in 0..8 {
            hash = (hash << 1) | (row[x] > row[x + 1]) as u64;
        }
    }
    hash
}

/// Sharpness as the variance of the 4-neighbour Laplacian. Blurry or moving frames score low.
/// Samples every `step` pixels so a 720p frame costs well under a millisecond.
pub fn sharpness(luma: &[u8], w: usize, h: usize, step: usize) -> f32 {
    let step = step.max(1);
    if w < 3 || h < 3 || luma.len() < w * h {
        return 0.0;
    }
    let (mut n, mut sum, mut sq) = (0f64, 0f64, 0f64);
    let mut y = 1;
    while y < h - 1 {
        let mut x = 1;
        while x < w - 1 {
            let c = luma[y * w + x] as f64;
            let lap = luma[(y - 1) * w + x] as f64
                + luma[(y + 1) * w + x] as f64
                + luma[y * w + x - 1] as f64
                + luma[y * w + x + 1] as f64
                - 4.0 * c;
            n += 1.0;
            sum += lap;
            sq += lap * lap;
            x += step;
        }
        y += step;
    }
    if n == 0.0 {
        return 0.0;
    }
    let mean = sum / n;
    (sq / n - mean * mean) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker(w: usize, h: usize, cell: usize) -> Vec<u8> {
        (0..w * h).map(|i| if ((i % w) / cell + (i / w) / cell).is_multiple_of(2) { 0 } else { 255 }).collect()
    }

    fn box_blur(src: &[u8], w: usize, h: usize) -> Vec<u8> {
        let mut out = src.to_vec();
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let mut s = 0u32;
                for dy in 0..3 {
                    for dx in 0..3 {
                        s += src[(y + dy - 1) * w + x + dx - 1] as u32;
                    }
                }
                out[y * w + x] = (s / 9) as u8;
            }
        }
        out
    }

    #[test]
    fn sharp_beats_blurred() {
        let img = checker(64, 64, 4);
        let blurred = box_blur(&box_blur(&img, 64, 64), 64, 64);
        assert!(sharpness(&img, 64, 64, 1) > 2.0 * sharpness(&blurred, 64, 64, 1));
    }

    #[test]
    fn same_scene_hashes_close_different_scene_far() {
        let a = checker(90, 80, 10);
        let mut a2 = a.clone();
        a2[0] = 128; // tiny change
        let b: Vec<u8> = (0..90 * 80).map(|i| ((i % 90) * 255 / 89) as u8).collect(); // gradient
        let (ha, ha2, hb) = (dhash(&a, 90, 80), dhash(&a2, 90, 80), dhash(&b, 90, 80));
        assert!(crate::frame::hamming(ha, ha2) <= 2);
        assert!(crate::frame::hamming(ha, hb) > 10);
    }

    #[test]
    fn degenerate_inputs_do_not_panic() {
        assert_eq!(dhash(&[], 0, 0), 0);
        assert_eq!(sharpness(&[1, 2], 2, 1, 1), 0.0);
    }
}

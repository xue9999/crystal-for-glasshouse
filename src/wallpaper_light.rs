/// Stage-independent light location. Pixels arrive in top-down RGBA order.
pub fn locate(pixels: &[u8], width: usize, height: usize) -> [f32; 4] {
    let linear: Vec<_> = (0..256)
        .map(|code| {
            let code = code as f32 / 255.0;
            if code <= 0.04045 {
                code / 12.92
            } else {
                ((code + 0.055) / 1.055).powf(2.4)
            }
        })
        .collect();
    let luma = |pixel: &[u8]| {
        0.2126 * linear[pixel[0] as usize]
            + 0.7152 * linear[pixel[1] as usize]
            + 0.0722 * linear[pixel[2] as usize]
    };

    // Average small blocks, then look for the brightest coherent area.
    // The local average rejects hot pixels and thin high-contrast edges.
    let step = width.div_ceil(320).max(3);
    let columns = width.div_ceil(step);
    let rows = height.div_ceil(step);
    let mut grid = vec![0.0; columns * rows];
    for (y, row) in pixels.chunks_exact(4 * width).enumerate() {
        for (x, pixel) in row.chunks_exact(4).enumerate() {
            grid[(y / step) * columns + x / step] += luma(pixel);
        }
    }
    for (y, row) in grid.chunks_exact_mut(columns).enumerate() {
        for (x, light) in row.iter_mut().enumerate() {
            *light /= ((width - x * step).min(step) * (height - y * step).min(step)) as f32;
        }
    }
    let mut best = (0.0, 0, 0);
    for y in 0..rows {
        for x in 0..columns {
            let mut average = 0.0;
            for dy in [-1, 0, 1] {
                let row = y.saturating_add_signed(dy).min(rows - 1);
                for dx in [-1, 0, 1] {
                    let column = x.saturating_add_signed(dx).min(columns - 1);
                    average += grid[row * columns + column]
                        * (2 - dx.abs()) as f32
                        * (2 - dy.abs()) as f32;
                }
            }
            if average > best.0 {
                best = (average, x, y);
            }
        }
    }
    let (average, block_x, block_y) = best;
    let average = average / 16.0;
    let (left, top) = (block_x * step, block_y * step);
    let mut spot = (0.0, left, top);
    for y in top..height.min(top + step) {
        for x in left..width.min(left + step) {
            let offset = 4 * (y * width + x);
            let light = luma(&pixels[offset..offset + 4]);
            if light > spot.0 {
                spot = (light, x, y);
            }
        }
    }
    let (peak, x, y) = spot;
    let uniform = [
        x as f32 / width as f32,
        y as f32 / height as f32,
        average,
        peak,
    ];
    // A flat field has no identifiable light source.
    let mean = grid.iter().sum::<f32>() / grid.len() as f32;
    if average < 0.002 || average < 1.4 * mean {
        return [0.5, 0.5, 0.0, 0.0];
    }
    uniform
}

#[cfg(test)]
mod tests {
    use super::locate;

    #[test]
    fn locates_a_cluster_instead_of_an_isolated_white_pixel() {
        let (width, height) = (160, 90);
        let mut pixels = vec![0; width * height * 4];
        pixels[4..8].fill(255);
        for y in 31..40 {
            for x in 87..96 {
                pixels[4 * (y * width + x)..][..3].fill(125);
            }
        }
        let [x, y, level, _] = locate(&pixels, width, height);
        assert!((87.0..96.0).contains(&(x * width as f32)));
        assert!((31.0..40.0).contains(&(y * height as f32)));
        assert!(level > 0.1);
        assert_eq!(&pixels[4..8], [255; 4]);
    }

    #[test]
    fn flat_backdrops_have_no_directional_light() {
        let pixels = vec![36; 20 * 20 * 4];
        assert_eq!(locate(&pixels, 20, 20), [0.5, 0.5, 0.0, 0.0]);
    }
}

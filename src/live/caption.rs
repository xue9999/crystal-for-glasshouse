use std::ffi::{c_char, c_int, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use libloading::Library;

use super::art::Contrast;
use crate::fixture::Scene;
use crate::renderer::LiveSprite;
use crate::Result;

type Raster = unsafe extern "C" fn(
    *const c_char,
    *const u32,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    *mut u8,
) -> c_int;

pub(super) struct Font {
    path: CString,
    line: Raster,
    _library: Library,
}

impl Font {
    pub(super) fn open(directory: &Path) -> Result<Self> {
        let path = CString::new(directory.join("Outfit.ttf").as_os_str().as_bytes())?;
        let library = unsafe { Library::new(directory.join("live-clock.so"))? };
        Ok(Self {
            path,
            line: unsafe { *library.get(b"liquid_caption_line\0")? },
            _library: library,
        })
    }

    pub(super) fn raster(
        &self,
        text: &str,
        size: i32,
        weight: i32,
        opacity: u8,
        width: usize,
    ) -> Result<Line> {
        let chars: Vec<u32> = text.chars().map(u32::from).collect();
        let height = (size * 3 / 2) as usize;
        let mut pixels = vec![0; width * height];
        let advance = unsafe {
            (self.line)(
                self.path.as_ptr(),
                chars.as_ptr(),
                chars.len() as i32,
                size,
                weight,
                width as i32,
                height as i32,
                size,
                pixels.as_mut_ptr(),
            )
        };
        if advance <= 0 || advance as usize > width {
            return Err("unsupported caption text".into());
        }
        Ok(Line {
            pixels,
            width,
            advance: advance as usize,
            size: size as usize,
            opacity,
        })
    }
}

pub(super) struct Line {
    pixels: Vec<u8>,
    width: usize,
    pub(super) advance: usize,
    size: usize,
    opacity: u8,
}

impl Line {
    pub(super) fn paint(&self, mask: &mut [u8], stride: usize, x: usize, baseline: usize) {
        for (row, src) in self.pixels.chunks_exact(self.width).enumerate() {
            let at = (baseline - self.size + row) * stride + x;
            for (p, value) in mask[at..at + self.width].iter_mut().zip(src) {
                *p = (*p).max((u16::from(*value) * u16::from(self.opacity) / 255) as u8);
            }
        }
    }
}

// One soft, opposing edge provides local contrast on detailed photographs.
// Only the vicinity of the strokes receives any shadow or highlight.
pub(super) fn colourways(mask: &[u8], stride: usize, width: usize) -> Vec<u8> {
    let height = mask.len() / stride;
    let mut result = Vec::with_capacity(width * height * 8);
    let mut blur = vec![0_u16; mask.len()];
    for (row, dst) in mask.chunks_exact(stride).zip(blur.chunks_exact_mut(stride)) {
        for (i, sum) in dst.iter_mut().enumerate().take(width - 4).skip(4) {
            *sum = row[i - 4..=i + 4].iter().map(|&v| u16::from(v)).sum();
        }
    }
    for y in 0..height {
        for (ink, shade) in [([255, 255, 255], 0), ([17, 24, 32], 255)] {
            for x in 0..width {
                let at = y * stride + x;
                let alpha = u32::from(mask[at]);
                let shadow = if (6..height - 2).contains(&y) {
                    let sum: u32 = (y - 6..=y + 2)
                        .map(|r| u32::from(blur[r * stride + x]))
                        .sum();
                    (sum * 11 / (81 * 10)).min(200) * (255 - alpha) / 255
                } else {
                    0
                };
                result.extend(ink.map(|v: u32| ((v * alpha + shade * shadow + 127) / 255) as u8));
                result.push((alpha + shadow) as u8);
            }
        }
    }
    result
}

// The mask contains two variants side by side, each at twice display size.
pub(super) fn sprite(
    [width, height]: [u32; 2],
    row: u32,
    [x, y]: [f64; 2],
    scene: &Scene,
    contrast: &Contrast,
) -> LiveSprite {
    let w = f64::from(width) * 0.5;
    let h = f64::from(height) * 0.5;
    let dark = contrast.dark(
        [x, y + 15.0, w, h - 30.0],
        [scene.stage_width, scene.stage_height],
    );
    let sx = f64::from(scene.width) / scene.stage_width;
    let sy = f64::from(scene.height) / scene.stage_height;
    let [x, y, w, h] = [x * sx, y * sy, w * sx, h * sy].map(|v| v as f32);
    LiveSprite {
        source: [if dark { width } else { 0 }, row, width, height],
        destination: [x, y, w, h],
        clip: [x, y, x + w, y + h],
        blend: None,
        radius: 0.0,
        light: [0.0; 3],
    }
}

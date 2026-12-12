use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::path::Path;

use crate::Result;

const MAX_SIZE: i32 = 4096;
const MAX_SHAPES: usize = 8;
const MAX_FOREGROUND_DELTA_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct Press {
    pub x: f32,
    pub y: f32,
    pub amount: f32,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
pub struct Glyph {
    pub width: i32,
    pub height: i32,
    pub range: f32,
}

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Finish {
    Clear,
    Lifted,
    Clock,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shape {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub radius: f64,
    #[serde(default)]
    pub angle: f64,
    #[serde(default)]
    pub stretch: f64,
    /// Signed lens motion for specular highlights. Older poses are at rest.
    #[serde(default)]
    pub tilt: [f32; 2],
    #[serde(default)]
    pub group: u8,
    #[serde(default)]
    pub bezel: f64,
    pub corner_power: Option<f64>,
    pub finish: Option<Finish>,
    pub glyph: Option<Glyph>,
}

impl Shape {
    pub fn corner_power(&self) -> f64 {
        self.corner_power.unwrap_or(2.0).clamp(2.0, 4.0)
    }
}

#[derive(Deserialize, Serialize)]
pub struct Frame {
    pub time: f64,
    pub trays: Vec<Shape>,
    pub lenses: Vec<Shape>,
    #[serde(default)]
    pub merge: f64,
    #[serde(default)]
    pub press: Press,
    #[serde(default)]
    pub validate: bool,
    #[serde(default, rename = "foregroundPatches")]
    pub foreground_patches: Vec<ForegroundPatch>,
}

#[derive(Deserialize, Serialize)]
pub struct ForegroundPatch {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub offset: usize,
}

impl ForegroundPatch {
    pub fn byte_len(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }

    fn validate(&self, width: i32, height: i32, available: usize) -> bool {
        self.width > 0
            && self.height > 0
            && self.x >= 0
            && self.y >= 0
            && self.width <= width
            && self.height <= height
            && self.x <= width - self.width
            && self.y <= height - self.height
            && self
                .offset
                .checked_add(self.byte_len())
                .is_some_and(|end| end <= available)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scene {
    pub width: i32,
    pub height: i32,
    pub stage_width: f64,
    pub stage_height: f64,
    pub frames: Vec<Frame>,
    #[serde(default)]
    pub capture_indices: Vec<usize>,
    #[serde(default)]
    pub foreground_premultiplied: bool,
}

pub struct Fixture {
    pub scene: Scene,
    pub wallpaper: Vec<u8>,
    pub glyph: Vec<u8>,
    pub foreground: Option<Vec<u8>>,
    pub foreground_deltas: Option<Vec<u8>>,
}

impl Fixture {
    pub fn read(directory: &Path) -> Result<Self> {
        let scene: Scene = serde_json::from_slice(&fs::read(directory.join("scene.json"))?)?;
        let valid_surface = |size| (1..=MAX_SIZE).contains(&size);
        if !valid_surface(scene.width)
            || !valid_surface(scene.height)
            || scene.stage_width <= 0.0
            || scene.stage_height <= 0.0
            || scene.frames.is_empty()
            || !scene.frames.iter().all(|frame| frame.time.is_finite())
            || !scene
                .frames
                .windows(2)
                .all(|pair| pair[0].time <= pair[1].time)
        {
            return Err("invalid or empty benchmark scene".into());
        }

        let mut glyph: Option<&Glyph> = None;
        for frame in &scene.frames {
            for shapes in [&frame.trays, &frame.lenses] {
                if shapes.len() > MAX_SHAPES
                    || !shapes.windows(2).all(|pair| pair[0].group <= pair[1].group)
                {
                    return Err("invalid number or ordering of Crystal surfaces".into());
                }
                let fields: Vec<&Glyph> = shapes
                    .iter()
                    .filter_map(|shape| shape.glyph.as_ref())
                    .collect();
                if fields.len() > 1 {
                    return Err("a Crystal draw supports one glyph field".into());
                }
                if let Some(&field) = fields.first() {
                    if glyph.is_some_and(|prior| prior != field) {
                        return Err("the replay fixture must use a single glyph field".into());
                    }
                    glyph = Some(field);
                }
            }
        }
        let wallpaper = fs::read(directory.join("wallpaper.rgba"))?;
        let color_size = (scene.width * scene.height * 4) as usize;
        if wallpaper.len() != color_size {
            return Err("wallpaper length differs from the framebuffer".into());
        }
        let glyph = if let Some(glyph) = glyph {
            if !valid_surface(glyph.width) || !valid_surface(glyph.height) {
                return Err("invalid glyph field size".into());
            }
            let bytes = fs::read(directory.join("glyph.rg"))?;
            if bytes.len() != (glyph.width * glyph.height * 2) as usize {
                return Err("glyph texture length differs from the scene metadata".into());
            }
            bytes
        } else {
            Vec::new()
        };
        let foreground = match fs::read(directory.join("foreground.rgba")) {
            Ok(bytes) if bytes.len() == color_size => Some(bytes),
            Ok(_) => return Err("foreground length differs from the framebuffer".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let foreground_deltas = match fs::File::open(directory.join("foreground-deltas.rgba")) {
            Ok(file) => {
                let length = file.metadata()?.len();
                if length > MAX_FOREGROUND_DELTA_BYTES {
                    return Err("foreground deltas exceed the replay memory budget".into());
                }
                let mut bytes = Vec::with_capacity(length as usize);
                file.take(MAX_FOREGROUND_DELTA_BYTES + 1)
                    .read_to_end(&mut bytes)?;
                if bytes.len() as u64 > MAX_FOREGROUND_DELTA_BYTES {
                    return Err("foreground deltas exceed the replay memory budget".into());
                }
                if foreground.is_none() {
                    return Err("foreground deltas require the initial foreground image".into());
                }
                Some(bytes)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        for (index, frame) in scene.frames.iter().enumerate() {
            if frame.foreground_patches.is_empty() {
                continue;
            }
            let bytes = foreground_deltas
                .as_ref()
                .ok_or("foreground patches require foreground-deltas.rgba")?;
            if !frame
                .foreground_patches
                .iter()
                .all(|patch| patch.validate(scene.width, scene.height, bytes.len()))
            {
                return Err(format!("invalid foreground patch in frame {index}").into());
            }
        }
        Ok(Self {
            scene,
            wallpaper,
            glyph,
            foreground,
            foreground_deltas,
        })
    }
}

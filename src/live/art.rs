use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::fixture::Scene;
use crate::renderer::LiveSprite;
use crate::Result;

use super::motion::{Layout, Pose, FOCUS_SCALE};

// Scale content around the existing tile centres. Motion, pointer hit
// testing, scrolling and the dimensions of the glass remain in layout units.
const CONTENT_SCALE: f64 = 0.85;
const SAMPLE_WIDTH: usize = 192;
const SAMPLE_HEIGHT: usize = 108;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TileArt {
    id: String,
    art_bounds: Option<[f64; 4]>,
    label_bounds: Option<[f64; 4]>,
    #[serde(default)]
    origin_phase: [f64; 2],
    variants: BTreeMap<String, [u32; 4]>,
    settled: Option<SettledArt>,
    moving: Option<MovingArt>,
}

#[derive(Deserialize)]
struct SettledArt {
    margin: [u32; 2],
    variants: BTreeMap<String, [u32; 4]>,
}

#[derive(Deserialize)]
struct MovingArt {
    variants: BTreeMap<String, [u32; 4]>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Artwork {
    pub atlas_width: u32,
    pub atlas_height: u32,
    tile_width: f64,
    tile_height: f64,
    rows: [Vec<TileArt>; 2],
}

pub(super) struct Contrast(Vec<f32>);

impl Contrast {
    pub fn read(directory: &Path) -> Result<Self> {
        let rgba = fs::read(directory.join("contrast.rgba"))?;
        if rgba.len() != SAMPLE_WIDTH * SAMPLE_HEIGHT * 4 {
            return Err("live contrast grid must be 192 × 108 RGBA8".into());
        }
        let linear = |code: u8| {
            let value = f64::from(code) / 255.0;
            if value <= 0.04045 {
                (value / 12.92) as f32
            } else {
                ((value + 0.055) / 1.055).powf(2.4) as f32
            }
        };
        let table: Vec<_> = (0..=255).map(linear).collect();
        let luma = rgba
            .chunks_exact(4)
            .map(|rgba| {
                (0.2126 * f64::from(table[rgba[0] as usize])
                    + 0.7152 * f64::from(table[rgba[1] as usize])
                    + 0.0722 * f64::from(table[rgba[2] as usize])) as f32
            })
            .collect();
        Ok(Self(luma))
    }

    pub(super) fn dark(&self, bounds: [f64; 4], stage: [f64; 2]) -> bool {
        let [x, y, width, height] = bounds;
        if width <= 0.0 || height <= 0.0 {
            return false;
        }
        let sx = SAMPLE_WIDTH as f64 / stage[0];
        let sy = SAMPLE_HEIGHT as f64 / stage[1];
        let left = ((x + width * 0.15) * sx).floor().max(0.0) as usize;
        let right = ((x + width * 0.85) * sx).ceil().max(0.0) as usize;
        let top = (y * sy).floor().max(0.0) as usize;
        let bottom = ((y + height) * sy).ceil().max(0.0) as usize;
        let right = right.min(SAMPLE_WIDTH);
        let bottom = bottom.min(SAMPLE_HEIGHT);
        if right <= left || bottom <= top {
            return false;
        }
        let (mut dimmest, mut brightest) = (1.0_f32, 0.0_f32);
        for row in top..bottom {
            let start = row * SAMPLE_WIDTH;
            for &light in &self.0[start + left..start + right] {
                dimmest = dimmest.min(light);
                brightest = brightest.max(light);
            }
        }
        (f64::from(dimmest) + 0.05) / 0.057 > 1.02 / (f64::from(brightest) + 0.05)
    }
}

impl TileArt {
    fn draw_rect(
        &self,
        variants: [&str; 2],
        [tile_x, tile_y]: [f64; 2],
        [w, h]: [f64; 2],
        scale: f64,
        scroll: f64,
    ) -> ([[u32; 4]; 2], [f64; 4]) {
        // Reuse the highest resolution matching artwork through the
        // entire spring. The input atlas includes both lines at 2×.
        // Rendering it as one sprite keeps their baselines together.
        let mut sources = variants.map(|key| self.variants[key]);
        let mut size = [w, h];
        let mut center = [tile_x, tile_y];
        if let Some(moving) = &self.moving {
            sources = variants.map(|key| moving.variants[key]);
            center[0] -= self.origin_phase[0] * scale;
            center[1] -= self.origin_phase[1] * scale;
        } else if let Some(settled) = &self.settled {
            if sources[0] == sources[1] {
                let source = settled.variants[variants[1]];
                sources = [source; 2];
                // The stored 1.07× crop already includes the lift and margins.
                let ratio = scale / FOCUS_SCALE;
                size = [f64::from(source[2]) * ratio, f64::from(source[3]) * ratio];
                // Keep the captured pixel phase when the row begins to scroll.
                center = [tile_x.round(), tile_y.round()];
            }
        }
        center[0] -= scroll;
        (
            sources,
            [
                center[0] - 0.5 * size[0],
                center[1] - 0.5 * size[1],
                size[0],
                size[1],
            ],
        )
    }
}

impl Artwork {
    pub fn validate(&self, layout: &Layout) -> Result<()> {
        if self.atlas_width == 0
            || self.atlas_height == 0
            || self.atlas_width > 4096
            || self.atlas_height > 4096
            || self.tile_width != 240.0
            || self.tile_height != 136.0
        {
            return Err("invalid live artwork dimensions".into());
        }
        for (art, row) in self.rows.iter().zip(&layout.rows) {
            if art.len() != row.tiles.len()
                || !art.iter().zip(&row.tiles).all(|(entry, tile)| {
                    if entry.id != tile.id {
                        return false;
                    }
                    let inside = |rect: [u32; 4]| {
                        let [x, y, w, h] = rect;
                        x.checked_add(w).is_some_and(|end| end <= self.atlas_width)
                            && y.checked_add(h).is_some_and(|end| end <= self.atlas_height)
                    };
                    let tile_variants = |variants: &BTreeMap<String, [u32; 4]>, density: u32| {
                        ["ll", "ld", "dl", "dd", "fll", "fld", "fdl", "fdd"]
                            .iter()
                            .all(|&state| {
                                variants.get(state).is_some_and(|&rect| {
                                    let [_, _, w, h] = rect;
                                    w == self.tile_width as u32 * density
                                        && h == self.tile_height as u32 * density
                                        && inside(rect)
                                })
                            })
                    };
                    tile_variants(&entry.variants, 1)
                        && entry
                            .moving
                            .as_ref()
                            .is_none_or(|moving| tile_variants(&moving.variants, 2))
                        && entry.settled.as_ref().is_none_or(|settled| {
                            let [margin_x, margin_y] = settled.margin;
                            margin_x <= 32
                                && margin_y <= 24
                                && ["fll", "fld", "fdl", "fdd"].iter().all(|&state| {
                                    settled.variants.get(state).is_some_and(|&rect| {
                                        rect[2] == self.tile_width as u32 + 2 * margin_x
                                            && rect[3] == self.tile_height as u32 + 2 * margin_y
                                            && inside(rect)
                                    })
                                })
                        })
                })
            {
                return Err("live artwork atlas must cover every production tile and state".into());
            }
        }
        Ok(())
    }

    pub fn sprites(
        &self,
        layout: &Layout,
        pose: &Pose,
        scene: &Scene,
        contrast: &Contrast,
        sprites: &mut Vec<LiveSprite>,
    ) {
        sprites.clear();
        let stage = [scene.stage_width, scene.stage_height];
        let sx = f64::from(scene.width) / stage[0];
        let sy = f64::from(scene.height) / stage[1];
        for (row_index, row) in layout.rows.iter().enumerate() {
            let Some(dock) = &row.dock else { continue };
            let left = dock.x - 0.5 * dock.w;
            let top = dock.y - 0.5 * dock.h;
            let right = dock.x + 0.5 * dock.w;
            let bottom = dock.y + 0.5 * dock.h;
            let clip = [
                (left * sx) as f32,
                (top * sy) as f32,
                (right * sx) as f32,
                (bottom * sy) as f32,
            ];
            for (index, tile) in row.tiles.iter().enumerate() {
                let center_x = tile.x - pose.scroll[row_index];
                let lift = pose.artwork_scale[row_index][index];
                let scale = CONTENT_SCALE * lift;
                let w = self.tile_width * scale;
                let h = self.tile_height * scale;
                let x = center_x - 0.5 * w;
                let y = tile.y - 0.5 * h;
                if x + w <= left || x >= right || y + h <= top || y >= bottom {
                    continue;
                }
                let art = &self.rows[row_index][index];
                let is_dark = |bounds: Option<[f64; 4]>| {
                    bounds.is_some_and(|[left, top, w, h]| {
                        contrast.dark(
                            [x + left * scale, y + top * scale, w * scale, h * scale],
                            stage,
                        )
                    })
                };
                let variants = match (is_dark(art.art_bounds), is_dark(art.label_bounds)) {
                    (false, false) => ["ll", "fll"],
                    (true, false) => ["dl", "fdl"],
                    (false, true) => ["ld", "fld"],
                    (true, true) => ["dd", "fdd"],
                };
                let ([rest, raised], [x, y, w, h]) = art.draw_rect(
                    variants,
                    [tile.x, tile.y],
                    [w, h],
                    scale,
                    pose.scroll[row_index],
                );
                let destination = [x * sx, y * sy, w * sx, h * sy];
                // The focus target changes before the first step of the spring.
                // Both the departing and arriving sprites follow their actual lift.
                let weight = ((lift - 1.0) / (FOCUS_SCALE - 1.0)).clamp(0.0, 1.0);
                let source = if weight == 1.0 { raised } else { rest };
                let blend = (weight > 0.0 && source != raised)
                    .then_some(([raised[0], raised[1]], weight as f32));
                let light = if row_index == 0 && weight > 0.0 {
                    pose.frame.lenses.first().map_or([0.0; 3], |lens| {
                        let dx = (lens.x - center_x) / lens.w;
                        let dy = (lens.y - tile.y) / lens.h;
                        let overlap = (1.0 - 2.0 * (dx * dx + dy * dy)).clamp(0.0, 1.0);
                        [(overlap * weight) as f32, lens.tilt[0], lens.tilt[1]]
                    })
                } else {
                    [0.0; 3]
                };
                let sprite = LiveSprite {
                    source,
                    blend,
                    destination: destination.map(|value| value as f32),
                    clip,
                    radius: (dock.radius * sx.min(sy)) as f32,
                    light,
                };
                sprites.push(sprite);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_lift_is_applied_once_around_the_tile_center() {
        let app: TileArt = serde_json::from_str(
            r#"{
            "id":"a", "variants":{"ll":[0,0,240,136],"fll":[0,0,240,136]},
            "settled":{"margin":[12,8],"variants":{"fll":[0,200,264,152]}}
        }"#,
        )
        .unwrap();
        for lift in [1.0, FOCUS_SCALE] {
            let scale = CONTENT_SCALE * lift;
            let (src, [x, y, w, h]) = app.draw_rect(
                ["ll", "fll"],
                [299.984375, 606.75],
                [240.0 * scale, 136.0 * scale],
                scale,
                98.75,
            );
            assert_eq!(src, [[0, 200, 264, 152]; 2]);
            assert_eq!([x + w * 0.5, y + h * 0.5], [201.25, 607.0]);
            assert!((w * FOCUS_SCALE / 264.0 - scale).abs() < 1e-10);
        }
    }

    #[test]
    fn input_uses_the_full_double_resolution_tile_at_rest_and_in_focus() {
        let input: TileArt = serde_json::from_str(
            r#"{
            "id":"hdmi", "originPhase":[0.25,-0.5],
            "variants":{"ll":[0,0,240,136],"fll":[0,0,240,136]},
            "moving":{"variants":{"ll":[0,200,480,272],"fll":[0,500,480,272]}}
        }"#,
        )
        .unwrap();
        for lift in [1.0, FOCUS_SCALE] {
            let scale = CONTENT_SCALE * lift;
            let size = [240.0 * scale, 136.0 * scale];
            let (src, [x, y, w, h]) =
                input.draw_rect(["ll", "fll"], [700.0, 830.0], size, scale, 0.0);
            assert_eq!(src, [[0, 200, 480, 272], [0, 500, 480, 272]]);
            assert_eq!([w, h], size);
            assert_eq!(
                [x + w * 0.5, y + h * 0.5],
                [700.0 - 0.25 * scale, 830.0 + 0.5 * scale]
            );
        }
    }

    #[test]
    fn focus_changes_and_reversals_keep_the_current_artwork_and_reflection() {
        use super::super::motion::Motion;
        let art: Artwork = serde_json::from_str(
            r#"{
            "atlasWidth": 960, "atlasHeight": 544, "tileWidth": 240, "tileHeight": 136,
            "rows": [
                [{"id":"app", "variants":{"ll":[0,0,240,136],"fll":[0,0,240,136]}}],
                [{"id":"input", "variants":{"ll":[0,0,240,136],"fll":[0,0,240,136]},
                  "moving":{"variants":{"ll":[0,272,480,272],"fll":[480,272,480,272]}}}]
            ]
        }"#,
        )
        .unwrap();
        let layout: Layout = serde_json::from_str(
            r#"{
            "trays":[], "rows":[
                {"dock":{"x":300,"y":607,"w":292.8,"h":181.52,"radius":59.84},
                 "tiles":[{"id":"app","x":300,"y":607}],"pitch":264,"visibleSlots":1},
                {"dock":{"x":300,"y":830,"w":292.8,"h":181.52,"radius":59.84},
                 "tiles":[{"id":"input","x":300,"y":830}],"pitch":264,"visibleSlots":1}
            ]
        }"#,
        )
        .unwrap();
        let scene: Scene = serde_json::from_str(
            r#"{
            "width":1920,"height":1080,"stageWidth":1920,"stageHeight":1080,"frames":[]
        }"#,
        )
        .unwrap();
        let mut motion = Motion::new(layout.clone(), 0.0);
        let sprites = |pose: Pose| {
            let mut out = vec![];
            art.sprites(&layout, &pose, &scene, &Contrast(vec![]), &mut out);
            out
        };
        let before = sprites(motion.sample(0.0));
        assert_eq!(before[0].light[0], 1.0);
        assert_eq!(before[1].source, [0, 272, 480, 272]);
        assert!(motion.select_tile((1, 0), 0.0));
        assert_eq!(before, sprites(motion.sample(0.0)));
        let midway = sprites(motion.sample(30.0));
        assert!(midway[0].light[0] > 0.0 && midway[0].light[0] < 1.0);
        let (origin, weight) = midway[1].blend.unwrap();
        assert_eq!(origin, [480, 272]);
        assert!(weight > 0.0 && weight < 1.0);
        assert!(motion.select_tile((0, 0), 30.0));
        assert_eq!(midway, sprites(motion.sample(30.0)));
        assert!(motion.select_tile((1, 0), 60.0));
        for step in 1..=12 {
            motion.sample(60.0 + f64::from(step) * 50.0);
        }
        let settled = sprites(motion.sample(660.0));
        assert_eq!(settled[0].light, [0.0; 3]);
        assert_eq!(settled[1].source, [480, 272, 480, 272]);
        assert!(settled[1].blend.is_none());
        assert!(motion.select_tile((0, 0), 660.0));
        assert_eq!(settled, sprites(motion.sample(660.0)));
    }
}

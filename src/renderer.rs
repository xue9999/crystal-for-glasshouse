use glow::{
    HasContext, NativeBuffer, NativeFramebuffer, NativeProgram, NativeTexture,
    NativeUniformLocation, NativeVertexArray,
};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

use crate::fixture::{Finish, Fixture, Frame, Glyph, Press, Scene, Shape};
use crate::program_cache::ProgramCache;
use crate::Result;

const MIP_LEVELS: i32 = 3;
const NATIVE_AMBIENT_MIP_LEVELS: i32 = 6;
const INK_MIP_LEVELS: i32 = 4;
// Quadrature for the raised lip. Equal means and variances under the
// three spectrum(9) curves keep the spatial filter achromatic.
const LIP_OFFSETS: [f32; 9] = [
    -0.0748, 0.6009, -0.7273, -0.0232, 0.6245, -0.5875, 0.0239, 0.6033, -0.5887,
];
const SHAPES: usize = 8;
type Bounds = [i32; 4];

const OVERLAY_FRAGMENT: &str = r#"#version 300 es
precision highp float;
uniform sampler2D foreground;
uniform vec2 size;
out vec4 color;
void main() {
    vec2 texturePoint = gl_FragCoord.xy / size;
    color = texture(foreground, vec2(texturePoint.x, 1.0 - texturePoint.y));
}
"#;

const MOTION_COMPOSITE_FRAGMENT: &str = r#"#version 300 es
precision highp float;
precision highp int;
uniform sampler2D foreground;
uniform sampler2D optical;
uniform ivec4 foregroundBounds;
uniform int height;
uniform bool premultiplied;
out vec4 color;
void main() {
    ivec2 pixel = ivec2(gl_FragCoord.xy);
    vec3 glass = texelFetch(optical, pixel, 0).rgb;
    ivec2 imagePixel = ivec2(pixel.x, height - 1 - pixel.y);
    if (any(lessThan(imagePixel, foregroundBounds.xy)) ||
        any(greaterThanEqual(imagePixel, foregroundBounds.zw))) {
        color = vec4(glass, 1.0);
        return;
    }

    vec4 ink = texelFetch(foreground, imagePixel, 0);
    uvec4 front = uvec4(ink * 255.0 + 0.5);
    if (front.a == 0u) {
        color = vec4(glass, 1.0);
    } else if (front.a == 255u) {
        color = vec4(ink.rgb, 1.0);
    } else {
        uvec3 back = uvec3(glass * 255.0 + 0.5);
        // Chromium rounds the premultiplied foreground and attenuated background separately.
        uvec3 inkBytes = premultiplied ? front.rgb : (front.rgb * front.a + 127u) / 255u;
        color = vec4(vec3(inkBytes + (back * (255u - front.a) + 127u) / 255u) / 255.0, 1.0);
    }
}
"#;

const SPRITE_FLOATS: usize = 19;
const ARTWORK_VERTEX: &str = r#"#version 300 es
precision highp float;
layout(location = 0) in vec4 atlasRect;
layout(location = 1) in vec4 screenRect;
layout(location = 2) in vec4 clipRect;
layout(location = 3) in vec4 treatment; // corner radius, lift, signed tilt
layout(location = 4) in vec3 variant; // atlas offset in texels and blend weight
uniform vec4 wallpaperLight;
uniform vec4 viewRect;
out vec2 screen;
out vec2 iconPoint;
flat out vec4 iconLight;
uniform vec2 size;
out vec2 atlasPoint;
flat out vec4 atlasBounds;
flat out vec3 variantBlend;
flat out vec4 contentClip;
flat out float clipRadius;
void main() {
    const vec2 quad[6] = vec2[6](vec2(0, 0), vec2(0, 1), vec2(1, 0),
                                vec2(1, 0), vec2(0, 1), vec2(1, 1));
    vec2 position = screenRect.xy + quad[gl_VertexID] * screenRect.zw;
    screen = position;
    vec2 local = (position - viewRect.xy) / viewRect.zw;
    gl_Position = vec4(local * vec2(2.0, -2.0) + vec2(-1.0, 1.0), 0.0, 1.0);
    atlasPoint = atlasRect.xy + quad[gl_VertexID] * atlasRect.zw;
    atlasBounds = vec4(atlasRect.xy + 0.5, atlasRect.xy + atlasRect.zw - 0.5);
    variantBlend = variant;
    contentClip = clipRect;
    clipRadius = treatment.x;
    vec2 center = screenRect.xy + 0.5 * screenRect.zw;
    iconPoint = (position - center) / (0.36 * screenRect.w);
    vec2 offset = wallpaperLight.xy * size - center;
    vec2 axis = mix(vec2(-0.707107), offset / max(length(offset), 1.0),
                    0.85 * smoothstep(0.002, 0.014, wallpaperLight.z));
    iconLight = vec4(axis + 0.55 * treatment.zw, treatment.y, length(treatment.zw));
}
"#;

const ARTWORK_FRAGMENT: &str = r#"#version 300 es
precision highp float;
precision highp int;
uniform sampler2D artwork;
in vec2 screen;
uniform vec2 atlasSize;
in vec2 atlasPoint;
in vec2 iconPoint;
flat in vec4 iconLight;
flat in vec4 atlasBounds;
flat in vec3 variantBlend;
flat in vec4 contentClip;
flat in float clipRadius;
out vec4 color;
vec4 texelAt(vec2 point) {
    point = clamp(point, atlasBounds.xy, atlasBounds.zw);
    vec4 ink = textureLod(artwork, point / atlasSize, 0.0);
    if (variantBlend.z > 0.0) {
        vec4 raised = textureLod(artwork, (point + variantBlend.xy) / atlasSize, 0.0);
        ink = mix(ink, raised, variantBlend.z);
    }
    return ink;
}
void main() {
    vec2 footprint = fwidth(atlasPoint);
    vec2 middle = (contentClip.xy + contentClip.zw) * 0.5;
    vec2 halfSize = (contentClip.zw - contentClip.xy) * 0.5;
    float r = clamp(clipRadius, 0.0, min(halfSize.x, halfSize.y));
    vec2 edge = abs(screen - middle) - halfSize + r;
    float distance = length(max(edge, 0.0)) + min(max(edge.x, edge.y), 0.0) - r;
    float coverage = 1.0 - smoothstep(-0.78, 0.78, distance);
    if (coverage == 0.0) discard;

    // The 2x glyphs and minified apps both need a pixel footprint.
    // Preserve the logo centre and filter the outer band of app art.
    // texelAt clamps every tap to this sprite, including its gutter.
    vec4 ink;
    bool outer = max(abs(iconPoint.x), abs(iconPoint.y)) > 0.42;
    if (footprint.x > 1.5 || (outer && footprint.x > 1.0)) {
        vec2 d = 0.25 * footprint;
        vec2 e = vec2(d.x, -d.y);
        ink = 0.25 * (texelAt(atlasPoint + d) + texelAt(atlasPoint - d)
                    + texelAt(atlasPoint + e) + texelAt(atlasPoint - e));
    } else {
        ink = texelAt(atlasPoint);
    }
    if (iconLight.z > 0.0 && ink.a > 0.82) {
        // Restrict the glint to the opaque shoulder of the icon. Work with
        // premultiplied colours so no light leaks into transparent corners.
        vec2 q = abs(iconPoint) - 0.55;
        float edgeDepth = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) + 0.55;
        float edgeMask = smoothstep(0.62, 0.99, edgeDepth);
        float facing = dot(iconPoint, iconLight.xy);
        float beam = smoothstep(0.06, 1.06, facing);
        float energy = iconLight.z * edgeMask * smoothstep(0.82, 1.0, ink.a) * (0.045 + 0.070 * iconLight.w);
        // On white icons a restrained return shadow reads where a highlight clips.
        ink.rgb *= 1.0 - 0.55 * energy * smoothstep(0.10, 1.0, -facing);
        ink.rgb += (ink.aaa - ink.rgb) * (energy * beam);
    }
    // A neighbouring quad may overlap only in its transparent margin.
    if (ink.a == 0.0) discard;
    color = ink * coverage;
}
"#;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveSprite {
    /// Atlas x, y, width and height in top-down pixels.
    pub source: [u32; 4],
    /// Origin and weight of the same-sized focused crop during a transition.
    pub blend: Option<([u32; 2], f32)>,
    /// Screen x, y, width and height in top-down pixels.
    pub destination: [f32; 4],
    /// Screen left, top, right and bottom in top-down pixels.
    pub clip: [f32; 4],
    pub radius: f32,
    /// Per-app reflection intensity and signed lens tilt.
    pub light: [f32; 3],
}

// Full-resolution colour and shadows still come from the retained plane.
// Only the selector needs a denser copy of the original atlas. Snap its
// window to whole pixel groups so a stationary tile keeps the same phase.
// Keep the texture at two texels per stage unit in both the 1080p
// launcher and the UHD replay. At 2x output the texture covers twice
// as many framebuffer pixels along each axis.
const DETAIL_TEXELS: [i32; 2] = [768, 704];

fn detail_scale(sx: f64, sy: f64) -> i32 {
    if sx.min(sy) >= 2.0 {
        1
    } else {
        2
    }
}

fn detail_origin(x: f64, y: f64, scale: i32) -> [i32; 2] {
    let aligned = |v: f64| (v / 16.0).round() as i32 * 16;
    [
        aligned(x) - DETAIL_TEXELS[0] / (2 * scale),
        aligned(y) - DETAIL_TEXELS[1] / (2 * scale),
    ]
}

struct LiveArtwork {
    program: Program,
    texture: NativeTexture,
    vertex_array: NativeVertexArray,
    instances: NativeBuffer,
    width: u32,
    height: u32,
    instance_data: Vec<f32>,
    // Keep the entire premultiplied tile on one plane. A ray crossing a
    // sprite boundary must be able to pick up the neighbouring tile.
    plane: Target,
    detail: Target,
    detail_origin: Option<[i32; 2]>,
    previous: Vec<LiveSprite>,
}

fn union(a: Bounds, b: Bounds) -> Bounds {
    if a[0] >= a[2] || a[1] >= a[3] {
        return b;
    }
    if b[0] >= b[2] || b[1] >= b[3] {
        return a;
    }
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

// Render two samples per axis in the half-size mip scratch buffer.
// Keep the tile origin on a whole output pixel even for a partial clock repair.
fn glass_tiles([left, bottom, right, top]: Bounds, size: [i32; 2]) -> impl Iterator<Item = Bounds> {
    let [tw, th] = size.map(|n| (n / 4).max(1));
    (bottom..top).step_by(th as usize).flat_map(move |y| {
        (left..right)
            .step_by(tw as usize)
            .map(move |x| [x, y, (x + tw).min(right), (y + th).min(top)])
    })
}

// Convert top-down field texels to stage coordinates. Include the neighbouring
// texel for linear filtering and eight stage pixels for gradients and shadow.
fn clock_damage_bounds(
    [x, y, w, h]: [f64; 4],
    [width, height]: [i32; 2],
    [left, top, right, bottom]: Bounds,
) -> [f64; 4] {
    let sx = w / f64::from(width);
    let sy = h / f64::from(height);
    [
        x + f64::from((left - 1).max(0)) * sx - 8.0,
        y + f64::from((top - 1).max(0)) * sy - 8.0,
        x + f64::from((right + 1).min(width)) * sx + 8.0,
        y + f64::from((bottom + 1).min(height)) * sy + 8.0,
    ]
}

fn next_mip_bounds(bounds: Bounds, from: [i32; 2], to: [i32; 2]) -> Bounds {
    // The outer taps reach two source texels from the sample center, plus
    // bilinear interpolation. Scale by both level sizes for odd dimensions.
    let start = |axis, bound: i32| (bound - 3).max(0) * to[axis] / from[axis];
    let end = |axis, bound: i32| ((bound + 3) * to[axis] + from[axis] - 1) / from[axis];
    [
        start(0, bounds[0]),
        start(1, bounds[1]),
        end(0, bounds[2]).min(to[0]),
        end(1, bounds[3]).min(to[1]),
    ]
}

#[cfg(test)]
mod tests {
    use super::{clock_damage_bounds, ink_damage, next_mip_bounds, LiveSprite};

    #[test]
    fn glass_tiles_cover_partial_and_odd_rectangles_exactly_once() {
        for (size, rect) in [
            ([1920, 1080], [711, 706, 1207, 942]),
            ([1919, 1079], [0, 0, 1919, 1079]),
            ([17, 15], [6, 3, 7, 4]),
        ] {
            let [l, b, r, t] = rect;
            let mut covered = vec![false; ((r - l) * (t - b)) as usize];
            for [x0, y0, x1, y1] in super::glass_tiles(rect, size) {
                assert!(x0 >= l && y0 >= b && x1 <= r && y1 <= t);
                assert!(2 * (x1 - x0) <= size[0] / 2);
                assert!(2 * (y1 - y0) <= size[1] / 2);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let i = ((y - b) * (r - l) + x - l) as usize;
                        assert!(!std::mem::replace(&mut covered[i], true));
                    }
                }
            }
            assert!(covered.into_iter().all(|v| v));
        }
    }

    #[test]
    fn detail_window_covers_the_stretched_selector_between_snap_points() {
        // A fast vertical movement can stretch the dome to 161 stage
        // units from its centre. Include snap and filter margins.
        for density in [1.0, 2.0] {
            let scale = super::detail_scale(density, density);
            assert_eq!(f64::from(scale) * density, 2.0);
            for step in 0..=128 {
                let x = density * (444.0 + f64::from(step) / 4.0);
                let y = density * (613.0 + f64::from(step) / 4.0);
                let [left, top] = super::detail_origin(x, y, scale);
                let u = (x - f64::from(left)) / density;
                let v = (y - f64::from(top)) / density;
                assert!((170.0..=214.0).contains(&u));
                assert!((168.0..=184.0).contains(&v));
            }
        }
    }

    #[test]
    fn lip_sampling_preserves_neutral_edges() {
        let weights = super::spectrum(super::LIP_OFFSETS.len());
        for channel in 0..3 {
            let mut mean = 0.0;
            let mut spread = 0.0;
            for (i, x) in super::LIP_OFFSETS.into_iter().enumerate() {
                let weight = weights[i * 4 + channel];
                mean += weight * x;
                spread += weight * x * x;
            }
            assert!(mean.abs() < 0.0001);
            assert!((spread - 0.2646).abs() < 0.0001);
        }
    }

    #[test]
    fn ink_repairs_cover_vacated_and_new_pixels_at_stationary_focus() {
        let tile = LiveSprite {
            source: [0, 0, 104, 104],
            blend: None,
            destination: [30.5, 50.0, 104.0, 104.0],
            clip: [0.0, 0.0, 280.0, 200.0],
            radius: 25.0,
            light: [0.0; 3],
        };
        let screen = [0, 0, 320, 200];
        let mut shifted = tile;
        shifted.destination[0] += 160.0;
        assert_eq!(ink_damage(&[tile], &[tile], screen), [0; 4]);
        assert_eq!(ink_damage(&[tile], &[shifted], screen), [29, 45, 281, 151]);
        assert_eq!(ink_damage(&[tile], &[], screen), [29, 45, 136, 151]);
        assert_eq!(ink_damage(&[], &[tile], screen), [29, 45, 136, 151]);
    }

    #[test]
    fn changing_ink_without_moving_a_sprite_invalidates_its_bounds() {
        let badge = LiveSprite {
            source: [100, 8, 24, 16],
            blend: None,
            destination: [8.0, 6.0, 24.0, 16.0],
            clip: [0.0, 0.0, 60.0, 60.0],
            radius: 0.0,
            light: [0.0; 3],
        };
        let screen = [0, 0, 100, 80];
        let mut changed = badge;
        changed.source[0] += 24;
        assert_eq!(ink_damage(&[badge], &[changed], screen), [7, 57, 33, 75]);
        changed = badge;
        changed.light[1] = 0.5;
        assert_eq!(ink_damage(&[badge], &[changed], screen), [7, 57, 33, 75]);
        changed = badge;
        changed.blend = Some(([124, 8], 0.5));
        assert_eq!(ink_damage(&[badge], &[changed], screen), [7, 57, 33, 75]);
        let mut fading = changed;
        fading.blend = Some(([124, 8], 0.25));
        assert_eq!(ink_damage(&[changed], &[fading], screen), [7, 57, 33, 75]);
    }

    #[test]
    fn clock_repair_keeps_filter_and_shadow_margins_on_changed_digits() {
        let stage = [712.0, 107.0, 496.0, 224.0];
        let field = [744, 336];
        assert_eq!(
            clock_damage_bounds(stage, field, [0, 0, 744, 336]),
            [704.0, 99.0, 1216.0, 339.0]
        );
        assert_eq!(
            clock_damage_bounds(stage, field, [451, 55, 620, 281]),
            [1004.0, 135.0, 1134.0, 303.0]
        );
    }

    #[test]
    fn mip_damage_covers_bilinear_filter_support_at_odd_and_even_sizes() {
        for width in [1, 2, 3, 7, 16, 135, 192] {
            let smaller = (width / 2).max(1);
            for dirty_x in 0..width {
                let [left, _, right, _] =
                    next_mip_bounds([dirty_x, 0, dirty_x + 1, 1], [width, 1], [smaller, 1]);
                for x in 0..smaller {
                    for offset in [-2.0, -1.0, 0.0, 1.0, 2.0] {
                        let sampled = (f64::from(x) + 0.5) * f64::from(width) / f64::from(smaller)
                            + offset
                            - 0.5;
                        let first = (sampled.floor() as i32).clamp(0, width - 1);
                        let last = (sampled.ceil() as i32).clamp(0, width - 1);
                        if (first..=last).contains(&dirty_x) {
                            assert!(
                                (left..right).contains(&x),
                                "width={width}, source={dirty_x}, output={x}"
                            );
                        }
                    }
                }
            }
        }
    }
}

impl LiveSprite {
    fn bounds(&self, width: i32, height: i32) -> Bounds {
        let [x, y, w, h] = self.destination;
        // The guard covers fractional vertex positions and antialiased clip edges.
        let left = x.max(self.clip[0]).floor() as i32;
        let top = y.max(self.clip[1]).floor() as i32;
        let right = (x + w).min(self.clip[2]).ceil() as i32;
        let bottom = (y + h).min(self.clip[3]).ceil() as i32;
        [
            left.saturating_sub(1).clamp(0, width),
            height
                .saturating_sub(bottom.saturating_add(1))
                .clamp(0, height),
            right.saturating_add(1).clamp(0, width),
            height
                .saturating_sub(top.saturating_sub(1))
                .clamp(0, height),
        ]
    }
}

fn ink_damage(previous: &[LiveSprite], sprites: &[LiveSprite], full: Bounds) -> Bounds {
    let mut damage = [0; 4];
    for i in 0..sprites.len().max(previous.len()) {
        let previous = previous.get(i);
        let current = sprites.get(i);
        if previous != current {
            for sprite in previous.into_iter().chain(current) {
                damage = union(damage, sprite.bounds(full[2], full[3]));
            }
        }
    }
    damage
}

struct Program {
    id: NativeProgram,
    locations: HashMap<&'static str, NativeUniformLocation>,
}

impl Program {
    unsafe fn link(
        gl: &glow::Context,
        vertex: &str,
        fragment: &str,
        uniforms: &[&'static str],
    ) -> Result<Self> {
        let (id, _) = Self::link_source(gl, vertex, fragment, false)?;
        Ok(Self::linked(gl, id, uniforms))
    }

    unsafe fn link_source(
        gl: &glow::Context,
        vertex: &str,
        fragment: &str,
        retrievable: bool,
    ) -> Result<(NativeProgram, Option<u32>)> {
        unsafe fn compile(
            gl: &glow::Context,
            stage: u32,
            text: &str,
        ) -> Result<glow::NativeShader> {
            let shader = gl.create_shader(stage)?;
            gl.shader_source(shader, text);
            gl.compile_shader(shader);
            if gl.get_shader_compile_status(shader) {
                return Ok(shader);
            }
            let detail = gl.get_shader_info_log(shader);
            gl.delete_shader(shader);
            Err(detail.into())
        }

        let vertex = compile(gl, glow::VERTEX_SHADER, vertex)?;
        let fragment = match compile(gl, glow::FRAGMENT_SHADER, fragment) {
            Ok(shader) => shader,
            Err(error) => {
                gl.delete_shader(vertex);
                return Err(error);
            }
        };
        let id = match gl.create_program() {
            Ok(id) => id,
            Err(error) => {
                gl.delete_shader(vertex);
                gl.delete_shader(fragment);
                return Err(error.into());
            }
        };
        gl.attach_shader(id, vertex);
        gl.attach_shader(id, fragment);
        let hint_error = if retrievable {
            gl.program_binary_retrievable_hint(id, true);
            let error = gl.get_error();
            (error != glow::NO_ERROR).then_some(error)
        } else {
            None
        };
        gl.link_program(id);
        gl.delete_shader(vertex);
        gl.delete_shader(fragment);
        if !gl.get_program_link_status(id) {
            let detail = gl.get_program_info_log(id);
            gl.delete_program(id);
            return Err(detail.into());
        }
        Ok((id, hint_error))
    }

    unsafe fn linked(gl: &glow::Context, id: NativeProgram, uniforms: &[&'static str]) -> Self {
        let locations = uniforms
            .iter()
            .filter_map(|&name| {
                gl.get_uniform_location(id, name)
                    .map(|location| (name, location))
            })
            .collect();
        Self { id, locations }
    }

    fn location(&self, name: &str) -> Option<&NativeUniformLocation> {
        self.locations.get(name)
    }
}

struct Target {
    texture: NativeTexture,
    buffer: NativeFramebuffer,
    levels: i32,
}

struct Overlay {
    program: Program,
    texture: NativeTexture,
    next_frame: usize,
    bounds: Option<Bounds>,
    premultiplied: bool,
}

#[derive(serde::Serialize)]
pub struct Presentation {
    foreground_upload_ms: f64,
    backdrop_copy_ms: f64,
    foreground_draw_ms: f64,
    foreground_upload_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    fused_composite_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    composite_repair_pixels: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dirty_bounds_gl: Option<[i32; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    screen_blit_ms: Option<f64>,
}

fn foreground_bounds(fixture: &Fixture, foreground: &[u8]) -> Option<Bounds> {
    let mut bounds: Option<Bounds> = None;
    let mut expand = |image: &[u8], x: i32, y: i32, width: i32| {
        for (row, pixels) in image.chunks_exact(width as usize * 4).enumerate() {
            let mut opaque = pixels
                .chunks_exact(4)
                .enumerate()
                .filter_map(|(column, pixel)| (pixel[3] != 0).then_some(column as i32));
            if let Some(first) = opaque.next() {
                let last = opaque.next_back().unwrap_or(first);
                let y = y + row as i32;
                let included = [x + first, y, x + last + 1, y + 1];
                bounds = match bounds {
                    Some([left, top, right, bottom]) => Some([
                        left.min(included[0]),
                        top.min(included[1]),
                        right.max(included[2]),
                        bottom.max(included[3]),
                    ]),
                    None => Some(included),
                };
            }
        }
    };
    expand(foreground, 0, 0, fixture.scene.width);
    if let Some(deltas) = &fixture.foreground_deltas {
        for patch in fixture
            .scene
            .frames
            .iter()
            .flat_map(|frame| &frame.foreground_patches)
        {
            expand(
                &deltas[patch.offset..patch.offset + patch.byte_len()],
                patch.x,
                patch.y,
                patch.width,
            );
        }
    }
    bounds
}

impl Target {
    unsafe fn new(gl: &glow::Context, width: i32, height: i32, levels: i32) -> Result<Self> {
        let texture = gl.create_texture()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        configure_texture(gl, levels);
        gl.tex_storage_2d(glow::TEXTURE_2D, levels + 1, glow::RGBA8, width, height);
        let buffer = gl.create_framebuffer()?;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(buffer));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
            return Err("Crystal render target is incomplete".into());
        }
        Ok(Self {
            texture,
            buffer,
            levels,
        })
    }
}

unsafe fn configure_texture(gl: &glow::Context, levels: i32) {
    let minification = if levels > 0 {
        glow::LINEAR_MIPMAP_LINEAR
    } else {
        glow::LINEAR
    };
    for (name, value) in [
        (glow::TEXTURE_MIN_FILTER, minification),
        (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
        (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
        (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
        (glow::TEXTURE_MAX_LEVEL, levels as u32),
    ] {
        gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
    }
}

fn flip_rows(pixels: &[u8], stride: usize) -> Vec<u8> {
    pixels
        .chunks_exact(stride)
        .rev()
        .flatten()
        .copied()
        .collect()
}

// The browser normalizes Float32 samples using Float64 channel sums.
fn spectrum(count: usize) -> Vec<f32> {
    let mut values = Vec::with_capacity(count * 4);
    let mut sums = [0.0; 3];
    let gaussian = |x: f64, center: f64, width: f64| (-0.5 * ((x - center) / width).powi(2)).exp();
    for index in 0..count {
        let t = index as f64 / (count - 1) as f64;
        let weights = [
            (gaussian(t, 0.1, 0.2) + 0.16 * gaussian(t, 1.0, 0.12)) as f32,
            gaussian(t, 0.5, 0.18) as f32,
            gaussian(t, 0.88, 0.18) as f32,
            t as f32,
        ];
        for (sum, &weight) in sums.iter_mut().zip(weights.iter()) {
            *sum += f64::from(weight);
        }
        values.extend(weights);
    }
    for weights in values.chunks_exact_mut(4) {
        for (value, sum) in weights.iter_mut().zip(sums.iter()) {
            *value = (f64::from(*value) / sum) as f32;
        }
    }
    values
}

fn check(gl: &glow::Context, step: &str) -> Result<()> {
    let error = unsafe { gl.get_error() };
    if error != glow::NO_ERROR {
        return Err(format!("{step}: GLES error 0x{error:x}").into());
    }
    Ok(())
}

pub struct Renderer {
    gl: glow::Context,
    crystal: Program,
    downsample: Program,
    copy: Program,
    overlay: Option<Overlay>,
    live_artwork: Option<LiveArtwork>,
    glyph_texture: NativeTexture,
    source: Target,
    base: Target,
    scratch: Target,
    retained: Target,
    width: i32,
    height: i32,
    stage_width: f64,
    stage_height: f64,
    pixel_scale_x: f64,
    pixel_scale_y: f64,
    trays: Vec<Shape>,
    base_merge: Option<f64>,
    live_clock_glyph: Option<Glyph>,
    clock_dirty: Option<Bounds>,
    last_lens: Option<Bounds>,
    optical_damage: Bounds,
    ink_damage: Bounds,
    optics_capture: Option<Target>,
    live_lenses: Vec<Shape>,
    live_press: Press,
    wallpaper_light: [f32; 4],
    last_validation: Option<f64>,
}

impl Renderer {
    pub fn new(
        gl: glow::Context,
        shader_dir: &Path,
        fixture: &Fixture,
        cache: Option<&mut ProgramCache>,
        mut stage: impl FnMut(&str) -> Result<()>,
    ) -> Result<Self> {
        let Scene {
            width,
            height,
            stage_width,
            stage_height,
            ..
        } = fixture.scene;
        let vertex = fs::read_to_string(shader_dir.join("crystal.vert"))?;
        let shader = |file| fs::read_to_string(shader_dir.join(file));
        unsafe {
            stage("compile_crystal")?;
            let fragment = shader("crystal.frag")?;
            let link = |hint| Program::link_source(&gl, &vertex, &fragment, hint);
            let id = match cache {
                Some(cache) => cache.link(
                    &gl,
                    &vertex,
                    &fragment,
                    &shader_dir.join("crystal.bin"),
                    link,
                )?,
                None => link(false)?.0,
            };
            let crystal = Program::linked(
                &gl,
                id,
                &[
                    "stageSize",
                    "pixelScale",
                    "sampleGrid",
                    "light",
                    "press",
                    "shapeCount",
                    "bounds[0]",
                    "contours[0]",
                    "surfaceBezel[0]",
                    "surfaceAppearance[0]",
                    "mergeAndShadow",
                    "spectrum[0]",
                    "spectrumHome[0]",
                    "lipOffsets[0]",
                    "backdrop",
                    "sourceBackdrop",
                    "backdropMaxLod",
                    "wallpaperLight",
                    "lensTilt",
                    "inkPlane",
                    "inkDetail",
                    "detailView",
                    "hasInk",
                    "parentCount",
                    "parentBounds[0]",
                    "parentBevels[0]",
                    "glyphField",
                    "glyphShape",
                    "glyphRange",
                    "opticalBounds",
                ],
            );
            stage("compile_backdrop")?;
            let downsample = Program::link(
                &gl,
                &vertex,
                &shader("downsample.frag")?,
                &["inputLevel", "texel", "outputSize", "sourceLod"],
            )?;
            let copy = Program::link(
                &gl,
                &vertex,
                &shader("copy.frag")?,
                &["backdrop", "stageSize", "pixelScale", "inkPlane", "hasInk"],
            )?;
            gl.use_program(Some(downsample.id));
            gl.uniform_1_i32(downsample.location("inputLevel"), 0);
            gl.use_program(Some(copy.id));
            gl.uniform_1_i32(copy.location("backdrop"), 0);
            gl.uniform_1_i32(copy.location("inkPlane"), 3);
            gl.use_program(Some(crystal.id));
            gl.uniform_4_f32_slice(crystal.location("spectrum[0]"), &spectrum(16));
            gl.uniform_4_f32_slice(
                crystal.location("spectrumHome[0]"),
                &spectrum(LIP_OFFSETS.len()),
            );
            gl.uniform_1_f32_slice(crystal.location("lipOffsets[0]"), &LIP_OFFSETS);
            gl.uniform_1_i32(crystal.location("backdrop"), 0);
            gl.uniform_1_i32(crystal.location("glyphField"), 1);
            gl.uniform_1_i32(crystal.location("sourceBackdrop"), 2);
            gl.uniform_1_i32(crystal.location("inkPlane"), 3);
            gl.uniform_1_i32(crystal.location("inkDetail"), 4);
            let light = (-100.0_f64).to_radians();
            gl.uniform_2_f32(
                crystal.location("light"),
                light.cos() as f32,
                light.sin() as f32,
            );

            let glyph_texture = gl.create_texture()?;
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(glyph_texture));
            configure_texture(&gl, 0);
            gl.active_texture(glow::TEXTURE0);

            stage("allocate_textures")?;
            let available_levels = width.max(height).ilog2() as i32;
            let source_levels = if fragment.contains("#define NATIVE_HOME") {
                NATIVE_AMBIENT_MIP_LEVELS
            } else {
                MIP_LEVELS
            };
            let source = Target::new(&gl, width, height, available_levels.min(source_levels))?;
            let base = Target::new(&gl, width, height, available_levels.min(MIP_LEVELS))?;
            let scratch = Target::new(&gl, (width >> 1).max(1), (height >> 1).max(1), 0)?;
            let retained = Target::new(&gl, width, height, 0)?;

            gl.bind_texture(glow::TEXTURE_2D, Some(source.texture));
            let wallpaper = &fixture.wallpaper;
            let wallpaper_light = if source_levels == NATIVE_AMBIENT_MIP_LEVELS {
                crate::wallpaper_light::locate(wallpaper, width as usize, height as usize)
            } else {
                [0.0; 4]
            };
            gl.uniform_4_f32_slice(crystal.location("wallpaperLight"), &wallpaper_light);
            let wallpaper = flip_rows(wallpaper, (width * 4) as usize);
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                width,
                height,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&wallpaper)),
            );
            stage("prepare_foreground")?;
            let overlay = if let Some(ref foreground) = fixture.foreground {
                let program = if fixture.foreground_deltas.is_some() {
                    Program::link(
                        &gl,
                        &vertex,
                        MOTION_COMPOSITE_FRAGMENT,
                        &[
                            "foreground",
                            "optical",
                            "foregroundBounds",
                            "height",
                            "premultiplied",
                        ],
                    )?
                } else {
                    Program::link(&gl, &vertex, OVERLAY_FRAGMENT, &["foreground", "size"])?
                };
                gl.use_program(Some(program.id));
                gl.uniform_1_i32(program.location("foreground"), 0);
                let bounds = foreground_bounds(fixture, foreground);
                if fixture.foreground_deltas.is_some() {
                    gl.uniform_1_i32(program.location("optical"), 3);
                    gl.uniform_1_i32(program.location("height"), height);
                    gl.uniform_1_i32(
                        program.location("premultiplied"),
                        i32::from(fixture.scene.foreground_premultiplied),
                    );
                    gl.uniform_4_i32_slice(
                        program.location("foregroundBounds"),
                        &bounds.unwrap_or([0; 4]),
                    );
                }
                let texture = gl.create_texture()?;
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                configure_texture(&gl, 0);
                gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RGBA8, width, height);
                gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    0,
                    0,
                    width,
                    height,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(foreground)),
                );
                Some(Overlay {
                    program,
                    texture,
                    next_frame: 0,
                    bounds,
                    premultiplied: fixture.scene.foreground_premultiplied,
                })
            } else {
                None
            };
            let renderer = Self {
                gl,
                crystal,
                downsample,
                copy,
                overlay,
                live_artwork: None,
                glyph_texture,
                source,
                base,
                scratch,
                retained,
                width,
                height,
                stage_width,
                stage_height,
                pixel_scale_x: width as f64 / stage_width,
                pixel_scale_y: height as f64 / stage_height,
                trays: Vec::new(),
                base_merge: None,
                live_clock_glyph: None,
                clock_dirty: None,
                last_lens: None,
                optical_damage: [0; 4],
                ink_damage: [0; 4],
                optics_capture: None,
                live_lenses: Vec::new(),
                live_press: Press::default(),
                wallpaper_light,
                last_validation: None,
            };
            let glyph = fixture
                .scene
                .frames
                .iter()
                .flat_map(|frame| frame.trays.iter().chain(&frame.lenses))
                .find_map(|shape| shape.glyph.as_ref());
            renderer.upload_glyph(glyph, &fixture.glyph, None);
            stage("build_wallpaper_pyramid")?;
            renderer.build_pyramid(&renderer.source, None);
            check(&renderer.gl, "Crystal setup and wallpaper upload")?;
            Ok(renderer)
        }
    }

    unsafe fn upload_glyph(&self, glyph: Option<&Glyph>, contents: &[u8], damage: Option<Bounds>) {
        let gl = &self.gl;
        let (width, height, contents) = match glyph {
            Some(glyph) => (glyph.width, glyph.height, contents),
            None => (1, 1, &[255, 0][..]),
        };
        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, Some(self.glyph_texture));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        if let Some([x, y, right, bottom]) = damage {
            // Keep the worker's row stride so the render thread never repacks pixels.
            let offset = 2 * (y * width + x) as usize;
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, width);
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                x,
                y,
                right - x,
                bottom - y,
                glow::RG,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&contents[offset..])),
            );
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        } else {
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RG8 as i32,
                width,
                height,
                0,
                glow::RG,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(contents)),
            );
        }
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        gl.active_texture(glow::TEXTURE0);
    }

    pub fn update_clock_glyph(
        &mut self,
        glyph: &Glyph,
        contents: &[u8],
        damage: Option<Bounds>,
    ) -> Result<()> {
        let (w, h) = (glyph.width, glyph.height);
        if contents.len() != 2 * w as usize * h as usize {
            return Err("invalid clock field size".into());
        }
        let same_field = self.live_clock_glyph.as_ref() == Some(glyph);
        let damage = same_field.then(|| match damage {
            Some([l, t, r, b]) if 0 <= l && l < r && r <= w && 0 <= t && t < b && b <= h => {
                [l, t, r, b]
            }
            _ => [0, 0, w, h],
        });
        unsafe { self.upload_glyph(Some(glyph), contents, damage) };
        check(&self.gl, "live clock glyph upload")?;
        if let Some(bounds) = damage {
            self.clock_dirty = Some(union(self.clock_dirty.unwrap_or_default(), bounds));
        } else {
            self.clock_dirty = None;
            self.live_clock_glyph = Some(glyph.clone());
            self.base_merge = None;
        }
        Ok(())
    }

    pub fn replace_wallpaper(&mut self, pixels: Vec<u8>) -> Result<()> {
        let (w, h) = (self.width, self.height);
        if pixels.len() != w as usize * h as usize * 4 {
            return Err("invalid wallpaper size".into());
        }
        let light = crate::wallpaper_light::locate(&pixels, w as usize, h as usize);
        self.wallpaper_light = light;
        let pixels = flip_rows(&pixels, (w * 4) as usize);
        unsafe {
            let gl = &self.gl;
            gl.use_program(Some(self.crystal.id));
            gl.uniform_4_f32_slice(self.crystal.location("wallpaperLight"), &light);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.source.texture));
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                w,
                h,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&pixels)),
            );
            self.build_pyramid(&self.source, None);
            self.base_merge = None;
            check(gl, "rotate wallpaper")
        }
    }

    unsafe fn build_pyramid(&self, target: &Target, mut damage: Option<Bounds>) {
        let gl = &self.gl;
        let stage = &self.downsample;
        gl.use_program(Some(stage.id));
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.scratch.buffer));
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(target.texture));
        let (mut width, mut height) = (self.width, self.height);
        if damage.is_some() {
            gl.enable(glow::SCISSOR_TEST);
        }
        for level in 1..=target.levels {
            gl.uniform_2_f32(
                stage.location("texel"),
                1.0 / width as f32,
                1.0 / height as f32,
            );
            let from = [width, height];
            width = (from[0] >> 1).max(1);
            height = (from[1] >> 1).max(1);
            gl.uniform_2_f32(stage.location("outputSize"), width as f32, height as f32);
            gl.uniform_1_f32(stage.location("sourceLod"), (level - 1) as f32);
            gl.viewport(0, 0, width, height);
            if let Some(bounds) = &mut damage {
                *bounds = next_mip_bounds(*bounds, from, [width, height]);
                let [left, bottom, right, top] = *bounds;
                gl.scissor(left, bottom, right - left, top - bottom);
            }
            let [left, bottom, right, top] = damage.unwrap_or([0, 0, width, height]);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.copy_tex_sub_image_2d(
                glow::TEXTURE_2D,
                level,
                left,
                bottom,
                left,
                bottom,
                right - left,
                top - bottom,
            );
        }
        if damage.is_some() {
            gl.disable(glow::SCISSOR_TEST);
        }
    }

    unsafe fn set_parent_docks(&self, trays: &[Shape]) {
        let gl = &self.gl;
        let crystal = &self.crystal;
        let mut count = 0;
        let mut bounds = [0.0; SHAPES * 4];
        let mut bevels = [0.0; SHAPES * 3];
        for shape in trays {
            if shape.finish != Some(Finish::Clear) || shape.glyph.is_some() {
                continue;
            }
            let half_width = shape.w * 0.5;
            let half_height = shape.h * 0.5;
            let inradius = half_width.min(half_height);
            let bevel = if shape.bezel != 0.0 {
                shape.bezel
            } else {
                70.0
            };
            bounds[count * 4..][..4].copy_from_slice(&[
                shape.x as f32,
                shape.y as f32,
                half_width as f32,
                half_height as f32,
            ]);
            bevels[count * 3..][..3].copy_from_slice(&[
                shape.radius.min(inradius) as f32,
                shape.corner_power() as f32,
                bevel.min(inradius * 0.98).max(1.0) as f32,
            ]);
            count += 1;
        }
        gl.uniform_1_i32(crystal.location("parentCount"), count as i32);
        if count > 0 {
            gl.uniform_4_f32_slice(crystal.location("parentBounds[0]"), &bounds[..4 * count]);
            gl.uniform_3_f32_slice(crystal.location("parentBevels[0]"), &bevels[..3 * count]);
        }
    }

    unsafe fn set_projection(&self, program: &Program) {
        self.gl.uniform_2_f32(
            program.location("stageSize"),
            self.stage_width as f32,
            self.stage_height as f32,
        );
        self.gl.uniform_2_f32(
            program.location("pixelScale"),
            self.pixel_scale_x as f32,
            self.pixel_scale_y as f32,
        );
    }

    unsafe fn bind_ink(&self, program: &Program, enabled: bool) {
        let gl = &self.gl;
        let ink = self.live_artwork.as_ref().filter(|_| enabled);
        gl.uniform_1_i32(program.location("hasInk"), i32::from(ink.is_some()));
        // A previous animated overlay can leave the destination bound to
        // unit 3. Never bind a draw attachment to an active sampler.
        gl.active_texture(glow::TEXTURE3);
        let texture = ink.map_or(self.source.texture, |art| art.plane.texture);
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        if let Some(location) = program.location("detailView") {
            gl.active_texture(glow::TEXTURE4);
            let detail = ink.and_then(|art| art.detail_origin.map(|o| (o, art.detail.texture)));
            let ([x, y], texture) = detail.unwrap_or(([0, 0], self.source.texture));
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.uniform_3_f32(
                Some(location),
                x as f32,
                y as f32,
                detail_scale(self.pixel_scale_x, self.pixel_scale_y) as f32,
            );
        }
        gl.active_texture(glow::TEXTURE0);
    }

    unsafe fn restore_backdrop(&self, target: &Target, bounds: Option<Bounds>) {
        let gl = &self.gl;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.retained.buffer));
        gl.viewport(0, 0, self.width, self.height);
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(target.texture));
        gl.use_program(Some(self.copy.id));
        self.set_projection(&self.copy);
        self.bind_ink(&self.copy, true);
        if let Some([left, bottom, right, top]) = bounds {
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(left, bottom, right - left, top - bottom);
        }
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
        if bounds.is_some() {
            gl.disable(glow::SCISSOR_TEST);
        }
    }

    unsafe fn draw_optics(
        &self,
        from: &Target,
        to: &Target,
        frame: &Frame,
        lenses: bool,
        previous: Option<Bounds>,
        restrict: Option<Bounds>,
    ) -> Option<Bounds> {
        let shapes = if lenses { &frame.lenses } else { &frame.trays };
        if shapes.is_empty() {
            if let Some(bounds) = previous {
                self.restore_backdrop(from, Some(bounds));
            }
            return None;
        }
        let sx = self.pixel_scale_x;
        let sy = self.pixel_scale_y;
        let (mut min_x, mut min_y, mut max_x, mut max_y) =
            (self.stage_width, self.stage_height, 0.0_f64, 0.0_f64);
        let mut vertices = [0.0; SHAPES * 4];
        let mut contours = [0.0; SHAPES * 4];
        let mut bezels = [0.0; SHAPES];
        let mut appearance = [0.0; SHAPES * 2];
        let (mut glyph_shape, mut glyph_range) = (-1, 0.0);
        let mut regions = [[0; 4]; SHAPES];
        let supersample = !lenses
            && self.live_artwork.is_some()
            && self.width >= 4
            && self.height >= 4
            && self.crystal.location("sampleGrid").is_some();
        for (index, shape) in shapes.iter().enumerate() {
            let half_width = shape.w * 0.5;
            let half_height = shape.h * 0.5;
            vertices[4 * index..][..4].copy_from_slice(&[
                shape.x as f32,
                shape.y as f32,
                half_width as f32,
                half_height as f32,
            ]);
            contours[4 * index..][..4].copy_from_slice(&[
                shape.radius.min(half_width).min(half_height) as f32,
                shape.angle as f32,
                shape.stretch as f32,
                shape.group as f32,
            ]);
            bezels[index] = shape.bezel as f32;
            appearance[2 * index] = match shape.finish {
                Some(Finish::Clear) => 1.0,
                Some(Finish::Lifted) => 2.0,
                Some(Finish::Clock) => 3.0,
                None => 0.0,
            };
            appearance[2 * index + 1] = shape.corner_power() as f32;
            if let Some(glyph) = &shape.glyph {
                glyph_shape = index as i32;
                glyph_range = glyph.range;
            }
            let margin = ((shape.w * shape.w + shape.h * shape.h).sqrt() * 0.5 * shape.stretch)
                + frame.merge
                + 40.0
                + 1.0 / sx.min(sy);
            if supersample {
                // Include shadows, but avoid rasterising the gap between the
                // clock and the shelves. Each draw still sees every shape.
                regions[index] = [
                    ((shape.x - half_width - margin) * sx).floor() as i32,
                    self.height - ((shape.y + half_height + margin) * sy).ceil() as i32,
                    ((shape.x + half_width + margin) * sx).ceil() as i32,
                    self.height - ((shape.y - half_height - margin) * sy).floor() as i32,
                ];
            }
            min_x = min_x.min(shape.x - half_width - margin);
            min_y = min_y.min(shape.y - half_height - margin);
            max_x = max_x.max(shape.x + half_width + margin);
            max_y = max_y.max(shape.y + half_height + margin);
        }
        let minimum_scale = sx.min(sy);
        let stretch = f64::from(contours[2]);
        if self.live_artwork.is_some()
            && lenses
            && shapes.len() == 1
            && shapes[0].finish == Some(Finish::Lifted)
            && glyph_shape < 0
            && (0.0..=0.35).contains(&stretch)
            && minimum_scale >= 1.0 / 36.0
        {
            // Match the web renderer's bound in Float32 uniform space.
            let scale_along = 1.0 + stretch;
            let scale_across = 1.0 / scale_along.sqrt();
            let angle = f64::from(contours[1]);
            let (along_x, along_y) = (angle.cos(), angle.sin());
            let delta_scale = scale_along - scale_across;
            let cross = (delta_scale * along_x * along_y).abs();
            let width = f64::from(vertices[2]) + 28.0 / scale_across;
            let height = f64::from(vertices[3]) + 28.0 / scale_across;
            let padding = 2.0 + 1.0 / minimum_scale;
            let half_width =
                (scale_across + delta_scale * along_x * along_x) * width + cross * height + padding;
            let half_height =
                cross * width + (scale_across + delta_scale * along_y * along_y) * height + padding;
            if half_width.is_finite() && half_height.is_finite() {
                let x = f64::from(vertices[0]);
                let y = f64::from(vertices[1]) + 10.0;
                min_x = min_x.max(x - half_width);
                max_x = max_x.min(x + half_width);
                // The contact shadow projects up to 17 + 10 px above the
                // silhouette when the photo lights the lens from below.
                min_y = min_y.max(y - half_height - 9.0);
                max_y = max_y.min(y + half_height);
            }
        }
        let left = ((min_x * sx).floor() as i32).max(0);
        let right = ((max_x * sx).ceil() as i32).min(self.width);
        let bottom = (self.height - (max_y * sy).ceil() as i32).max(0);
        let top = (self.height - (min_y * sy).floor() as i32).min(self.height);
        if right <= left || top <= bottom {
            if let Some(bounds) = previous {
                self.restore_backdrop(from, Some(bounds));
            }
            return None;
        }
        let mut scissor = [left, bottom, right, top];
        if let Some([old_left, old_bottom, old_right, old_top]) = previous {
            let union = [
                left.min(old_left),
                bottom.min(old_bottom),
                right.max(old_right),
                top.max(old_top),
            ];
            let area = |[x1, y1, x2, y2]: Bounds| (x2 - x1) * (y2 - y1);
            // The optical shader samples the unwarped backdrop outside the new lens.
            if area(union) <= area(scissor) + area([old_left, old_bottom, old_right, old_top]) {
                scissor = union;
            } else {
                self.restore_backdrop(from, previous);
            }
        }
        if let Some([left, bottom, right, top]) = restrict {
            scissor = [
                scissor[0].max(left),
                scissor[1].max(bottom),
                scissor[2].min(right),
                scissor[3].min(top),
            ];
            if scissor[0] >= scissor[2] || scissor[1] >= scissor[3] {
                return None;
            }
        }

        let gl = &self.gl;
        let crystal = &self.crystal;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(to.buffer));
        gl.viewport(0, 0, self.width, self.height);
        gl.active_texture(glow::TEXTURE2);
        gl.bind_texture(glow::TEXTURE_2D, Some(self.source.texture));
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(from.texture));
        gl.use_program(Some(crystal.id));
        gl.uniform_1_f32(
            crystal.location("backdropMaxLod"),
            from.levels.min(MIP_LEVELS) as f32,
        );
        if lenses {
            self.set_parent_docks(&frame.trays);
        } else {
            gl.uniform_1_i32(crystal.location("parentCount"), 0);
        }
        self.set_projection(crystal);
        self.bind_ink(crystal, lenses && to.buffer == self.retained.buffer);
        let press = if lenses {
            frame.press
        } else {
            Press::default()
        };
        let shadow = if lenses { 0.132 } else { 0.22 };
        // Live Home draws a single lifted lens. Trays always use resting light.
        let tilt = if lenses {
            shapes.first().map_or([0.0; 2], |lens| lens.tilt)
        } else {
            [0.0; 2]
        };
        gl.uniform_2_f32(crystal.location("lensTilt"), tilt[0], tilt[1]);
        gl.uniform_3_f32(crystal.location("press"), press.x, press.y, press.amount);
        gl.uniform_1_i32(crystal.location("shapeCount"), shapes.len() as i32);
        gl.uniform_2_f32(
            crystal.location("mergeAndShadow"),
            frame.merge as f32,
            shadow,
        );
        gl.uniform_4_f32_slice(crystal.location("bounds[0]"), &vertices);
        gl.uniform_4_f32_slice(crystal.location("contours[0]"), &contours);
        gl.uniform_1_f32_slice(crystal.location("surfaceBezel[0]"), &bezels);
        gl.uniform_2_f32_slice(crystal.location("surfaceAppearance[0]"), &appearance);
        gl.uniform_1_i32(crystal.location("glyphShape"), glyph_shape);
        if glyph_shape >= 0 {
            gl.uniform_1_f32(crystal.location("glyphRange"), glyph_range);
        }
        gl.uniform_4_f32(
            crystal.location("opticalBounds"),
            left as f32,
            bottom as f32,
            right as f32,
            top as f32,
        );
        if supersample {
            self.draw_glass_tiles(to, &regions[..shapes.len()], scissor);
            return Some([left, bottom, right, top]);
        }
        gl.enable(glow::SCISSOR_TEST);
        let [x1, y1, x2, y2] = scissor;
        gl.scissor(x1, y1, x2 - x1, y2 - y1);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
        gl.disable(glow::SCISSOR_TEST);
        Some([left, bottom, right, top])
    }

    // Only the retained trays and clock use the 2160p sample grid. A
    // linear 2:1 blit averages the four RGBA8 samples into one base texel.
    // Subsequent lens draws reuse this image and its filtered mip levels.
    unsafe fn draw_glass_tiles(&self, to: &Target, regions: &[Bounds], clip: Bounds) {
        let gl = &self.gl;
        let grid = self.crystal.location("sampleGrid");
        for &[l, b, r, t] in regions {
            let region = [
                l.max(clip[0]),
                b.max(clip[1]),
                r.min(clip[2]),
                t.min(clip[3]),
            ];
            for [x, y, right, top] in glass_tiles(region, [self.width, self.height]) {
                let w = 2 * (right - x);
                let h = 2 * (top - y);
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.scratch.buffer));
                gl.viewport(0, 0, w, h);
                gl.uniform_3_f32(grid, x as f32, y as f32, 0.5);
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(to.buffer));
                gl.blit_framebuffer(
                    0,
                    0,
                    w,
                    h,
                    x,
                    y,
                    right,
                    top,
                    glow::COLOR_BUFFER_BIT,
                    glow::LINEAR,
                );
            }
        }
        gl.uniform_3_f32(grid, 0.0, 0.0, 0.0);
    }

    fn clock_repair(&self, frame: &Frame) -> Option<Bounds> {
        let minimum_scale = self.pixel_scale_x.min(self.pixel_scale_y);
        if frame.merge != 0.0 || minimum_scale < 0.5 {
            return None;
        }

        let clock = frame.trays.iter().find(|shape| shape.glyph.is_some())?;
        if clock.finish != Some(Finish::Clock)
            || clock.glyph.as_ref()?.range < (0.5 / minimum_scale) as f32
        {
            return None;
        }

        // The field only reads glyph texels in its box. Allow eight stage
        // pixels for the optical shader's local gradients and projected shadow.
        let box_with_margin = |shape: &Shape, margin: f64| {
            let half_width = shape.w * 0.5 + margin;
            let half_height = shape.h * 0.5 + margin;
            [
                shape.x - half_width,
                shape.y - half_height,
                shape.x + half_width,
                shape.y + half_height,
            ]
        };
        let [left, top, right, bottom] = box_with_margin(clock, 8.0);
        for tray in &frame.trays {
            if std::ptr::eq(tray, clock) {
                continue;
            }
            if tray.finish != Some(Finish::Clear)
                || tray.glyph.is_some()
                || tray.angle != 0.0
                || tray.stretch != 0.0
            {
                return None;
            }
            // A clear tray may sample the field along its rear ray. Its two
            // segments are shorter than twice the bezel in total at IOR 1.5.
            let bevel = if tray.bezel > 0.5 { tray.bezel } else { 70.0 };
            let [x1, y1, x2, y2] = box_with_margin(tray, 2.0 * bevel.max(1.0) + 12.0);
            if left < x2 && right > x1 && top < y2 && bottom > y1 {
                return None;
            }
        }
        let glyph = clock.glyph.as_ref()?;
        let [left, top, right, bottom] = clock_damage_bounds(
            [
                clock.x - clock.w * 0.5,
                clock.y - clock.h * 0.5,
                clock.w,
                clock.h,
            ],
            [glyph.width, glyph.height],
            self.clock_dirty?,
        );
        let rect = [
            ((left * self.pixel_scale_x).floor() as i32).clamp(0, self.width),
            (self.height - (bottom * self.pixel_scale_y).ceil() as i32).clamp(0, self.height),
            ((right * self.pixel_scale_x).ceil() as i32).clamp(0, self.width),
            (self.height - (top * self.pixel_scale_y).floor() as i32).clamp(0, self.height),
        ];
        (rect[0] < rect[2] && rect[1] < rect[3]).then_some(rect)
    }

    pub fn draw(&mut self, frame: &Frame, timestamp: f64) -> Result<()> {
        let live = self.live_artwork.is_some();
        let geometry_changed = self.base_merge != Some(frame.merge) || self.trays != frame.trays;
        let clock_changed = self.clock_dirty.is_some();
        let clock_repair = if clock_changed && live && !geometry_changed {
            self.clock_repair(frame)
        } else {
            None
        };
        let geometry_changed = geometry_changed || (clock_changed && clock_repair.is_none());
        let prior_lens = self.last_lens;
        let ink_changed = self.ink_damage != [0; 4];
        if geometry_changed
            || clock_changed
            || !live
            || ink_changed
            || self.live_lenses != frame.lenses
            || self.live_press != frame.press
        {
            unsafe {
                if geometry_changed && !frame.trays.is_empty() {
                    self.blit(
                        &self.source,
                        Some(self.base.buffer),
                        self.width,
                        self.height,
                    );
                    self.draw_optics(&self.source, &self.base, frame, false, None, None);
                    self.build_pyramid(&self.base, None);
                } else if let Some(rect) = clock_repair {
                    self.draw_optics(&self.source, &self.base, frame, false, None, Some(rect));
                    self.build_pyramid(&self.base, Some(rect));
                }
                let backdrop = if frame.trays.is_empty() {
                    &self.source
                } else {
                    &self.base
                };
                let previous = if geometry_changed {
                    self.restore_backdrop(backdrop, None);
                    None
                } else if live {
                    // Scrolling can change what the lens sees even after its
                    // outline has settled. Repair both vacated and new tiles.
                    if ink_changed {
                        self.restore_backdrop(backdrop, Some(self.ink_damage));
                    }
                    if let Some(rect) = clock_repair {
                        self.restore_backdrop(backdrop, Some(rect));
                    }
                    self.last_lens
                } else {
                    if let Some(bounds) = self.last_lens {
                        self.restore_backdrop(backdrop, Some(bounds));
                    }
                    None
                };
                self.last_lens =
                    self.draw_optics(backdrop, &self.retained, frame, true, previous, None);
                let changed = if geometry_changed {
                    [0, 0, self.width, self.height]
                } else {
                    union(
                        clock_repair.unwrap_or([0; 4]),
                        union(
                            prior_lens.unwrap_or([0; 4]),
                            self.last_lens.unwrap_or([0; 4]),
                        ),
                    )
                };
                self.optical_damage = union(self.optical_damage, union(self.ink_damage, changed));
                self.ink_damage = [0; 4];
            }
            if geometry_changed {
                self.base_merge = Some(frame.merge);
                self.trays.clone_from(&frame.trays);
            }
            self.clock_dirty = None;
            if live {
                self.live_lenses.clone_from(&frame.lenses);
                self.live_press = frame.press;
            }
        }
        let validation_due = self
            .last_validation
            .is_none_or(|last| timestamp < last || timestamp - last >= 500.0);
        if frame.validate || validation_due || geometry_changed || clock_changed {
            check(&self.gl, "Crystal frame")?;
            self.last_validation = Some(timestamp);
        }
        Ok(())
    }

    unsafe fn blit(&self, from: &Target, to: Option<NativeFramebuffer>, width: i32, height: i32) {
        self.gl
            .bind_framebuffer(glow::READ_FRAMEBUFFER, Some(from.buffer));
        self.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, to);
        self.gl.blit_framebuffer(
            0,
            0,
            self.width,
            self.height,
            0,
            0,
            width,
            height,
            glow::COLOR_BUFFER_BIT,
            glow::NEAREST,
        );
    }

    fn update_foreground(&mut self, frame_index: usize, fixture: &Fixture) -> usize {
        let Some((overlay, deltas)) = self
            .overlay
            .as_mut()
            .zip(fixture.foreground_deltas.as_ref())
        else {
            return 0;
        };
        let gl = &self.gl;
        let mut bytes = 0;
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(overlay.texture));
            if frame_index + 1 < overlay.next_frame {
                let initial = fixture.foreground.as_deref().expect("validated foreground");
                gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    0,
                    0,
                    self.width,
                    self.height,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(initial)),
                );
                overlay.next_frame = 0;
                bytes += initial.len();
            }
            // Store rows top-down and flip the sampler in the overlay shader.
            // This preserves patch coordinates and avoids reverse-copying each update.
            for frame in &fixture.scene.frames[overlay.next_frame..frame_index + 1] {
                for patch in &frame.foreground_patches {
                    let length = patch.byte_len();
                    gl.tex_sub_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        patch.x,
                        patch.y,
                        patch.width,
                        patch.height,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelUnpackData::Slice(Some(
                            &deltas[patch.offset..patch.offset + length],
                        )),
                    );
                    bytes += length;
                }
            }
            overlay.next_frame = frame_index + 1;
        }
        bytes
    }

    pub fn present(
        &mut self,
        width: u32,
        height: u32,
        frame_index: usize,
        fixture: &Fixture,
    ) -> Result<Presentation> {
        if frame_index >= fixture.scene.frames.len() {
            return Err(format!("presentation frame {frame_index} is outside the fixture").into());
        }
        let (width, height) = (width as i32, height as i32);
        let started = Instant::now();
        let foreground_upload_bytes = self.update_foreground(frame_index, fixture);
        let uploaded = Instant::now();
        let gl = &self.gl;
        if let Some((overlay, _)) = self
            .overlay
            .as_ref()
            .zip(fixture.foreground_deltas.as_ref())
        {
            if (width, height) != (self.width, self.height) {
                return Err("animated presentation requires the fixture pixel size".into());
            }
            unsafe {
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                gl.viewport(0, 0, width, height);
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(overlay.texture));
                gl.active_texture(glow::TEXTURE3);
                gl.bind_texture(glow::TEXTURE_2D, Some(self.retained.texture));
                gl.use_program(Some(overlay.program.id));
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
            }
            return Ok(Presentation {
                foreground_upload_ms: crate::milliseconds(uploaded.duration_since(started)),
                backdrop_copy_ms: 0.0,
                foreground_draw_ms: 0.0,
                foreground_upload_bytes,
                composite_repair_pixels: None,
                dirty_bounds_gl: None,
                screen_blit_ms: None,
                fused_composite_ms: Some(crate::milliseconds(uploaded.elapsed())),
            });
        }
        unsafe { self.blit(&self.retained, None, width, height) };
        let backdrop = Instant::now();
        if let Some(overlay) = &self.overlay {
            if let Some([left, top, right, bottom]) = overlay.bounds {
                let scissored = width == self.width && height == self.height;
                unsafe {
                    if scissored {
                        gl.enable(glow::SCISSOR_TEST);
                        gl.scissor(left, height - bottom, right - left, bottom - top);
                    }
                    gl.viewport(0, 0, width, height);
                    gl.active_texture(glow::TEXTURE0);
                    gl.bind_texture(glow::TEXTURE_2D, Some(overlay.texture));
                    gl.use_program(Some(overlay.program.id));
                    gl.uniform_2_f32(
                        overlay.program.location("size"),
                        width as f32,
                        height as f32,
                    );
                    gl.enable(glow::BLEND);
                    gl.blend_func_separate(
                        if overlay.premultiplied {
                            glow::ONE
                        } else {
                            glow::SRC_ALPHA
                        },
                        glow::ONE_MINUS_SRC_ALPHA,
                        glow::ONE,
                        glow::ONE_MINUS_SRC_ALPHA,
                    );
                    gl.draw_arrays(glow::TRIANGLES, 0, 3);
                    gl.disable(glow::BLEND);
                    if scissored {
                        gl.disable(glow::SCISSOR_TEST);
                    }
                }
            }
        }
        Ok(Presentation {
            foreground_upload_ms: crate::milliseconds(uploaded.duration_since(started)),
            backdrop_copy_ms: crate::milliseconds(backdrop.duration_since(uploaded)),
            foreground_draw_ms: crate::milliseconds(backdrop.elapsed()),
            foreground_upload_bytes,
            composite_repair_pixels: None,
            dirty_bounds_gl: None,
            screen_blit_ms: None,
            fused_composite_ms: None,
        })
    }

    pub fn set_live_artwork(
        &mut self,
        width: u32,
        height: u32,
        premultiplied_rgba: &[u8],
    ) -> Result<()> {
        if self.live_artwork.is_some() {
            return Err("live artwork is already loaded".into());
        }
        let size = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4));
        if width == 0 || height == 0 || size != Some(premultiplied_rgba.len()) {
            return Err("live artwork needs a nonempty RGBA8 atlas".into());
        }
        let gl = &self.gl;
        unsafe {
            let max_size = gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) as u32;
            if width > max_size || height > max_size {
                return Err("live artwork exceeds the GL texture size".into());
            }
            let program = Program::link(
                gl,
                ARTWORK_VERTEX,
                ARTWORK_FRAGMENT,
                &["artwork", "size", "atlasSize", "wallpaperLight", "viewRect"],
            )?;
            gl.use_program(Some(program.id));
            gl.uniform_1_i32(program.location("artwork"), 0);
            gl.uniform_2_f32(
                program.location("size"),
                self.width as f32,
                self.height as f32,
            );
            gl.uniform_2_f32(program.location("atlasSize"), width as f32, height as f32);

            let texture = gl.create_texture()?;
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            configure_texture(gl, 0);
            gl.tex_storage_2d(
                glow::TEXTURE_2D,
                1,
                glow::RGBA8,
                width as i32,
                height as i32,
            );
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                width as i32,
                height as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(premultiplied_rgba)),
            );
            let vertex_array = gl.create_vertex_array()?;
            let instances = gl.create_buffer()?;
            gl.bind_vertex_array(Some(vertex_array));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(instances));
            let float_size = std::mem::size_of::<f32>() as i32;
            for (index, components) in [4, 4, 4, 4, 3].into_iter().enumerate() {
                gl.vertex_attrib_pointer_f32(
                    index as u32,
                    components,
                    glow::FLOAT,
                    false,
                    SPRITE_FLOATS as i32 * float_size,
                    index as i32 * 4 * float_size,
                );
                gl.enable_vertex_attrib_array(index as u32);
                gl.vertex_attrib_divisor(index as u32, 1);
            }
            gl.bind_vertex_array(None);
            check(gl, "live Crystal artwork setup")?;
            self.live_artwork = Some(LiveArtwork {
                program,
                texture,
                vertex_array,
                instances,
                width,
                height,
                instance_data: Vec::new(),
                // Level zero retains the premultiplied glyph edges. Only RGB
                // is used in the coarser levels that illuminate the tray.
                plane: Target::new(
                    gl,
                    self.width,
                    self.height,
                    INK_MIP_LEVELS.min(self.width.max(self.height).ilog2() as i32),
                )?,
                detail: Target::new(gl, DETAIL_TEXELS[0], DETAIL_TEXELS[1], 0)?,
                detail_origin: None,
                previous: Vec::new(),
            });
            // The first live draw rebuilds any retained scene from another path.
            self.base_merge = None;
        }
        Ok(())
    }

    pub fn update_artwork_strip(
        &mut self,
        row: u32,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<()> {
        let artwork = self.live_artwork.as_mut().ok_or("live artwork missing")?;
        if width > artwork.width
            || row
                .checked_add(height)
                .is_none_or(|end| end > artwork.height)
            || rgba.len() != (width * height * 4) as usize
        {
            return Err("invalid artwork strip".into());
        }
        let gl = &self.gl;
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(artwork.texture));
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                row as i32,
                width as i32,
                height as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(rgba)),
            );
        }
        // Identical sprite geometry can now point at different text.
        // Leave the previous bounds in the damage calculation.
        for sprite in artwork
            .previous
            .iter_mut()
            .filter(|s| s.source[1] < row + height && s.source[1] + s.source[3] > row)
        {
            sprite.source[2] = 0;
        }
        check(gl, "live artwork update")
    }

    /// The caller orders tiles as in the original stacking order. Artwork in
    /// separate sprites must have disjoint nontransparent footprints.
    pub fn present_live(
        &mut self,
        width: u32,
        height: u32,
        sprites: &[LiveSprite],
        frame: &Frame,
    ) -> Result<Presentation> {
        if width != self.width as u32 || height != self.height as u32 {
            return Err("live artwork requires a one-to-one viewport".into());
        }
        let started = Instant::now();
        let artwork = self
            .live_artwork
            .as_mut()
            .ok_or("live artwork was not loaded")?;
        let repair = if self.base_merge.is_none() {
            // A new photo changes the light on otherwise identical artwork.
            [0, 0, self.width, self.height]
        } else {
            ink_damage(&artwork.previous, sprites, [0, 0, self.width, self.height])
        };
        let [left, bottom, right, top] = repair;
        let repair_pixels = (right - left).max(0) * (top - bottom).max(0);
        let scale = detail_scale(self.pixel_scale_x, self.pixel_scale_y);
        let origin = frame.lenses.first().map(|lens| {
            detail_origin(
                lens.x * self.pixel_scale_x,
                lens.y * self.pixel_scale_y,
                scale,
            )
        });
        let refresh = origin.filter(|_| repair_pixels != 0 || origin != artwork.detail_origin);
        artwork.instance_data.clear();
        for sprite in sprites {
            let [x, y, atlas_w, atlas_h] = sprite.source;
            let outside = |x: u32, y: u32| {
                x.checked_add(atlas_w)
                    .is_none_or(|right| right > artwork.width)
                    || y.checked_add(atlas_h)
                        .is_none_or(|bottom| bottom > artwork.height)
            };
            if atlas_w == 0
                || atlas_h == 0
                || outside(x, y)
                || sprite
                    .blend
                    .is_some_and(|([u, v], weight)| outside(u, v) || !(0.0..=1.0).contains(&weight))
                || !sprite
                    .destination
                    .into_iter()
                    .chain(sprite.clip)
                    .chain(sprite.light)
                    .all(f32::is_finite)
                || sprite.destination[2] <= 0.0
                || sprite.destination[3] <= 0.0
                || sprite.clip[0] >= sprite.clip[2]
                || sprite.clip[1] >= sprite.clip[3]
                || !sprite.radius.is_finite()
                || sprite.radius < 0.0
            {
                return Err(
                    "live artwork sprite lies outside its atlas or has invalid geometry".into(),
                );
            }
            // The detail window can move onto a previously untouched
            // neighbour. Submit all visible quads and let each view clip.
            if repair_pixels == 0 && refresh.is_none() {
                continue;
            }
            artwork
                .instance_data
                .extend(sprite.source.map(|value| value as f32));
            artwork.instance_data.extend(sprite.destination);
            artwork.instance_data.extend(sprite.clip);
            artwork.instance_data.push(sprite.radius);
            artwork.instance_data.extend(sprite.light);
            let ([u, v], weight) = sprite.blend.unwrap_or(([x, y], 0.0));
            artwork
                .instance_data
                .extend([u as f32 - x as f32, v as f32 - y as f32, weight]);
        }
        let gl = &self.gl;
        let uploaded_bytes = std::mem::size_of_val(artwork.instance_data.as_slice());
        if uploaded_bytes != 0 {
            // GL copies the contiguous native floats when the call returns.
            let data = unsafe {
                std::slice::from_raw_parts(
                    artwork.instance_data.as_ptr().cast::<u8>(),
                    uploaded_bytes,
                )
            };
            unsafe {
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(artwork.instances));
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, data, glow::STREAM_DRAW);
            }
        }
        let uploaded = Instant::now();
        if repair_pixels != 0 {
            unsafe {
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(artwork.plane.buffer));
                gl.enable(glow::SCISSOR_TEST);
                gl.scissor(left, bottom, right - left, top - bottom);
                gl.clear_color(0.0, 0.0, 0.0, 0.0);
                gl.clear(glow::COLOR_BUFFER_BIT);
                gl.disable(glow::SCISSOR_TEST);
            }
        }
        let backdrop = Instant::now();
        if repair_pixels != 0 || refresh.is_some() {
            let instances = i32::try_from(artwork.instance_data.len() / SPRITE_FLOATS)?;
            unsafe {
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(artwork.texture));
                gl.use_program(Some(artwork.program.id));
                gl.uniform_4_f32_slice(
                    artwork.program.location("wallpaperLight"),
                    &self.wallpaper_light,
                );
                gl.bind_vertex_array(Some(artwork.vertex_array));
                let view = artwork.program.location("viewRect");
                if repair_pixels != 0 {
                    gl.viewport(0, 0, self.width, self.height);
                    gl.uniform_4_f32(view, 0.0, 0.0, self.width as f32, self.height as f32);
                    gl.enable(glow::SCISSOR_TEST);
                    gl.scissor(left, bottom, right - left, top - bottom);
                    gl.draw_arrays_instanced(glow::TRIANGLES, 0, 6, instances);
                    gl.disable(glow::SCISSOR_TEST);
                }
                if let Some([x, y]) = refresh {
                    gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(artwork.detail.buffer));
                    gl.viewport(0, 0, DETAIL_TEXELS[0], DETAIL_TEXELS[1]);
                    gl.clear_color(0.0, 0.0, 0.0, 0.0);
                    gl.clear(glow::COLOR_BUFFER_BIT);
                    gl.uniform_4_f32(
                        view,
                        x as f32,
                        y as f32,
                        (DETAIL_TEXELS[0] / scale) as f32,
                        (DETAIL_TEXELS[1] / scale) as f32,
                    );
                    gl.draw_arrays_instanced(glow::TRIANGLES, 0, 6, instances);
                }
                gl.bind_vertex_array(None);
            }
        }
        let painted = Instant::now();
        artwork.detail_origin = origin;
        artwork.previous.clear();
        artwork.previous.extend_from_slice(sprites);
        self.ink_damage = repair;
        if repair_pixels != 0 {
            // Sampling from the coarse ink levels is limited to the lens
            // and its shadow. Both are already covered by optical damage.
            if let Some(artwork) = &self.live_artwork {
                unsafe { self.build_pyramid(&artwork.plane, Some(repair)) };
            }
        }
        self.draw(frame, frame.time)?;
        let damage = std::mem::take(&mut self.optical_damage);
        let screen = Instant::now();
        // The TV may discard the entire swap buffer even when EGL reports a positive age.
        unsafe { self.blit(&self.retained, None, self.width, self.height) };
        Ok(Presentation {
            foreground_upload_ms: crate::milliseconds(uploaded.duration_since(started)),
            backdrop_copy_ms: crate::milliseconds(backdrop.duration_since(uploaded)),
            foreground_draw_ms: crate::milliseconds(painted.duration_since(backdrop)),
            foreground_upload_bytes: uploaded_bytes,
            composite_repair_pixels: Some((damage[2] - damage[0]) * (damage[3] - damage[1])),
            dirty_bounds_gl: Some(damage),
            screen_blit_ms: Some(crate::milliseconds(screen.elapsed())),
            fused_composite_ms: Some(crate::milliseconds(screen.duration_since(painted))),
        })
    }

    pub fn finish_warmup(&self) -> Result<()> {
        // Drain the invisible first-use work before restoring and presenting pose zero.
        unsafe { self.gl.finish() };
        check(&self.gl, "Crystal back-buffer warm-up")
    }

    // A matched, ink-free control for the diagnostic replay only. Never
    // disturb the retained presentation or allocate this target on the TV
    // during normal use.
    pub fn optical_pixels(&mut self, frame: &Frame) -> Result<Vec<u8>> {
        let from = if frame.trays.is_empty() {
            &self.source
        } else {
            &self.base
        };
        unsafe {
            if self.optics_capture.is_none() {
                self.optics_capture = Some(Target::new(&self.gl, self.width, self.height, 0)?);
            }
            let target = self.optics_capture.as_ref().unwrap();
            self.blit(from, Some(target.buffer), self.width, self.height);
            self.draw_optics(from, target, frame, true, None, None);
            self.read_pixels(Some(target.buffer), self.width, self.height)
        }
    }

    pub fn pixels(&self) -> Result<Vec<u8>> {
        self.read_pixels(Some(self.retained.buffer), self.width, self.height)
    }

    pub fn composite_pixels(&self, width: u32, height: u32) -> Result<Vec<u8>> {
        self.read_pixels(None, width as i32, height as i32)
    }

    fn read_pixels(
        &self,
        framebuffer: Option<NativeFramebuffer>,
        width: i32,
        height: i32,
    ) -> Result<Vec<u8>> {
        let mut pixels = vec![0; (width * height * 4) as usize];
        unsafe {
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, framebuffer);
            self.gl.read_pixels(
                0,
                0,
                width,
                height,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
        }
        check(&self.gl, "Crystal pixel read")?;
        Ok(flip_rows(&pixels, (width * 4) as usize))
    }
}

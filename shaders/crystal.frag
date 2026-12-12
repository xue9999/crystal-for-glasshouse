#version 300 es
// Crystal optics adapted from The Best Liquid Glass 1.2.0 (MIT).
// See LICENSE.the-best-liquid-glass and DESIGN.md for source and changes.
precision highp float;
precision highp int;
out vec4 color;
uniform sampler2D backdrop;
uniform sampler2D sourceBackdrop;
uniform float backdropMaxLod;
uniform int parentCount;
uniform vec4 parentBounds[8];
uniform vec3 parentBevels[8]; // radius, corner exponent, bevel width
uniform sampler2D glyphField;
uniform int glyphShape;
uniform float glyphRange;
uniform vec2 stageSize, pixelScale, light;
uniform vec3 press;
uniform vec4 opticalBounds; // inclusive lower and exclusive upper framebuffer bounds
uniform int shapeCount;
uniform vec4 bounds[8];  // center and half-size in stage coordinates
uniform vec4 contours[8]; // radius, stretch angle, stretch amount, group
uniform vec2 mergeAndShadow; // smooth union radius, projected shadow strength
uniform float surfaceBezel[8];
uniform vec2 surfaceAppearance[8]; // material finish and corner exponent
uniform vec4 spectrum[16];
uniform vec4 spectrumHome[9];
const float CRYSTAL_BEVEL = 70.0;
const float CRYSTAL_THICKNESS = 90.0;

vec2 uv(vec2 p) { return vec2(p.x / stageSize.x, 1.0 - p.y / stageSize.y); }
vec3 scene(vec2 p) { return textureLod(backdrop, uv(p), 0.0).rgb; }
vec3 linearLight(vec3 c) {
  return mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)), step(vec3(0.04045), c));
}
vec3 displayLight(vec3 c) {
  c = max(c, 0.0);
  return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, step(vec3(0.0031308), c));
}
float lum(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }
vec3 toOKLab(vec3 c) {
  vec3 lms = mat3(0.4122214708, 0.2119034982, 0.0883024619,
                  0.5363325363, 0.6806995451, 0.2817188376,
                  0.0514459929, 0.1073969566, 0.6299787005) * c;
  return mat3(0.2104542553, 1.9779984951, 0.0259040371,
              0.7936177850, -2.4285922050, 0.7827717662,
             -0.0040720468, 0.4505937099, -0.8086757660) * pow(max(lms, 0.0), vec3(1.0 / 3.0));
}
vec3 fromOKLab(vec3 lab) {
  vec3 v = mat3(1.0, 1.0, 1.0, 0.3963377774, -0.1055613458, -0.0894841775,
                0.2158037573, -0.0638541728, -1.2914855480) * lab;
  return mat3(4.0767416621, -1.2684380046, -0.0041960863,
             -3.3077115913, 2.6097574011, -0.7034186147,
              0.2309699292, -0.3413193965, 1.7076147010) * (v * v * v);
}

#ifdef NATIVE_HOME
// Lower-left output pixel and sample pitch for the retained glass pass.
uniform vec3 sampleGrid;
uniform sampler2D inkPlane;
uniform bool hasInk;
uniform float lipOffsets[9];
uniform sampler2D inkDetail;
uniform vec3 detailView; // top-left in screen pixels and resolution scale
// Resolve the glass from a 2x window of the original atlas. Rays beyond
// its guard (e.g. a second lens) still have the complete retained plane.
vec4 refractedInk(vec2 p) {
  vec2 size = vec2(textureSize(inkDetail, 0));
  vec2 pixel = (p * pixelScale - detailView.xy) * detailView.z;
  if (any(lessThan(pixel, vec2(1.0))) || any(greaterThan(pixel, size - 1.0)))
    return textureLod(inkPlane, uv(p), 0.0);
  vec2 at = vec2(pixel.x, size.y - pixel.y) / size;
  // Recover the edge definition lost to the two bilinear lookups.
  // Limit ringing on the thin, translucent strokes of status text.
  vec2 e = vec2(1.65 / size.x, 0.0), v = vec2(0.0, 1.65 / size.y);
  vec4 ink = textureLod(inkDetail, at, 0.0);
  vec4 mean = 0.25 * (textureLod(inkDetail, at + e, 0.0) + textureLod(inkDetail, at - e, 0.0)
                    + textureLod(inkDetail, at + v, 0.0) + textureLod(inkDetail, at - v, 0.0));
  vec4 edge = clamp(ink - mean, -0.22, 0.22);
  // Sharpen opaque lettering only. On the curved silhouette integrate
  // the neighbours in premultiplied colour instead of boosting the step.
  float interior = smoothstep(0.78, 0.99, min(ink.a, mean.a));
  vec4 sharp = ink + edge * mix(-0.25, 0.72, interior);
  float a = clamp(sharp.a, 0.0, 1.0);
  return vec4(clamp(sharp.rgb, 0.0, a), a);
}
// Two-point Gauss quadrature over a display pixel, centred at zero.
// Project the four subpixels onto the artwork before resolving the
// sharpened, premultiplied colour. The photo keeps its own ray path.
const float GAUSS_OFFSET = 0.28867513; // 1 / (2 * sqrt(3))
vec4 faceInk(vec2 p, mat2 footprint) {
  vec2 a = GAUSS_OFFSET * (footprint[0] + footprint[1]);
  vec2 b = GAUSS_OFFSET * (footprint[0] - footprint[1]);
  return 0.25 * (refractedInk(p - a) + refractedInk(p + a)
               + refractedInk(p - b) + refractedInk(p + b));
}
// Project one display pixel through the contracting edge of the lens.
// A footprint can span over eight detail texels on a horizontal crossing.
// Integrate the long axis in premultiplied colour. Red and blue each
// shift by at most 1/7 pixel, including their own coverage of the photo.
vec3 rolledInk(vec2 p, vec2 span, vec3 base) {
  vec2 size = vec2(textureSize(inkDetail, 0));
  vec2 pixel = (p * pixelScale - detailView.xy) * detailView.z;
  vec2 stride = span * pixelScale * (detailView.z / 7.0);
  vec2 guard = abs(stride) * 4.0 + 0.5;
  if (any(lessThan(pixel, guard)) || any(greaterThan(pixel, size - guard))) {
    vec4 ink = textureLod(inkPlane, uv(p), 0.0);
    return ink.rgb + base * (1.0 - ink.a);
  }
  vec2 at = vec2(pixel.x, size.y - pixel.y) / size;
  vec2 stepUV = stride * vec2(1.0, -1.0) / size;
  vec4 sum = vec4(0.0);
  for (int i = -2; i <= 2; i++)
    sum += textureLod(inkDetail, at + float(i) * stepUV, 0.0);
  vec4 inner = textureLod(inkDetail, at - 3.0 * stepUV, 0.0);
  vec4 outer = textureLod(inkDetail, at + 3.0 * stepUV, 0.0);
  vec4 red = textureLod(inkDetail, at + 4.0 * stepUV, 0.0);
  vec4 blue = textureLod(inkDetail, at - 4.0 * stepUV, 0.0);
  vec3 coverage = sum.aaa + vec3(outer.a + red.a, inner.a + outer.a, inner.a + blue.a);
  vec3 ink = sum.rgb + vec3(outer.r + red.r, inner.g + outer.g, inner.b + blue.b);
  return (ink + base * (7.0 - coverage)) / 7.0;
}
vec3 artworkAt(vec2 p, vec3 base) {
  vec4 ink = textureLod(inkPlane, uv(p), 0.0);
  return ink.rgb + base * (1.0 - ink.a);
}

const float HOME_POWER = 2.48;
// The artwork plane keeps its original half-height at 1.07x focus.
// Its magnification stays independent of the outer glass diameter.
const float INK_RADIUS = 0.5 * 136.0 * 1.07;
uniform vec2 lensTilt; // signed motion in screen coordinates
uniform vec4 wallpaperLight; // normalized position, area luminance, peak luminance
float nativeKey(vec2 p) {
  vec2 separation = (p / stageSize - wallpaperLight.xy) / vec2(0.21, 0.28);
  float strength = smoothstep(0.002, 0.014, wallpaperLight.z);
  return strength * exp(-0.88 * dot(separation, separation));
}
vec2 nativeAzimuth(vec2 p, vec2 fallback) {
  vec2 delta = wallpaperLight.xy * stageSize - p;
  vec2 direction = delta / max(1.0, length(delta));
  float strength = smoothstep(0.002, 0.014, wallpaperLight.z);
  return mix(fallback, direction, 0.85 * strength);
}
float nativeDielectric(float cosIn, float cosOut, float fromIOR, float toIOR) {
  float s0 = fromIOR * cosIn, s1 = toIOR * cosOut;
  float p0 = toIOR * cosIn, p1 = fromIOR * cosOut;
  float s = (s0 - s1) / max(s0 + s1, 0.0001);
  float p = (p0 - p1) / max(p0 + p1, 0.0001);
  return 0.5 * (s * s + p * p);
}
float nativeEmitter(vec2 p, float height, vec3 ray, float sharpness) {
  // Project a finite light in front of the glass onto the
  // brightest coherent patch in the wallpaper.
  vec2 offset = wallpaperLight.xy * stageSize - p;
  float depth = 0.11 * stageSize.y - height;
  vec3 toSource = vec3(offset, max(depth, 1.0));
  float miss = 1.0 - clamp(dot(ray, normalize(toSource)), 0.0, 1.0);
  float range = stageSize.y * 0.22;
  float falloff = 1.0 / (1.0 + dot(toSource, toSource) / (range * range));
  float source = min(1.7, 67.0 * wallpaperLight.z + 8.0 * wallpaperLight.w);
  // Two angular widths approximate the bright core and larger luminous area.
  return source * falloff * (0.78 * exp2(-sharpness * miss) + 0.22 * exp2(-0.25 * sharpness * miss));
}
vec3 nativeAmbient(vec2 p) {
  vec3 local = linearLight(textureLod(sourceBackdrop, uv(p), 5.5).rgb);
  vec3 above = linearLight(textureLod(sourceBackdrop, uv(p - vec2(0.0, 100.0)), 6.0).rgb);
  vec3 source = linearLight(textureLod(sourceBackdrop, vec2(wallpaperLight.x, 1.0 - wallpaperLight.y), 5.0).rgb);
  return 0.64 * local + 0.28 * above + (0.08 + 0.26 * nativeKey(p)) * source;
}
vec3 nativeTint(vec3 ambient) {
  // Normalize the illuminant before boosting chroma so tint and energy stay independent.
  vec3 hue = toOKLab(ambient / max(lum(ambient), 0.002));
  vec2 chroma = clamp(1.25 * hue.yz, vec2(-0.15), vec2(0.15));
  vec3 sceneTint = clamp(fromOKLab(vec3(0.89, chroma)), 0.0, 1.0);
  return mix(vec3(1.0), sceneTint, 0.72);
}
// Treat the photograph as a finite environment in front of the glass.
// Fold the horizon back into the image so bright windows continue past
// the edge of the screen without stretching into long solid streaks.
vec3 roomLight(vec2 p, vec3 ray, float roughness) {
  vec2 projected = 0.5 + 0.80 * (p / stageSize - 0.5);
  projected += vec2(0.44, 0.68) * ray.xy / (1.0 + 0.52 * abs(ray.z));
  vec2 at = 1.0 - abs(1.0 - mod(projected, 2.0));
  return linearLight(textureLod(sourceBackdrop, vec2(at.x, 1.0 - at.y), roughness).rgb);
}

// Keep the clock transparent over a lamp. Each round stroke reflects
// the same room and softbox as the lens, including the sides in shade.
vec3 nativeClock(vec3 transmitted, vec3 local, vec2 p, vec2 edge, vec2 azimuth,
                 float t, float depth, float bevel, vec3 normal) {
  vec3 ambient = nativeAmbient(p);
  vec3 tint = mix(nativeTint(ambient), vec3(1.0), 0.60);
  float daylight = smoothstep(0.055, 0.44, lum(local));
  float facing = dot(edge, azimuth);
  float nearLobe = pow(max(facing, 0.0), 3.0);
  float farLobe = pow(max(-facing, 0.0), 3.0);
  vec3 ray = reflect(vec3(0.0, 0.0, -1.0), normal);
  vec3 room = roomLight(p, ray, 5.85);
  vec3 nearby = linearLight(textureLod(sourceBackdrop, uv(p + edge * bevel * (2.4 - t)), 1.8).rgb);
  float rim = 1.0 - smoothstep(0.23, 1.61, depth);
  float roll = 1.0 - smoothstep(0.0, 0.86, t);
  float glint = exp(-1.75 * (depth - 1.45) * (depth - 1.45));
  float shine = nearLobe + 0.47 * farLobe;
  float studio = pow(abs(dot(edge, vec2(-0.56, -0.83))), 6.0);
  vec3 reflected = 0.48 * room + 0.40 * nearby + 0.12 * ambient;
  vec3 glass = mix(max(transmitted, 0.0), reflected, 0.019 + 0.28 * roll);
  glass *= 1.0 - (0.16 + 0.40 * daylight) * roll;
  glass += tint * ((0.006 + 0.019 * roll) * (1.0 - daylight)
       + roll * roll * (0.23 * shine + 0.14 * studio));
  glass *= 1.0 - rim * (0.20 + 0.57 * daylight) * (1.0 - 0.83 * nearLobe);
  float light = rim * (0.075 + 0.62 * nearLobe + 0.33 * studio)
              + glint * (0.028 + 0.41 * farLobe);
  return mix(glass, tint, min(1.0, light));
}

// The large source belongs to the room. A smaller softbox above the
// viewer leaves a short catchlight even in very dark photographs.
vec3 polish(vec3 glass, vec3 tint, vec3 observed, vec2 radial,
            vec2 n, vec2 axis, float depth, float t, bool raised, float key) {
  vec2 tilt = raised ? lensTilt : vec2(0.0);
  vec2 incident = axis - 0.42 * radial + 0.57 * tilt;
  float side = dot(n, incident / max(length(incident), 0.25));
  float nearLobe = pow(max(side, 0.0), 8.0);
  float farLobe = pow(max(-side, 0.0), 7.0);
  vec2 studio = normalize(vec2(-0.56, -0.83) - 0.24 * radial + 0.38 * tilt);
  float softbox = dot(n, studio);
  float studioLight = pow(abs(softbox), 12.0) * (softbox > 0.0 ? 1.0 : 0.68);
  // Only part of the overhead strip is visible at a given angle.
  float along = dot(vec2(n.y, -n.x), radial + 0.44 * tilt);
  float strip = pow(abs(n.y), 6.0) * exp(-4.6 * (along - 0.42) * (along - 0.42));
  studioLight = min(1.0, studioLight + 0.50 * strip);
  float power = raised ? 1.16 : 0.49;
  float energy = smoothstep(0.01, 0.52, lum(observed)) * (1.0 - smoothstep(0.29, 0.69, lum(glass)));
  float source = (nearLobe + 0.62 * farLobe) * (0.37 + 0.51 * key + 0.47 * energy);
  float beam = min(1.0, source + 0.83 * studioLight + 0.29 * energy);
  float strength = power * (0.055 + 0.94 * beam);
  float rim = 1.0 - smoothstep(raised ? 0.34 : 0.12, raised ? 2.10 : 1.23, depth);
  float roll = 1.0 - smoothstep(0.0, 0.85, t);
  float bright = smoothstep(0.08, 0.67, lum(glass));
  float shade = (0.15 + (raised ? 0.43 : 0.19) * bright) * (1.0 - 0.94 * beam);
  glass *= 1.0 - rim * shade;
  vec3 specular = mix(tint, vec3(1.0), 0.40 + 0.51 * studioLight);
  float glint = (depth - (2.3 + 1.9 * (1.0 - abs(side)))) / 1.05;
  float second = (0.18 * farLobe + 0.12 * studioLight) * exp(-glint * glint);
  // A broader reflection rolls across the shoulder behind the thin rim.
  float shoulder = exp(-0.15 * (depth - 4.2) * (depth - 4.2));
  float pool = roll * roll * (0.004 + 0.12 * strength + 0.12 * shoulder * studioLight) * (1.0 - 0.80 * bright);
  glass += specular * (power * pool + (raised ? second : 0.0));
  return mix(glass, specular, min(1.0, rim * strength * (0.94 + 0.06 * press.z)));
}
#endif
float roundedBox(vec2 p, vec2 halfSize, float r, float exponent) {
  vec2 q = abs(p) - halfSize + r;
  vec2 positive = max(q, 0.0);
  float outside = length(positive);
  // Use the superellipse only in the corner quadrant. Its curvature joins
  // the straight edges continuously for exponents above two.
  if (exponent > 2.0 && all(greaterThan(positive, vec2(0.0)))) {
    vec2 powers = pow(positive, vec2(exponent));
    float radius = pow(powers.x + powers.y, 1.0 / exponent);
    // Convert the superellipse level set to local metric distance so the bezel width stays even.
    float gradientLength = length(pow(positive / radius, vec2(exponent - 1.0)));
    return (radius - r) / gradientLength;
  }
  return outside + min(max(q.x, q.y), 0.0) - r;
}
vec2 parentDock(vec2 p) {
  vec2 nearest = vec2(1e5, 0.0);
  for (int i = 0; i < 8; i++) {
    if (i >= parentCount) break;
    vec4 box = parentBounds[i];
    vec3 profile = parentBevels[i];
    vec2 q = p - box.xy;
    if (max(abs(q.x) - box.z, abs(q.y) - box.w) > 8.0) continue;
#ifdef NATIVE_HOME
    profile.y = HOME_POWER;
#endif
    float d = roundedBox(q, box.zw, profile.x, profile.y);
    if (d < nearest.x) nearest = vec2(d, profile.z);
  }
  return nearest;
}
float lowerBevelCoverage(vec2 dock) {
  return smoothstep(-dock.y - 7.0, -dock.y, dock.x) * (1.0 - smoothstep(0.0, 7.0, dock.x));
}
float nestedBackdropCoverage(vec2 p, vec2 intercept, vec2 reflectedAt, float t) {
  if (parentCount == 0 || t >= 1.0) return 0.0;
  float overlap = max(lowerBevelCoverage(parentDock(intercept)), lowerBevelCoverage(parentDock(p)));
  overlap = max(overlap, lowerBevelCoverage(parentDock(reflectedAt)));
  return overlap * (1.0 - smoothstep(0.45, 0.94, t));
}
float distanceToShape(vec2 p, int i) {
  vec2 q = p - bounds[i].xy;
  if (i == glyphShape) {
    vec2 outside = max(abs(q) - bounds[i].zw, 0.0);
    if (outside.x > 0.0 || outside.y > 0.0) return glyphRange + length(outside);
    vec2 coordinate = q / (2.0 * bounds[i].zw) + 0.5;
    return (textureLod(glyphField, coordinate, 0.0).r * 255.0 - 128.0) * glyphRange / 127.0;
  }
  vec4 c = contours[i];
  vec2 along = vec2(cos(c.y), sin(c.y)), across = vec2(-along.y, along.x);
  float stretch = 1.0 + c.z, shrink = inversesqrt(stretch);
  q = along * dot(q, along) / stretch + across * dot(q, across) / shrink;
  float power = surfaceAppearance[i].y;
#ifdef NATIVE_HOME
  // Measure the circle after undoing the spring deformation. The trays
  // keep their superellipse and the dome returns to a true circle at rest.
  if (surfaceAppearance[i].x == 2.0) return (length(q) - bounds[i].z) * shrink;
  if (surfaceAppearance[i].x > 0.5) power = HOME_POWER;
#endif
  return roundedBox(q, bounds[i].zw, c.x, power) * shrink;
}
float smoothUnion(float a, float b, float k) {
  float h = max(k - abs(a - b), 0.0) / max(k, 0.001);
  return min(a, b) - h * h * k * 0.25;
}
float fieldWithNearest(vec2 p, out int nearest) {
  float result = 1e5, groupDistance = 1e5, group = -1.0, best = 1e5;
  nearest = 0;
#ifdef NATIVE_HOME
  if (shapeCount == 1) return distanceToShape(p, 0);
#endif
  for (int i = 0; i < 8; i++) {
    if (i >= shapeCount) break;
    float d = distanceToShape(p, i);
    if (d < best) { best = d; nearest = i; }
    if (contours[i].w == group) {
      groupDistance = smoothUnion(groupDistance, d, mergeAndShadow.x);
    } else {
      result = min(result, groupDistance);
      group = contours[i].w;
      groupDistance = d;
    }
  }
  return min(result, groupDistance);
}
vec2 opticalCenter(vec2 p, int nearest) {
  vec2 center = bounds[nearest].xy;
  if (mergeAndShadow.x <= 0.0 || shapeCount < 2) return center;
  float nearestDistance = distanceToShape(p, nearest);
  float group = contours[nearest].w;
  float falloff = max(mergeAndShadow.x * 0.45, 1.5);
  float total = 1.0;
  for (int i = 0; i < 8; i++) {
    if (i >= shapeCount) break;
    if (i == nearest || contours[i].w != group) continue;
    float weight = exp(-(distanceToShape(p, i) - nearestDistance) / falloff);
    center += bounds[i].xy * weight;
    total += weight;
  }
  return center / total;
}
float field(vec2 p) {
  int nearest;
  return fieldWithNearest(p, nearest);
}
vec4 fieldSamples(vec2 p) {
  vec2 e = vec2(0.5, 0.0);
  return vec4(field(p + e.xy), field(p - e.xy), field(p + e.yx), field(p - e.yx));
}
vec2 outward(vec2 p) {
  vec4 samples = fieldSamples(p);
  vec2 g = samples.xz - samples.yw;
  return g / max(length(g), 0.0001);
}
vec2 clockOutward(vec2 p, int shape) {
  // Span more than one glyph texel to steady the glints on curved counters.
#ifdef NATIVE_HOME
  vec2 e = vec2(1.2, 0.0), wide = e * 2.85;
  vec2 g = 0.56 * vec2(distanceToShape(p + e.xy, shape) - distanceToShape(p - e.xy, shape),
                       distanceToShape(p + e.yx, shape) - distanceToShape(p - e.yx, shape))
         + 0.44 * vec2(distanceToShape(p + wide.xy, shape) - distanceToShape(p - wide.xy, shape),
                       distanceToShape(p + wide.yx, shape) - distanceToShape(p - wide.yx, shape));
  // Opposite gradients cancel across the crest. Normalising a tiny
  // difference here would introduce a sharp seam through the stroke.
  return g / max(length(g), 4.12);
#else
  vec2 e = vec2(1.2, 0.0);
  vec2 g = vec2(distanceToShape(p + e.xy, shape) - distanceToShape(p - e.xy, shape),
                distanceToShape(p + e.yx, shape) - distanceToShape(p - e.yx, shape));
  return g / max(length(g), 0.0001);
#endif
}
float bevelHeight(float t, bool squircle) {
  float u = 1.0 - t, u2 = u * u;
  return squircle ? sqrt(sqrt(1.0 - 0.99 * u2 * u2)) : sqrt(max(1.0 - u2, 0.0));
}
vec2 clockProfile(float t) {
  const float exponent = 2.2;
  float height = pow(1.0 - pow(1.0 - t, exponent), 1.0 / exponent);
  float slope = pow((1.0 - t) / max(height, 0.001), exponent - 1.0);
  // The medial axis has no preferred edge normal. Flatten its crest smoothly.
  float tilt = min(0.94, min(slope, 2.0) * (1.0 - smoothstep(0.72, 1.0, t)));
  return vec2(height, tilt);
}
float clockBand(float t, float lo, float peak, float hi) {
  return smoothstep(lo, peak, t) * (1.0 - smoothstep(peak, hi, t));
}
vec3 clockColor(vec3 transmitted, float t, vec2 dome, vec2 edge, vec2 azimuth, float environment) {
  float daylight = smoothstep(0.10, 0.34, environment);
  float facing = dot(edge * dome.y, azimuth);
  float lit = max(facing, 0.0), unlit = max(-facing, 0.0);
  float nearLobe = pow(lit, 4.0) * clockBand(t, 0.05, 0.17, 0.38);
  float farLobe = pow(unlit, 2.2) * clockBand(t, 0.18, 0.34, 0.58);
  float shadow = unlit * clockBand(t, 0.08, 0.14, 0.30);
  vec3 lab = toOKLab(max(transmitted, 0.0));
  // On black OLED pixels transmission adds no light. Increase the dome's
  // reflected room light there, leaving normal dark wallpapers clear.
  float darkBounce = 0.58 * (1.0 - smoothstep(0.0008, 0.0040, environment)) * smoothstep(0.015, 0.38, t);
  lab.x += dome.x * mix(0.070, 0.030 + 0.013 * dome.y, daylight)
          + dome.x * darkBounce
          + nearLobe * mix(0.36, 0.17, daylight) + farLobe * mix(0.32, 0.15, daylight)
          - 0.11 * daylight * shadow;
  lab.yz *= 1.0 + 0.12 * dome.x * (1.0 - daylight);
  return fromOKLab(lab);
}
float bevelSlope(float t, float height, bool squircle) {
  float ratio = (1.0 - t) / height;
  return squircle ? 0.99 * ratio * ratio * ratio : ratio;
}
float schlick(float angle, float ior) {
  float ratio = (ior - 1.0) / (ior + 1.0), f0 = ratio * ratio;
  return f0 + (1.0 - f0) * pow(1.0 - clamp(angle, 0.0, 1.0), 5.0);
}
vec2 displacement(vec3 ray, float height) { return ray.xy * (height * 1.30 / max(-ray.z, 0.06)); }

// A raised surface has two optical paths. Inside the material the ray
// travels only to its back face. After exiting, the steeper ray crosses
// the air gap. Keep this identical in the footprint and spectral samples.
vec2 transmittedOffset(vec3 ray, float height, float gap, float ior) {
#ifdef NATIVE_HOME
  if (gap > 0.0) {
    vec2 exitXY = ray.xy * ior;
    float exitZ = sqrt(max(1.0 - dot(exitXY, exitXY), 0.050));
    return ray.xy * (height / -ray.z) + exitXY * (gap / exitZ);
  }
#endif
  return displacement(ray, height + gap);
}

float surfaceSlope(float t, float height, float ratio, float maxTilt, bool squircle) {
  float slope = bevelSlope(t, height, squircle) * ratio;
  if (!squircle) return slope;
#ifdef NATIVE_HOME
  if (maxTilt > 1.0) {
    // At grazing incidence the reflected image crosses the face. Round
    // the flank into the shoulder, then flatten it at the centre.
    float flank = 1.0 - smoothstep(0.0, 0.41, t);
    slope += 4.7 * flank * flank;
  }
#endif
  // Bound refraction near the rounded lip while preserving the zero slope at t=1.
  float relative = slope / maxTilt;
  return slope * inversesqrt(1.0 + relative * relative);
}
vec2 neighbouringRay(vec2 p, vec2 magnified, float bezel, float thickness, float baseLift, float maxTilt, float ior) {
  float t = clamp(-field(p) / bezel, 0.0, 1.0);
  float height = bevelHeight(t, true);
  vec3 n = normalize(vec3(outward(p) * surfaceSlope(t, height, thickness / bezel, maxTilt, true), 1.0));
  vec3 ray = refract(vec3(0.0, 0.0, -1.0), n, 1.0 / ior);
  return magnified + transmittedOffset(ray, height * thickness, baseLift, ior);
}
vec2 facePoint(vec2 p, vec2 center, vec2 radius, float zoom, bool raised) {
#ifdef NATIVE_HOME
  if (raised) {
    // A convex face enlarges the centre more than the periphery. Keep
    // lines continuous as they bow out towards the rolled shoulder.
    vec2 radial = (p - center) / radius;
    float r2 = dot(radial, radial);
    zoom = 1.0 + (0.45 + 0.038 * length(lensTilt) - 0.057 * press.z)
                 / (1.0 + 1.65 * r2 * r2);
  }
#endif
  return center + (p - center) / zoom;
}
float rayLod(vec2 p, vec2 center, vec2 radius, vec2 intercept, float zoom, bool raised, float bezel, float thickness,
             float baseLift, float maxTilt, float ior) {
  // Evaluate the forward Jacobian explicitly. Screen derivatives are undefined after divergent coverage tests.
  vec2 stepX = vec2(1.0 / pixelScale.x, 0.0), stepY = vec2(0.0, 1.0 / pixelScale.y);
  vec2 rx = neighbouringRay(p + stepX, facePoint(p + stepX, center, radius, zoom, raised), bezel, thickness, baseLift, maxTilt, ior);
  vec2 ry = neighbouringRay(p + stepY, facePoint(p + stepY, center, radius, zoom, raised), bezel, thickness, baseLift, maxTilt, ior);
  vec2 dx = (rx - intercept) * pixelScale, dy = (ry - intercept) * pixelScale;
  // Largest singular value of the two screen-to-source derivative columns.
  float a = dot(dx, dx), b = dot(dx, dy), c = dot(dy, dy);
  float footprint = (a + c + sqrt((a - c) * (a - c) + 4.0 * b * b)) * 0.5;
  return clamp(0.5 * log2(max(footprint, 1.0)), 0.0, backdropMaxLod);
}

#ifdef NATIVE_HOME
// The distance probes for the edge normal already cover a pixel. Use
// their second difference for tangential spread, and trace the two
// ends of the pixel across the bevel for the steeper radial spread.
vec2 bevelOffset(vec2 n, float t, float ratio, float thickness, float gap, float maxTilt, float ior) {
  float h = bevelHeight(t, true);
  float slope = surfaceSlope(t, h, ratio, maxTilt, true);
  vec3 ray = refract(vec3(0.0, 0.0, -1.0), normalize(vec3(n * slope, 1.0)), 1.0 / ior);
  return transmittedOffset(ray, h * thickness, gap, ior);
}
#endif

// The contact field follows the rear footprint inset under the bevel.
float contactShadowAt(vec2 intercept, float thickness, vec2 azimuth, float spread) {
  float d = field(intercept + azimuth * 3.0) + thickness * 0.26;
  return 0.36 * (1.0 - smoothstep(0.0, spread, abs(d)));
}
float contactShadow(vec2 intercept, float thickness) {
  return contactShadowAt(intercept, thickness, light, 12.0);
}
vec3 sampleLight(vec2 coordinate, float lod) {
  return linearLight(textureLod(backdrop, uv(coordinate), lod).rgb);
}
vec3 sampleOpticalLight(vec2 coordinate, float lod, float flatDockWeight) {
  if (flatDockWeight <= 0.0) return sampleLight(coordinate, lod);
  vec3 wallpaper = linearLight(textureLod(sourceBackdrop, uv(coordinate), lod).rgb);
#ifdef NATIVE_HOME
  // Native Home projects the tray separately, so the choice is binary.
  return wallpaper;
#else
  vec3 flatDock = max(mix(vec3(lum(wallpaper)), wallpaper, 1.10), 0.0);
  if (flatDockWeight >= 1.0) return flatDock;
  return mix(sampleLight(coordinate, lod), flatDock, flatDockWeight);
#endif
}
vec3 broadReflection(vec2 coordinate, float flatDockWeight) {
  vec2 e = vec2(2.0, 0.0);
  return 0.5 * sampleOpticalLight(coordinate, 0.0, flatDockWeight) + 0.125 *
    (sampleOpticalLight(coordinate + e.xy, 0.0, flatDockWeight) + sampleOpticalLight(coordinate - e.xy, 0.0, flatDockWeight) +
     sampleOpticalLight(coordinate + e.yx, 0.0, flatDockWeight) + sampleOpticalLight(coordinate - e.yx, 0.0, flatDockWeight));
}

vec3 sparseEnvironment(vec2 n, vec3 observed, float edgeLight) {
  // The wallpaper has no scene above the screen. A restrained virtual sky fills sparse grazing reflections.
  float sky = 0.5 - 0.5 * n.y;
  vec3 hemisphere = mix(vec3(0.26, 0.22, 0.23), vec3(0.23, 0.34, 0.51), sky);
  float sparseDark = 1.0 - smoothstep(0.025, 0.27, lum(observed));
  return mix(observed, hemisphere, 0.23 * edgeLight * sparseDark);
}

// Trace one bounce at the rear glass/air interface. Intersect the returning
// ray with the far bevel and project its escape direction onto the scene.
vec4 rearReflection(vec2 p, vec3 ray, float height, float thickness, vec2 normal, float bezel, float edgeLight, vec2 azimuth, bool squircle, float ior, float maxTilt, float flatDockWeight) {
  float toRear = height / max(-ray.z, 0.06);
  vec2 rear = p + ray.xy * toRear;
  vec3 reflected = reflect(ray, vec3(0.0, 0.0, 1.0));
  float low = 0.0, high = thickness / max(reflected.z, 0.06);
  for (int i = 0; i < 6; i++) {
    float t = (low + high) * 0.5;
    float depth = clamp(-field(rear + t * reflected.xy) / bezel, 0.0, 1.0);
    if (t * reflected.z < thickness * bevelHeight(depth, squircle)) low = t; else high = t;
  }
  vec2 escape = rear + high * reflected.xy;
  float t = clamp(-field(escape) / bezel, squircle ? 0.0 : 0.005, 1.0);
  vec2 edge = outward(escape);
  float exitHeight = bevelHeight(t, squircle);
  float exitSlope = surfaceSlope(t, exitHeight, thickness / bezel, maxTilt, squircle);
  vec3 exitNormal = normalize(vec3(edge * exitSlope, 1.0));
  vec3 outgoing = refract(reflected, -exitNormal, ior);
  if (dot(outgoing, outgoing) < 0.01) return vec4(0.0);
  vec2 coord = escape + clamp(outgoing.xy * high, vec2(-bezel), vec2(bezel));
#ifdef NATIVE_HOME
  if (squircle) {
    // This ray has already changed direction at all three interfaces.
    vec3 observed = sampleOpticalLight(coord, min(2.0, backdropMaxLod), flatDockWeight);
    float emitter = nativeEmitter(escape, high * reflected.z, outgoing, 14.0);
    vec3 tint = mix(nativeTint(observed + nativeAmbient(escape)), vec3(1.0), 0.23);
    float rearAirCos = sqrt(max(1.0 - ior * ior * (1.0 - ray.z * ray.z), 0.0));
    float rear = nativeDielectric(-ray.z, rearAirCos, ior, 1.0);
    float exitFace = 1.0 - nativeDielectric(max(dot(reflected, exitNormal), 0.0),
                                           max(dot(outgoing, exitNormal), 0.0), ior, 1.0);
    return vec4(1.25 * observed + tint * emitter, rear * exitFace);
  }
#endif
  vec3 hue = toOKLab(sampleOpticalLight(coord, 0.0, flatDockWeight));
  hue.x = mix(hue.x, 0.94, squircle ? 0.34 : 0.22);
  hue.yz *= 1.20;
  // On flat glass use the azimuthal mean of the directional term (1 / pi).
  float farSide = mix(0.318309886, pow(max(-dot(normal, azimuth), 0.0), 1.35), edgeLight);
  float reflectedEnergy = schlick(-ray.z, ior) * (1.0 - schlick(dot(reflected, exitNormal), ior)) * 2.2;
  return vec4(max(fromOKLab(hue), 0.0), min(reflectedEnergy, 0.48) * (squircle ? 1.0 : farSide));
}

#ifdef NATIVE_HOME
// Project an arc and its softer penumbra onto the tray. Sample the
// actual moving artwork at two depths. Coarse levels integrate over
// lettering so the light carries colour without projecting glyphs.
vec3 trayLight(vec2 p, float d, vec4 box, vec2 azimuth) {
  vec2 edge = outward(p);
  vec2 foot = p - edge * d;
  vec2 beam = 0.5 * lensTilt - azimuth;
  float bend = dot((p - box.xy) / box.zw, vec2(edge.y, -edge.x));
  // Project the colour of the underlying tile out to the wider rim.
  vec2 tap = foot - edge * (box.w - (INK_RADIUS - 29.0) + 0.38 * d) - 5.0 * beam;
  tap -= vec2(edge.y, -edge.x) * (8.0 + d) * bend;
  vec3 ink = textureLod(inkPlane, uv(tap), 3.40).rgb;
  vec3 inner = textureLod(inkPlane, uv(foot - edge * (box.w - (INK_RADIUS - 47.0))), 4.0).rgb;
  vec3 flux = mix(ink, inner, 0.35);
  float low = min(flux.r, min(flux.g, flux.b));
  flux = max(flux - low, 0.0);
  float projection = clamp(dot(edge, beam), -1.0, 1.0);
  float energy = (0.50 + 0.25 * projection) * (1.0 - 0.46 * press.z);
  float arc = (d - 6.3 - 2.8 * projection + 7.0 * bend * bend) / 2.35;
  float pool = (d - 3.8) / 9.0;
  float roll = (d + 3.2) / 6.7;
  float fade = smoothstep(-13.0, -6.0, d) * (1.0 - smoothstep(12.0, 19.0, d));
  float shape = 0.57 * exp(-arc * arc) + 0.24 * exp(-pool * pool) + 0.65 * exp(-roll * roll);
  // Spread saturated fine strokes too, while keeping neutral artwork neutral.
  return 0.64 * flux * (0.33 + 0.61 * flux) * (shape * fade * energy);
}
#endif

void main() {
  vec2 pixel = gl_FragCoord.xy;
#ifdef NATIVE_HOME
  if (sampleGrid.z > 0.0) pixel = sampleGrid.xy + pixel * sampleGrid.z;
#endif
  vec2 p = vec2(pixel.x / pixelScale.x, stageSize.y - pixel.y / pixelScale.y);
  // All four samples share the original photo texel. Only glass rays
  // should resample the wallpaper, never bare pixels or clear tray faces.
#ifdef NATIVE_HOME
  vec3 under = texelFetch(backdrop, ivec2(pixel), 0).rgb;
  if (hasInk) under = artworkAt(p, under);
#else
  vec3 under = scene(p);
#endif
  if (shapeCount == 0 || any(lessThan(pixel, opticalBounds.xy)) ||
      any(greaterThanEqual(pixel, opticalBounds.zw))) { color = vec4(under, 1.0); return; }
  int nearest;
  float d = fieldWithNearest(p, nearest);
  float finish = surfaceAppearance[nearest].x;
  bool clear = finish > 0.5, lifted = finish == 2.0, clock = finish == 3.0;
  float aa = 0.5 / min(pixelScale.x, pixelScale.y);
#ifdef NATIVE_HOME
  // The clock field already includes FreeType edge coverage. Match its
  // cubic transition to a single subpixel before the 2x2 resolve.
  float footprint = clock ? sampleGrid.z : 1.0;
  aa *= sampleGrid.z > 0.0 ? 1.16 * footprint : 1.52;
#endif
  vec2 azimuth = clear ? vec2(-0.70710678) : light;
#ifdef NATIVE_HOME
  if (clear) azimuth = nativeAzimuth(p, azimuth);
#endif
  vec3 localBackdrop = linearLight(under);
  float localLuminance = lum(localBackdrop);
  float daylight = lifted ? smoothstep(0.10, 0.34, localLuminance) : 0.0;
  float slabDaylight = clear && !lifted && !clock ? smoothstep(0.16, 0.42, localLuminance) : 0.0;
  float shade;
  float clockEnvironment = 0.0;
  if (clock) {
    clockEnvironment = lum(sampleLight(p, min(2.0, backdropMaxLod)));
    float clockDaylight = smoothstep(0.10, 0.34, clockEnvironment);
#ifdef NATIVE_HOME
    float shadowDepth = distanceToShape(p + azimuth * 2.4 - vec2(0.0, 1.8), nearest);
#else
    float shadowDepth = distanceToShape(p - vec2(0.0, 4.0), nearest);
#endif
    float castShadow = 1.0 - smoothstep(-1.0, 8.0, shadowDepth);
    under *= 1.0 - castShadow * mix(0.30, 0.13, clockDaylight);
  } else if (clear) {
    vec2 shift = vec2(0.0, lifted ? 10.0 : 6.0);
#ifdef NATIVE_HOME
    if (lifted) {
      shift = vec2(0.0, 4.0) - 3.0 * azimuth + 1.8 * lensTilt;
      // The stretched circle's distance changes by at most the shift.
      // Beyond the shadow, the shorter colour spill has ended too.
      if (shapeCount == 1 && d > 28.0 + length(shift)) {
        color = vec4(under, 1.0);
        return;
      }
    }
#endif
    float softShadow = 1.0 - smoothstep(-3.0, lifted ? 28.0 : 20.0, field(p - shift));
    float ambientEdge = 1.0 - smoothstep(0.0, lifted ? 5.0 : 4.0, max(0.0, d));
    float shadowStrength = lifted ? mix(1.0, 0.72, daylight) : 0.88;
#ifdef NATIVE_HOME
    ambientEdge *= lifted ? 0.68 : 0.84;
#endif
    // A broad daylight shadow anchors the slab without darkening its antialiased boundary.
    float below = smoothstep(0.20, 0.90, (p.y - bounds[nearest].y) / bounds[nearest].w);
    ambientEdge *= 1.0 - slabDaylight;
    shadowStrength *= mix(1.0, mix(0.11, 0.22, below), slabDaylight);
    under *= (1.0 - softShadow * softShadow * mergeAndShadow.y * shadowStrength)
           * (1.0 - ambientEdge * 0.16 * mix(1.0, 0.35, daylight));
  } else {
    shade = 1.0 - smoothstep(-8.0, 24.0, field(p - vec2(0.0, 8.0)));
    under *= 1.0 - shade * shade * mergeAndShadow.y;
  }
#ifdef NATIVE_HOME
  vec3 spill = vec3(0.0);
#else
  float focusShadow = 0.0;
  float focusCaustic = 0.0;
#endif
  if (lifted && parentCount > 0) {
#ifdef NATIVE_HOME
    if (hasInk && d > -13.0 && d < 19.0) {
      // Both shelves have the same height. Keep the colour local to
      // the moving lens even when the penumbra reaches the other shelf.
      float halfShelf = parentBounds[0].w;
      float onSupport = 1.0 - smoothstep(halfShelf - 1.5, halfShelf, abs(p.y - bounds[nearest].y));
      if (onSupport > 0.0) {
        float onDock = 1.0 - smoothstep(-2.0, 1.0, parentDock(p).x);
        if (onDock > 0.0) spill = trayLight(p, d, bounds[nearest], azimuth) * onDock * onSupport;
      }
    }
#else
    float onDock = 1.0 - smoothstep(-2.0, 1.0, parentDock(p).x);
    float projection = 1.0 - smoothstep(-2.0, 17.0, field(p + azimuth * 10.0));
    float ambient = 1.0 - smoothstep(0.0, 4.5, max(0.0, d));
    focusShadow = onDock * mix(1.0, 0.39, daylight) * (0.25 * projection * projection + 0.18 * ambient * ambient);
    if (daylight > 0.0 && onDock > 0.0 && d > -aa && d < 8.0) {
      float inner = (d - 2.2) / 2.6;
      float towardsShadow = pow(max(-dot(outward(p), azimuth), 0.0), 1.35);
      focusCaustic = 0.24 * daylight * onDock * projection * towardsShadow * exp(-inner * inner);
    }
#endif
  }
#ifndef NATIVE_HOME
  under *= 1.0 - focusShadow;
  if (focusCaustic > 0.0) {
    under = displayLight(mix(linearLight(under), vec3(0.94, 0.975, 1.0), focusCaustic));
  }
#else
  if (lifted && d > -aa && dot(spill, spill) > 0.0) {
    vec3 surface = linearLight(under);
    under = displayLight(surface + (1.0 - surface) * spill);
  }
#endif
  if (d >= aa) { color = vec4(under, 1.0); return; }

  float requested = surfaceBezel[nearest] > 0.5 ? surfaceBezel[nearest] : CRYSTAL_BEVEL;
  float bevel = clamp(requested, 1.0, max(min(bounds[nearest].z, bounds[nearest].w) * 0.98, 1.0));
  if (clock) {
    vec2 coordinate = (p - bounds[nearest].xy) / (2.0 * bounds[nearest].zw) + 0.5;
    bevel = max(1.0, textureLod(glyphField, coordinate, 0.0).g * 2.0 * glyphRange);
  }
#ifdef NATIVE_HOME
  // The supporting plate has a shorter roll and a smaller air gap.
  if (clear && !lifted && !clock) bevel = max(1.0, 0.66 * bevel);
#endif
  float ratio = clear ? (clock ? 1.32 : (lifted ? 0.96 : 0.94)) : CRYSTAL_THICKNESS / CRYSTAL_BEVEL;
#ifdef NATIVE_HOME
  if (lifted) ratio = 1.07;
#endif
  float thickness = bevel * ratio;
  float baseLift = lifted ? 0.12 * bevel : 0.0;
  float maxTilt = lifted ? 0.65 : 0.70;
#ifdef NATIVE_HOME
  if (lifted) {
    maxTilt = 4.95;
    baseLift = (1.5 + 0.20 * length(lensTilt) - 0.22 * press.z) * bevel;
  } else if (clear && !clock) {
    maxTilt = 2.45;
    baseLift = 0.48 * bevel;
  }
#endif
  float t = clamp(-d / bevel, clear ? 0.0 : 0.005, 1.0);
  vec2 dome = clock ? clockProfile(t) : vec2(0.0);
  float profile = clock ? dome.x : bevelHeight(t, clear);
  float h = profile * thickness;
  bool needGradient = !clock;
#ifdef NATIVE_HOME
  bool clearCentre = clear && !clock && t == 1.0 && -d > 11.0 + thickness * 0.26 && press.z == 0.0;
  // The clear centre transmits straight through and exits before lighting.
  // Keep the normal during contact, when the highlight crosses the face.
  if (clearCentre) needGradient = false;
#endif
  vec4 probes = needGradient ? fieldSamples(p) : vec4(0.0);
  vec2 gradient = clock ? clockOutward(p, nearest) : probes.xz - probes.yw;
  vec2 n = clock ? gradient : gradient / max(length(gradient), 0.0001);
  // A flat interior has no preferred edge, even where the distance gradient switches sides.
  float edgeLight = 1.0 - smoothstep(0.75 * bevel, bevel, -d);
#ifdef NATIVE_HOME
  // Narrow stems cannot support the same slope as the broad numerals.
  dome.y *= mix(0.31, 0.84, smoothstep(1.0, 7.0, bevel));
  if (clock) baseLift = 0.72 * bevel;
#endif
  vec2 clockNormal = n * dome.y;
  vec3 normal = clock ? vec3(clockNormal, sqrt(1.0 - dot(clockNormal, clockNormal)))
    : normalize(vec3(n * surfaceSlope(t, profile, ratio, maxTilt, clear), 1.0));
  float materialIOR = lifted ? 1.56 : 1.50;
  vec3 incident = vec3(0.0, 0.0, -1.0), centralRay = refract(incident, normal, 1.0 / materialIOR);
  vec2 center = opticalCenter(p, nearest);
  float zoom = clear && !lifted ? 1.0 : 1.25;
  bool pixelAlignedPlateau = clear && !lifted && !clock && t == 1.0;
  vec2 magnified = facePoint(p, center, bounds[nearest].zw, zoom, lifted);
  vec2 intercept = magnified + transmittedOffset(centralRay, h, baseLift, materialIOR);
  float lod = 0.0;
#ifdef NATIVE_HOME
  vec2 lipFootprint = vec2(0.0);
  if (lifted && t < 1.0) {
    // At 1080p the two rays straddle the centre by half a pixel.
    // The local gradient also follows a stretched, tilted selector.
    float halfStep = 0.5 * length(gradient / pixelScale) / bevel;
    vec2 inner = bevelOffset(n, min(t + halfStep, 1.0), ratio, thickness, baseLift, maxTilt, materialIOR);
    vec2 outer = bevelOffset(n, max(t - halfStep, 0.0), ratio, thickness, baseLift, maxTilt, materialIOR);
    vec2 halfPixel = 0.5 * n / pixelScale;
    vec2 face = facePoint(p + halfPixel, center, bounds[nearest].zw, zoom, true)
              - facePoint(p - halfPixel, center, bounds[nearest].zw, zoom, true);
    float radial = length((face + outer - inner) * pixelScale);
    float curvature = 4.0 * dot(probes - d, vec4(1.0)) / max(length(gradient), 0.001);
    float tangent = abs(1.0 + curvature * dot(intercept - magnified, n));
    lod = clamp(log2(max(1.0, max(radial, tangent))), 0.0, min(2.6, backdropMaxLod));
    if (t < 0.4) lipFootprint = 0.5 * (inner - outer);
  } else
#endif
  if (clock) {
    lod = min(0.73 * profile, backdropMaxLod);
  } else if (clear && t < 1.0 && backdropMaxLod > 0.0) {
    lod = rayLod(p, center, bounds[nearest].zw, intercept, zoom, lifted, bevel, thickness, baseLift, maxTilt, materialIOR);
#ifndef NATIVE_HOME
    if (lifted) lod = min(backdropMaxLod, lod * 1.14);
#endif
  }
  vec2 reflectedAt = p + n * edgeLight * (-d * 1.6 + bevel * 0.35);
#ifdef NATIVE_HOME
  // The distant photograph and the nearer tray refract at different depths.
  // Never send the tray edge through the nine rays for the photograph.
  float flatDockWeight = lifted && parentCount > 0 ? 1.0 : 0.0;
#else
  float flatDockWeight = lifted ? nestedBackdropCoverage(p, intercept, reflectedAt, t) : 0.0;
#endif

  vec3 transmitted = vec3(0.0);
#ifdef NATIVE_HOME
  if (clear && !clock && t == 1.0) {
    // All wavelength samples coincide on a plane.
    transmitted = lifted ? sampleOpticalLight(magnified, 0.0, flatDockWeight) : localBackdrop;
  } else
#endif
  for (int i = 0; i < 16; i++) {
    if (clear && i >= 9) break;
    vec4 weight = clear ? spectrumHome[i] : spectrum[i];
    float dispersion = clock ? 0.070 : 0.140;
#ifdef NATIVE_HOME
    if (clear && !clock) {
      float arc = smoothstep(0.0, 0.12, t) * (1.0 - smoothstep(0.24, 0.55, t));
      dispersion = lifted ? 0.008 + 0.014 * arc : 0.026;
    }
#endif
    float ior = materialIOR + dispersion * (weight.w - 0.5);
    vec3 ray = refract(incident, normal, 1.0 / ior);
    vec2 samplePoint = magnified + transmittedOffset(ray, h, baseLift, ior);
#ifdef NATIVE_HOME
    if (lifted) samplePoint += lipOffsets[i] * lipFootprint;
#endif
    // Clear flat glass maps directly to the aligned source texel. Curved and magnified paths still filter.
    vec3 sampleColor = pixelAlignedPlateau ? linearLight(texelFetch(backdrop, ivec2(pixel), 0).rgb)
      : sampleOpticalLight(samplePoint, lod, flatDockWeight);
    transmitted += sampleColor * weight.rgb;
  }
#ifdef NATIVE_HOME
  if (lifted) {
    // The ink is on the tray, much closer to the glass than the photo.
    // The convex face enlarges the entire tile and the rolled lip
    // compresses it again. Keep one continuous mapping across glyphs.
    vec2 delta = p - center;
    // A circular crown keeps a centred logo proportional. Spread the
    // reduction in power over the flanks, before the rolled lip.
    vec2 r = delta / INK_RADIUS;
    float power = (0.287 + 0.036 * length(lensTilt) - 0.065 * press.z)
                  / (1.0 + 0.20 * dot(r, r));
    float face = smoothstep(0.0, 0.55, t);
    vec2 inkPoint = p - delta * (power * face);
    vec3 base = displayLight(transmitted);
    if (parentCount > 0) {
      // Only carry the light and shade contributed by the tray. Its flat
      // interior cancels, leaving the photograph clear through the dome.
      float roll = 1.0 - smoothstep(0.0, 0.55, abs(2.0 * t - 0.55));
      float trayLod = roll;
      vec2 at = uv(inkPoint);
      vec3 shelf = textureLod(backdrop, at, trayLod).rgb - textureLod(sourceBackdrop, at, trayLod).rgb;
      // The converging rays concentrate the shelf reflection in the roll.
      // Limit the contrast of photo details folded into the tray bevel.
      vec3 edge = shelf / (1.0 + 2.0 * abs(shelf));
      base = clamp(base + edge * (0.90 + 0.72 * roll), 0.0, 1.0);
    }
    if (!hasInk) {
      transmitted = linearLight(base);
    } else {
      // Project an output pixel through the local magnification. This
      // includes the change in lens power towards the edge and the
      // steeper contraction along the normal of a stretched shoulder.
      float u = min(t / 0.55, 1.0);
      float roll = 6.0 * u * (1.0 - u) / (0.55 * bevel);
      vec2 falloff = 0.4 * delta / (INK_RADIUS * INK_RADIUS + 0.2 * dot(delta, delta));
      mat2 footprint = (mat2(1.0 - power * face)
                      + outerProduct(delta * power, roll * gradient + face * falloff))
                     * mat2(1.0 / pixelScale.x, 0.0, 0.0, 1.0 / pixelScale.y);
      vec3 tile = vec3(0.0);
      float compression = 0.0;
      if (roll > 0.0) {
        vec2 axis = gradient / pixelScale;
        axis /= max(length(axis), 0.0001);
        vec2 span = footprint * axis;
        compression = smoothstep(1.0, 1.85, length(span * pixelScale));
        if (compression > 0.0) {
          // Average two radial strips along the tangent so a narrow
          // stroke between them keeps its coverage and spectral split.
          vec2 offset = footprint * vec2(-axis.y, axis.x) * GAUSS_OFFSET;
          tile = 0.5 * (rolledInk(inkPoint - offset, span, base)
                      + rolledInk(inkPoint + offset, span, base));
        }
      }
      if (compression < 1.0) {
        vec4 ink = faceInk(inkPoint, footprint);
        tile = mix(ink.rgb + base * (1.0 - ink.a), tile, compression);
      }
      // A grazing ray meets the nearer ink plane sooner. Filter across
      // its footprint to keep small lettering out of the rim reflection.
      if (t < 0.4) {
        vec2 path = intercept - p;
        vec2 returnAt = p + path * (0.56 / (1.0 + 0.010 * length(path)));
        vec2 e = n * 3.0;
        vec2 v = vec2(-e.y, e.x);
        vec4 edgeInk = 0.20 * (textureLod(inkPlane, uv(returnAt), 0.0)
           + textureLod(inkPlane, uv(returnAt + e), 0.0) + textureLod(inkPlane, uv(returnAt - e), 0.0)
           + textureLod(inkPlane, uv(returnAt + v), 0.0) + textureLod(inkPlane, uv(returnAt - v), 0.0));
        float band = smoothstep(0.0, 0.08, t) * (1.0 - smoothstep(0.12, 0.37, t));
        tile = mix(tile, edgeInk.rgb + base * (1.0 - edgeInk.a), 0.69 * band);
      }
      transmitted = linearLight(tile);
    }
  }
  // At this distance even the projected contact band has ended.
  // Leave the clear centre untouched and spend the light samples at the rim.
  if (clearCentre) {
    color = vec4(lifted ? displayLight(transmitted) : texelFetch(backdrop, ivec2(pixel), 0).rgb, 1.0);
    return;
  }
#endif
  float luminance = lum(transmitted);
#ifdef NATIVE_HOME
  if (!clear || clock) transmitted = mix(vec3(luminance), transmitted, 1.10);
#else
  transmitted = mix(vec3(luminance), transmitted, 1.10);
#endif
  if (clock) {
#ifdef NATIVE_HOME
    vec3 glass = nativeClock(transmitted, localBackdrop, p, n, azimuth, t, max(-d, 0.0), bevel, normal);
#else
    vec3 glass = clockColor(transmitted, t, dome, n, azimuth, clockEnvironment);
#endif
    color = vec4(mix(under, clamp(displayLight(glass), 0.0, 1.0), 1.0 - smoothstep(-aa, aa, d)), 1.0);
    return;
  }
#ifndef NATIVE_HOME
  vec3 reflectedBackdrop = broadReflection(reflectedAt, flatDockWeight);
  if (clear) reflectedBackdrop = sparseEnvironment(n, reflectedBackdrop, edgeLight);
  float fresnelWeight = clear ? (lifted ? 0.82 : 0.74) : 0.60;
  // The polished lip reflects at a steeper angle than the averaged transmitted footprint.
  float glossSlope = clear ? min(3.65, bevelSlope(t, profile, clear) * ratio) : 0.0;
  float glossCos = clear ? inversesqrt(1.0 + glossSlope * glossSlope) : normal.z;
#else
  // Use the surface struck by the transmission ray for both reflections.
  float glossCos = normal.z;
#endif
#ifdef NATIVE_HOME
  vec3 ambient = clear ? nativeAmbient(p) : vec3(0.0);
  vec3 tint = clear ? nativeTint(ambient) : vec3(1.0);
  float lowLight = 1.0 - smoothstep(0.004, 0.04, localLuminance);
  vec3 glass;
  vec3 rimScene = ambient;
  float frontSpecular = 0.0;
  if (clear) {
    vec3 reflected = reflect(incident, normal);
    vec2 tilt = lifted ? lensTilt : vec2(0.0);
    reflected = normalize(reflected + vec3(0.28 * tilt, 0.0));
    vec3 observed = roomLight(p, reflected, lifted ? 5.35 : 5.6);
    if (lifted && t < 0.52) {
      // The image of a distant window can sweep across a single pixel.
      vec3 spread = 0.105 * vec3(n * reflected.z, -dot(n, reflected.xy));
      observed = 0.50 * observed + 0.25 * (roomLight(p, reflected + spread, 5.5)
                                         + roomLight(p, reflected - spread, 5.5));
    }
    rimScene = observed;
    vec3 environment = mix(ambient, observed, lifted ? 0.87 : 0.64);
    float fresnel = nativeDielectric(glossCos, dot(-centralRay, normal), 1.0, materialIOR);
    float coat = (lifted ? 0.82 : 0.53) * edgeLight;
    // A window can be many stops brighter than the photographed room.
    environment *= 1.0 + 0.91 * smoothstep(0.04, 0.56, lum(observed) - lum(ambient));
    glass = mix(transmitted, environment, fresnel * coat);
    float curved = (1.0 - smoothstep(0.62, 0.94, t)) * smoothstep(-0.08, 0.11, reflected.z);
    frontSpecular = curved * (0.04 + 1.65 * fresnel) * nativeEmitter(p, h + baseLift, reflected, lifted ? 31.0 : 40.0);
  } else {
    glass = mix(transmitted, broadReflection(reflectedAt, flatDockWeight), schlick(glossCos, materialIOR) * 0.60);
  }
#else
  float dayGrazing = slabDaylight * (1.0 - smoothstep(0.0, 0.24, t));
  vec3 brightSky = min(max(1.12 * localBackdrop, vec3(0.93, 0.96, 0.99)), 1.0);
  reflectedBackdrop = mix(reflectedBackdrop, max(reflectedBackdrop, brightSky), dayGrazing);
  vec3 glass = mix(transmitted, reflectedBackdrop, schlick(glossCos, materialIOR) * fresnelWeight);
#endif
  float rearWeight = clear ? (lifted ? mix(1.22, 1.64, daylight) : 0.88) : 1.0;
  float rearFalloff = exp(min(d, 0.0) / 18.0);
  if (clear) {
    float inset = (-d - 0.30 * bevel) / ((lifted ? 0.36 : 0.25) * bevel);
    rearFalloff = exp(-inset * inset) * pow(max(-dot(n, azimuth), 0.0), lifted ? 0.95 : 1.4);
  }
#ifdef NATIVE_HOME
  if (clear) {
    rearFalloff = (1.0 - smoothstep(0.52, 0.88, t)) * (0.12 + 0.88 * max(-dot(n, azimuth), 0.0));
    float airTransmission = 1.0 - nativeDielectric(glossCos, dot(-centralRay, normal), 1.0, materialIOR);
    rearWeight = airTransmission * (lifted ? 1.25 : 1.10);
  }
#endif
  // Trace the rear ray only where it contributes to the material.
  vec4 internal = vec4(0.0);
  if (rearFalloff != 0.0) {
    internal = rearReflection(p, centralRay, h, thickness, n, bevel, edgeLight, azimuth, clear, materialIOR, maxTilt, flatDockWeight);
  }
  float rearEnergy = internal.a * rearWeight * rearFalloff;
  if (!clear) glass = mix(glass, internal.rgb, rearEnergy);
  float facing = dot(n, light);
  if (clear) facing = dot(n, azimuth);
  facing *= edgeLight;
  float rim = (1.0 - smoothstep(0.39, 1.30, -d)) * (0.25 + 0.75 * pow(max(facing, 0.0), 1.6));
  float glare = pow(max(facing, 0.0), 2.6) * exp(min(d, 0.0) / (clear ? 6.0 : 18.0));
#ifdef NATIVE_HOME
  vec3 lab = vec3(0.0);
  if (!clear) {
    lab = toOKLab(max(glass, 0.0));
    lab.x = mix(lab.x, 1.0, glare * 0.66 * 0.36);
    lab.yz *= 1.0 + glare * 0.75;
  }
#else
  vec3 lab = toOKLab(max(glass, 0.0));
  float glareWeight = clear ? (lifted ? 0.39 : 0.27) : 0.66;
  lab.x = mix(lab.x, 1.0, glare * glareWeight * mix(1.0, 0.50, smoothstep(0.20, 0.85, luminance)));
  lab.yz *= 1.0 + glare * 0.75;
#endif
  if (clear) {
#ifndef NATIVE_HOME
    float edge = 1.0 - smoothstep(0.16, 1.65, max(0.0, -d));
    float directional = 0.07 + 0.93 * pow(abs(facing), 1.85) * (facing >= 0.0 ? 1.0 : 0.44);
#endif
    float contact = contactShadowAt(intercept + p - magnified, thickness, azimuth, 8.0);
    contact *= mix(1.0, 0.46 * smoothstep(0.025, 0.24, t), slabDaylight);
#ifdef NATIVE_HOME
    float ringWeight = (lifted ? mix(0.64, 0.29, daylight) : 0.70)
      * (0.50 + 0.50 * max(-dot(n, azimuth), 0.0));
    ringWeight *= lifted ? 0.38 : 0.60;
    glass *= 1.0 - contact * ringWeight;
    glass += mix(tint, vec3(1.0), 0.24) * frontSpecular + internal.rgb * rearEnergy;
    if (lifted && hasInk && t < 0.75) {
      // Return the opposing colour through the flank. A coarse mip
      // keeps the reflected input text from forming a second readable line.
      vec3 dye = textureLod(inkPlane, uv(center - n * 38.0), 4.0).rgb;
      dye = max(dye - min(dye.r, min(dye.g, dye.b)), 0.0);
      float v = (t - 0.245) / 0.125;
      float arc = exp(-v*v) * (0.15 + 0.85 * pow(max(0.0, -dot(n, azimuth)), 2.0));
      glass += (1.0 - min(glass, 1.0)) * dye * dye * 0.25 * arc;
    }
    glass += spill * (1.0 - min(glass, 1.0));
    float key = nativeKey(p);
    vec2 radial = (p - center) / bounds[nearest].zw;
    if (t < 1.0) {
      glass = polish(glass, tint, rimScene, radial,
                     n, azimuth, max(0.0, -d), t, lifted, key);
    }
    if (lifted && t < 0.84) {
      // Vary the strip reflection across the curved shoulder with the
      // same ray as the front reflection and the light in the photograph.
      vec3 ray = reflect(incident, normal);
      vec2 stripAxis = normalize(vec2(-0.56, -0.83) + 0.40 * azimuth);
      float onAxis = dot(n, stripAxis);
      float forward = pow(max(0.0, onAxis), 19.0);
      float returnArc = pow(max(0.0, -onAxis), 12.0);
      float tangent = dot(n, vec2(-stripAxis.y, stripAxis.x));
      float u = (ray.z - 0.73 + 0.22 * tangent) / 0.145;
      float v = (ray.z - 0.45 - 0.16 * tangent) / 0.26;
      float stripLight = forward * (0.68 * exp(-u*u) + 0.17 * exp(-v*v))
                    + 0.38 * returnArc * exp(-v*v);
      float bevelEdge = smoothstep(0.0, 0.1, t) * (1.0 - smoothstep(0.50, 0.84, t));
      float environment = smoothstep(0.01, 0.36, lum(rimScene));
      vec3 spec = mix(tint, vec3(1.0), 0.65);
      glass += 0.78 * bevelEdge * (1.0 - min(glass, 1.0))
               * (spec * stripLight + (0.14 + 0.41 * environment) * rimScene);
    }
    float shoulder = 1.0 - smoothstep(0.0, mix(8.0, 12.0, key), max(0.0, -d));
    float ambientEnergy = lum(ambient);
    glass += lowLight * tint * shoulder * (0.002 + 0.006 * key + 0.12 * ambientEnergy);
#else
    if (lifted) {
      vec2 radial = (p - center) / bounds[nearest].zw;
      float band = (length(radial) - 0.76) / 0.27;
      float glow = exp(-band * band) * (1.0 - smoothstep(0.035, 0.24, luminance));
      lab.x += (1.0 - lab.x) * (0.055 * glow + 0.12 * glare);
    }
    float ringWeight = (lifted ? mix(0.64, 0.29, daylight) : 0.70)
      * (0.50 + 0.50 * max(-dot(n, azimuth), 0.0));
    glass = fromOKLab(lab) * (1.0 - contact * ringWeight);
    // The returned highlight adds light above the contact band, with no energy on the plateau.
    glass += max(internal.rgb - 0.55 * glass, 0.0) * (1.65 * rearEnergy);
    vec3 rimLab = toOKLab(reflectedBackdrop);
    rimLab.x = mix(rimLab.x, 0.92, lifted ? 0.70 : 0.63);
    rimLab.yz *= 1.45;
    vec3 rimReflection = max(fromOKLab(rimLab), 0.0);
    rimReflection = mix(rimReflection, max(rimReflection, brightSky), dayGrazing);
    glass = mix(glass, rimReflection, edge * directional * (lifted ? 0.79 : 0.72));
    if (lifted) {
      float pearl = edge * daylight * (0.08 + 0.21 * max(-dot(n, azimuth), 0.0));
      glass = mix(glass, max(glass, vec3(0.83, 0.90, 0.97)), pearl);
    }
#endif
  } else {
    glass = mix(fromOKLab(lab) * (1.0 - contactShadow(intercept + p - magnified, thickness)), vec3(1.0), rim * 0.90);
  }
  vec2 touch = (p - press.xy) / 70.0;
  float glow = exp(-dot(touch, touch)) * press.z;
  if (clear) {
    // Shift to cool reflected light on bright glass, where white clips.
    float bright = smoothstep(0.10, 0.65, lum(glass));
    glass = mix(glass + vec3(0.07 * glow), glass * vec3(0.76, 0.87, 0.98), bright * glow);
  } else glass += vec3(0.28 * glow);
  color = vec4(mix(under, clamp(displayLight(glass), 0.0, 1.0), 1.0 - smoothstep(-aa, aa, d)), 1.0);
}
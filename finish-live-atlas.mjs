import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const directory = process.argv[2];
const { atlasWidth, atlasHeight, rows } = JSON.parse(readFileSync(join(directory, 'live.json')));
const atlasPath = join(directory, 'atlas.rgba');
const atlas = readFileSync(atlasPath);
if (atlas.length !== atlasWidth * atlasHeight * 4) throw new Error('Invalid live atlas size');

function pixel(x, y) {
  return (y * atlasWidth + x) * 4;
}

function roundedRect(x, y, w, h, radius) {
  const dx = Math.abs(x) - w + radius;
  const dy = Math.abs(y) - h + radius;
  return Math.hypot(Math.max(dx, 0), Math.max(dy, 0)) + Math.min(Math.max(dx, dy), 0) - radius;
}

const clamp = (x) => Math.min(1, Math.max(0, x));
// Read each neighbourhood from the capture, never from a previous filter tap.
const capture = Buffer.from(atlas);
const stride = atlasWidth * 4;

// Two bilinear lookups soften the fine strokes inside the captured logos.
// Stay inside the original neighbourhood's colour range. For a transparent
// mark on a new plate, filter its coverage too before adding the opaque base.
function logoDetail(i, plate) {
  const l = i - 4, r = i + 4, u = i - stride, d = i + stride;
  if (!plate && Math.min(capture[i + 3], capture[l + 3], capture[r + 3],
      capture[u + 3], capture[d + 3]) < 255) return;
  for (let c = plate ? 3 : 2; c >= 0; c--) {
    const v = capture[i + c];
    const a = capture[l + c], b = capture[r + c], e = capture[u + c], f = capture[d + c];
    const lo = Math.min(v, a, b, e, f), hi = Math.max(v, a, b, e, f);
    const delta = hi - lo < 16 ? 0 : 0.45 * (v - (a + b + e + f) / 4);
    const ink = Math.max(lo, v - 18, Math.min(hi, v + 18, v + delta));
    atlas[i + c] = Math.round(Math.min(ink, c === 3 ? 255 : atlas[i + 3]));
  }
}

// The focused crops differ by a fraction of a texel. Recover the size
// from the centre spans and the area removed by four rounded corners.
// Only replace a mask when the whole source agrees with the fit.
function capturedPlate([left, top, width, height], expected) {
  let area = 0, span = 0;
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const alpha = atlas[pixel(left + x, top + y) + 3] / 255;
      area += alpha;
      if (x === width / 2) span += alpha;
      if (y === height / 2) span += alpha;
    }
  }
  const half = span / 4;
  if (Math.abs(half - expected) > 1) return null;
  const radius = Math.sqrt((4 * half * half - area) / (4 - Math.PI));
  if (!(radius > 0 && radius <= half)) return null;
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const d = roundedRect(x + 0.5 - width / 2, y + 0.5 - height / 2, half, half, radius);
      const alpha = atlas[pixel(left + x, top + y) + 3] / 255;
      if (Math.abs(alpha - clamp(0.5 - d)) > 0.1) return null;
    }
  }
  return { half, radius };
}

// Integrate the narrow highlight and coverage together at package time.
// The highlight changes the colour of the plate, never its opacity.
function rim(px, py, half, radius, dpi, distance) {
  if (distance > 1.1) return [0, 0];
  if (distance < -1.55 * dpi - 1) return [1, 0];
  let coverage = 0, sheen = 0;
  for (let y = -3; y <= 3; y += 2) {
    for (let x = -3; x <= 3; x += 2) {
      const d = roundedRect(px + x / 8, py + y / 8, half, half, radius);
      const a = clamp(0.5 - d);
      coverage += a;
      sheen += a * clamp(1 - Math.abs(d / dpi + 0.55));
    }
  }
  const facing = clamp(0.18 - (0.25 * px + 0.65 * py) / half);
  return [coverage / 16, coverage ? 0.59 * facing * sheen / coverage : 0];
}

function appFinish(rect, dpi, scale, plate) {
  const [left, top, width, height] = rect;
  const expected = 52 * dpi * scale;
  const captured = !plate && capturedPlate(rect, expected);
  // A cutout or free-form icon must keep its own silhouette and shadow.
  if (!plate && !captured) return;
  const half = captured ? captured.half : expected;
  const radius = captured ? captured.radius : half * 0.47;
  const warm = [255, 221, 175];
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const px = x + 0.5 - width / 2;
      const py = y + 0.5 - height / 2;
      const d = roundedRect(px, py, half, half, radius);
      if (roundedRect(px, py, expected, expected, expected * 0.47) > 7 * dpi) continue;
      const offset = pixel(left + x, top + y);
      if (d < -1.55 * dpi - 1) {
        logoDetail(offset, plate);
        if (!plate) continue;
      }
      const old = atlas[offset + 3] / 255;
      const [coverage, sheen] = rim(px, py, half, radius, dpi, d);
      let alpha = old;
      if (plate) {
        const light = clamp(0.5 - py / (2 * half));
        const fill = [27 + 17 * light, 20 + 14 * light, 20 + 11 * light];
        const added = coverage * (1 - old);
        for (let i = 0; i < 3; i++) atlas[offset + i] += Math.round(fill[i] * added);
        alpha += added;
      } else if (Math.abs(d) < 1.1) {
        // Extend the solid base colour into the new subpixel fringe.
        const inward = pixel(left + x - 4 * Math.sign(px), top + y - 4 * Math.sign(py));
        for (let i = 0; i < 3; i++) {
          const base = old > 0.1 ? Math.min(255, atlas[offset + i] / old) : atlas[inward + i];
          atlas[offset + i] = Math.round(base * coverage);
        }
        alpha = coverage;
      }
      for (let i = 0; i < 3; i++) {
        const ink = atlas[offset + i];
        atlas[offset + i] = Math.round(ink + (warm[i] * alpha - ink) * sheen);
      }
      const shadowEdge = Math.max(0, roundedRect(px - dpi, py - 2 * dpi, expected, expected, expected * 0.47));
      const shadow = 0.34 * Math.exp(-0.5 * (shadowEdge / (2.2 * dpi)) ** 2);
      atlas[offset + 3] = Math.round(255 * (alpha + (1 - alpha) * shadow));
    }
  }
}

function segment(x, y, ax, ay, bx, by) {
  const dx = bx - ax;
  const dy = by - ay;
  const t = clamp(((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy));
  return Math.hypot(x - ax - t * dx, y - ay - t * dy);
}

function outline(x, y, points) {
  return Math.min(...points.slice(1).map(([bx, by], i) => segment(x, y, ...points[i], bx, by)));
}

function hardwareDistance(kind, x, y) {
  if (kind === 'controller') {
    const body = outline(x, y, [[-19, 9], [-16, -5], [-12, -9], [12, -9], [16, -5],
      [19, 9], [16, 13], [11, 12], [7, 7], [-7, 7], [-11, 12], [-16, 13], [-19, 9]]);
    return Math.min(body, segment(x, y, -13, -1, -6, -1), segment(x, y, -9.5, -4.5, -9.5, 2.5),
      Math.hypot(x - 9, y + 2), Math.hypot(x - 13, y - 2));
  }
  if (kind === 'receiver') {
    return Math.min(Math.abs(roundedRect(x, y, 20, 12, 4)),
      Math.abs(Math.hypot(x - 10, y) - 4.5), segment(x, y, -14, -3, -4, -3),
      Math.hypot(x + 13, y - 4), Math.hypot(x + 8, y - 4));
  }
  const port = outline(x, y, [[-20, -9], [20, -9], [20, 2], [13, 9], [-13, 9], [-20, 2], [-20, -9]]);
  const pins = [-12, -6, 0, 6, 12].map((pin) => Math.hypot(x - pin, y));
  return Math.min(port, ...pins);
}

function paintHardware(rect, bounds, density, scale, kind) {
  const [left, top, width, height] = rect;
  const [x, y, w, h] = bounds;
  const centerX = width / 2 + (x + w / 2 - 120) * density * scale;
  const centerY = height / 2 + (y + h / 2 - 68) * density * scale;
  const minX = Math.max(0, Math.floor(centerX - w * density * scale / 2));
  const minY = Math.max(0, Math.floor(centerY - h * density * scale / 2));
  const maxX = Math.min(width, Math.ceil(centerX + w * density * scale / 2));
  const maxY = Math.min(height, Math.ceil(centerY + h * density * scale / 2));
  let strongest = [0, 0, 0, 0];
  for (let py = minY; py < maxY; py++) {
    for (let px = minX; px < maxX; px++) {
      const offset = pixel(left + px, top + py);
      if (atlas[offset + 3] > strongest[3]) strongest = [...atlas.subarray(offset, offset + 4)];
      atlas.fill(0, offset, offset + 4);
    }
  }
  for (let py = minY; py < maxY; py++) {
    for (let px = minX; px < maxX; px++) {
      const distance = hardwareDistance(kind, (px + 0.5 - centerX) / (density * scale),
        (py + 0.5 - centerY) / (density * scale));
      const opacity = clamp(0.5 + (1.35 - distance) * density * scale);
      const offset = pixel(left + px, top + py);
      for (let c = 0; c < 4; c++) atlas[offset + c] = Math.round(strongest[c] * opacity);
    }
  }
}

// On the 2× capture one text texel spans 0.425 screen pixels at rest.
// Extend the solid strokes by about 0.09 px on each side, retaining the
// captured antialiasing, baselines, shadow and light/dark status colours.
function weightLabels([left, top, width, height], [x, y, w, h]) {
  const x0 = Math.max(1, Math.floor(2 * x)), x1 = Math.min(width - 1, Math.ceil(2 * (x + w)));
  const y0 = Math.max(1, Math.floor(2 * y)), y1 = Math.min(height - 1, Math.ceil(2 * (y + h)));
  for (let py = y0; py < y1; py++) {
    for (let px = x0; px < x1; px++) {
      const i = pixel(left + px, top + py);
      if (capture[i + 3] === 255) continue;
      let core = i;
      for (const n of [i - 4, i + 4, i - stride, i + stride]) {
        if (capture[n + 3] > capture[core + 3]) core = n;
      }
      // Avoid growing the soft shadow into the spaces between letters.
      if (capture[core + 3] < 224) continue;
      const amount = 0.21 * (capture[core + 3] - 224) / 31;
      for (let c = 0; c < 4; c++) {
        atlas[i + c] = Math.round(capture[i + c] + amount * (capture[core + c] - capture[i + c]));
      }
    }
  }
}

const painted = new Set();
for (const [rowIndex, row] of rows.entries()) {
  for (const tile of row) {
    for (const [variants, density, scale] of [
      [tile.variants, 1, 1],
      [tile.settled?.variants, 1, 1.07],
      [tile.moving?.variants, 2, 1],
    ]) {
      for (const rect of Object.values(variants ?? {})) {
        const key = rect.join(',');
        if (painted.has(key)) continue;
        painted.add(key);
        if (rowIndex === 0) {
          appFinish(rect, density, scale, tile.id === 'com.webos.app.discovery' || tile.id === 'more-apps');
        } else {
          if (density === 2 && tile.labelBounds) weightLabels(rect, tile.labelBounds);
          if (tile.artBounds) {
            const id = tile.id.toLowerCase();
            const kind = /playstation|xbox|switch|console|controller/.test(id) ? 'controller' :
              /stereo|receiver|speaker|soundbar/.test(id) ? 'receiver' : 'hdmi';
            paintHardware(rect, tile.artBounds, density, scale, kind);
          }
        }
      }
    }
  }
}
writeFileSync(atlasPath, atlas);

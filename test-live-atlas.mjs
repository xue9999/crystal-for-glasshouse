// Test the package step with synthetic artwork, without a TV fixture.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const width = 240, height = 136;
const pixel = (x, y) => 4 * (y * width + x);
const packer = fileURLToPath(new URL('finish-live-atlas.mjs', import.meta.url));

function app(id = 'test') {
  const rect = [0, 0, width, height];
  return { atlasWidth: width, atlasHeight: height, rows: [[{ id, variants: { ll: rect, dd: rect } }]] };
}

function finish(source, layout = app()) {
  const dir = mkdtempSync(join(tmpdir(), 'glass-icon-'));
  try {
    writeFileSync(join(dir, 'live.json'), JSON.stringify(layout));
    const path = join(dir, 'atlas.rgba');
    writeFileSync(path, source);
    execFileSync(process.execPath, [packer, dir]);
    return readFileSync(path);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function roundedIcon() {
  const art = Buffer.alloc(4 * width * height);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const dx = Math.max(0, Math.abs(x + 0.5 - width / 2) - 26);
      const dy = Math.max(0, Math.abs(y + 0.5 - height / 2) - 26);
      const a = Math.round(255 * Math.max(0, Math.min(1, 26.5 - Math.hypot(dx, dy))));
      art.set([a, 0, 0, a], pixel(x, y));
    }
  }
  return art;
}

test('rounded corners gain fractional coverage while the opaque centre stays intact', () => {
  const icon = roundedIcon();
  const result = finish(icon);
  const mid = pixel(120, 68);
  assert.deepEqual(result.subarray(mid, mid + 4), icon.subarray(mid, mid + 4));
  let fringe = 0;
  for (let i = 0; i < result.length; i += 4) {
    const a = result[i + 3];
    assert.ok(Math.max(result[i], result[i + 1], result[i + 2]) <= a);
    // Shadow alone has no red component. Only count newly covered pixels.
    if (!icon[i + 3] && result[i] > 0 && a < 255) fringe++;
  }
  assert.ok(fringe > 0);
});

test('a transparent cutout prevents the packer from imposing a rounded square', () => {
  const art = roundedIcon();
  art.fill(0, pixel(144, 40), pixel(151, 40));
  assert.deepEqual(finish(art), art);
});

test('interior lettering gains contrast without ringing or changing the silhouette', () => {
  const art = roundedIcon();
  for (let y = 55; y < 80; y++) {
    for (let x = 100; x < 140; x++) {
      const v = x < 115 ? 40 : x === 115 ? 80 : x === 116 ? 180 : 220;
      art.set([v, 123, 32, 255], pixel(x, y));
    }
  }
  const result = finish(art);
  assert.ok(result[pixel(115, 68)] < 80);
  assert.ok(result[pixel(116, 68)] > 180);
  for (let x = 102; x < 138; x++) {
    const i = pixel(x, 68);
    assert.ok(result[i] >= 40 && result[i] <= 220);
    assert.deepEqual(result.subarray(i + 1, i + 4), art.subarray(i + 1, i + 4));
  }
});

test('a transparent logo is filtered before the plate is filled', () => {
  const art = Buffer.alloc(4 * width * height);
  for (let y = 55; y < 80; y++) {
    for (let x = 119; x <= 124; x++) {
      const a = x === 119 ? 65 : 255;
      art.set([a, a, a, a], pixel(x, y));
    }
  }
  const result = finish(art, app('more-apps'));
  const base = result[pixel(118, 68)];
  assert.ok(result[pixel(119, 68)] > base);
  assert.ok(result[pixel(119, 68)] < 65 + base * (1 - 65 / 255));
  assert.deepEqual([...result.subarray(pixel(120, 68), pixel(121, 68))], [255, 255, 255, 255]);
  assert.equal(result[pixel(119, 68) + 3], 255);
});

test('2× labels gain fractional stroke weight without expanding the shadow or hardware', () => {
  const w = width * 2, h = height * 2;
  const rect = [0, 0, w, h];
  const tile = { id: 'hdmi', labelBounds: [10, 70, 220, 55], moving: { variants: { ll: rect, fll: rect } } };
  const art = Buffer.alloc(4 * w * h);
  const p = (x, y) => 4 * (y * w + x);
  for (const y of [80, 160, 220]) {
    art.set([4, 7, 12, 100], p(70, y));
    art.set([167, 245, 202, 255], p(100, y));
  }
  const result = finish(art, { atlasWidth: w, atlasHeight: h, rows: [[], [tile]] });
  assert.deepEqual(result.subarray(0, p(0, 140)), art.subarray(0, p(0, 140)));
  for (const y of [160, 220]) {
    assert.deepEqual(result.subarray(p(65, y), p(99, y)), art.subarray(p(65, y), p(99, y)));
    assert.deepEqual(result.subarray(p(100, y), p(101, y)), art.subarray(p(100, y), p(101, y)));
    for (const x of [99, 101]) {
      const [r, g, b, a] = result.subarray(p(x, y), p(x + 1, y));
      assert.ok(0 < r && r < b && b < g && g <= a && a < 64);
    }
  }
});

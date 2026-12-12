// Regenerate from this directory when Glasshouse Home's weather artwork changes.
// deps=$(mktemp -d)
// npm install --prefix "$deps" --ignore-scripts @resvg/resvg-js@2.6.2
// NODE_PATH="$deps/node_modules" node weather-icons.cjs /path/to/glasshouse/server/assets/home.html --check
const { readFileSync, writeFileSync } = require('node:fs');
const { join } = require('node:path');
const { runInNewContext } = require('node:vm');
const { Resvg } = require('@resvg/resvg-js');

if (!process.argv[2]) throw new Error('Provide the Glasshouse 0.171.0 server/assets/home.html path');
const home = readFileSync(process.argv[2], 'utf8');
const icons = home.match(/var WX_CLOUD =[\s\S]*?(?=function wxLabel\()/);
if (!icons) throw new Error('Cannot find weather icons in home.html');
const { WX_PARTS, wxIcon } = runInNewContext(icons[0] + '\n({ WX_PARTS, wxIcon })', {});
const order = [
  'clear-night', 'sunny', 'partlycloudy', 'cloudy', 'fog', 'rainy', 'pouring', 'snowy',
  'snowy-rainy', 'hail', 'lightning', 'lightning-rainy', 'windy', 'windy-variant', 'exceptional', 'other'
];
if (!order.slice(0, -1).every(name => Object.hasOwn(WX_PARTS, name)) ||
    Object.keys(WX_PARTS).length !== order.length - 1) {
  throw new Error('Update the native condition mapping to match WX_PARTS');
}

// Average 4 × 4 samples per texel to retain narrow arcs and tiny snow dots.
const size = 112, samples = 4, side = size * samples;
const atlas = Buffer.alloc(order.length * size * size);
for (const [index, condition] of order.entries()) {
  const svg = wxIcon(condition)
    .replace('<svg ', '<svg xmlns="http://www.w3.org/2000/svg" ')
    .replace(/stroke-width="[^"]+"/, 'stroke-width="1.65"');
  const { pixels, width, height } = new Resvg(svg, {
    fitTo: { mode: 'width', value: side }, font: { loadSystemFonts: false }
  }).render();
  if (width !== side || height !== side) throw new Error('Expected square icon');
  const offset = index * size * size;
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      let sum = 0;
      for (let j = 0; j < samples; j++) {
        const first = (y * samples + j) * side + x * samples;
        for (let i = 0; i < samples; i++) sum += pixels[4 * (first + i) + 3];
      }
      atlas[offset + y * size + x] = Math.round(sum / (samples * samples));
    }
  }
  if (!atlas.subarray(offset, offset + size * size).includes(255)) throw new Error(condition);
}

const path = join(__dirname, 'src/live/weather-icons.a8');
if (process.argv.includes('--check')) {
  if (!atlas.equals(readFileSync(path))) throw new Error('Regenerate weather-icons.a8');
} else {
  writeFileSync(path, atlas);
}

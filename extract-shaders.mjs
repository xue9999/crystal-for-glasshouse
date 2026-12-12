import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const destination = process.argv[2];
if (!destination) throw new Error('Usage: node extract-shaders.mjs DESTINATION [--live]');
mkdirSync(destination, { recursive: true });
for (const name of ['crystal.vert', 'crystal.frag', 'downsample.frag', 'copy.frag']) {
  let text = readFileSync(new URL('./shaders/' + name, import.meta.url), 'utf8');
  if (name === 'crystal.frag' && process.argv[3] === '--live') {
    if (!text.startsWith('#version 300 es\n')) throw new Error('Expected GLSL ES 3.00');
    text = text.replace('#version 300 es', '#version 300 es\n#define NATIVE_HOME');
  }
  writeFileSync(join(destination, name), text);
}

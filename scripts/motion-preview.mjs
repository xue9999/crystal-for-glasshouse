// Render the public demo with a fixed input timeline. This measures no hardware timings.
import { readFileSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { tmpdir } from 'node:os';
import { execFileSync } from 'node:child_process';

if (process.argv.length !== 5) throw Error('Usage: node scripts/motion-preview.mjs HOST_BINARY DEMO_PACKAGE OUTPUT.mp4');
const [binary, pkg, output] = process.argv.slice(2).map(p => resolve(p));
const fixture = join(pkg, 'fixture');
const manifest = JSON.parse(readFileSync(join(fixture,'live.json'),'utf8'));
if (manifest.demo !== true) throw Error('The motion preview expects the offline demo.');
const sample = JSON.parse(readFileSync(new URL('../assets/preview.json', import.meta.url), 'utf8'));
const fps = 60;
sample.samples = Array.from({length: 9*fps}, (_, i) => i*1000/fps);
sample.captures = sample.samples.map((_,i) => i);
sample.keys = [
  [650,'right'], [1450,'right'], [2110,'right'], [2710,'down'],
  [3420,'right'], [3960,'left'], [4520,'up'],
  [7550,'left'], [8040,'left'],
].map(([atMs,key])=>({atMs,key}));
sample.pointer = [];
function glide(start, duration, from, to, arc) {
  for (let i=0;i<=duration;i++) {
    const t=i/duration;
    const k=t*t*(3-2*t);
    sample.pointer.push({atMs:(start+i)*1000/fps, x:from+(to-from)*k, y:607+arc*Math.sin(t*Math.PI)});
  }
}
glide(314,58,1092,1620,-40);
glide(384,40,1620,828,48);
const work=mkdtempSync(join(tmpdir(),'crystal-replay-'));
try {
  const timeline=join(work,'motion.json');
  writeFileSync(timeline,JSON.stringify(sample));
  const frames=join(work,'frames');
  execFileSync(binary, ['--fixture',fixture,'--shaders',join(pkg,'shaders'),'--output',frames,
    '--live-timeline',timeline], {stdio:'inherit'});
  const poses=readFileSync(join(frames,'poses.jsonl'),'utf8').trim().split('\n').map(line=>JSON.parse(line).pose);
  const focus=poses.map(p=>p.focus.join('/')).filter((p,i,a)=>p!==a[i-1]);
  console.log(poses.length, 'frames. Focus path',focus.join(' → '));
  if (poses.length !== sample.samples.length || focus.length < 10 || focus.at(-1)!=='0/0')
    throw Error('Unexpected motion path');
  execFileSync(process.env.FFMPEG || 'ffmpeg', [
    '-v','error','-n','-f','image2','-vcodec','rawvideo','-pixel_format','rgba','-video_size','1920x1080',
    '-framerate',String(fps),'-i',join(frames,'composite-%d.rgba'),'-c:v','libx264','-preset','fast',
    '-pix_fmt','yuv420p','-crf','15','-movflags','+faststart','-map_metadata','-1',output,
  ], {stdio:'inherit'});
} finally {
  rmSync(work,{recursive:true,force:true});
}

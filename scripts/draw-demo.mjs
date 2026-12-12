// Original procedural demo artwork. No photos, network or graphics libraries.
// A tapped noise field shapes the ridgelines, clouds and lake reflections.
import { writeFileSync } from 'node:fs';
import { crc32, deflateSync } from 'node:zlib';

function word(n) {
  const b = Buffer.alloc(4);
  b.writeUInt32BE(n);
  return b;
}
function chunk(type, data) {
  const content = Buffer.concat([Buffer.from(type), data]);
  return Buffer.concat([word(data.length), content, word(crc32(content))]);
}
function png(name, w, h, sample) {
  const pixels = Buffer.alloc((w * 3 + 1) * h);
  let i = 0;
  for (let y = 0; y < h; ++y) {
    ++i;
    for (let x = 0; x < w; ++x) {
      for (const v of sample(x, y)) pixels[i++] = Math.round(Math.max(0, Math.min(255, v)));
    }
  }
  writeFileSync(new URL('../assets/' + name, import.meta.url), Buffer.concat([
    Buffer.from('89504e470d0a1a0a', 'hex'),
    chunk('IHDR', Buffer.concat([word(w), word(h), Buffer.from([8, 2, 0, 0, 0])])),
    chunk('IDAT', deflateSync(pixels, {level: 9})), chunk('IEND', Buffer.alloc(0)),
  ]));
}
const mix = (a, b, t) => a + t * (b - a);
const sat = x => Math.max(0, Math.min(1, x));
const ease = t => t * t * (3 - 2 * t);
const ramp = (a, b, v) => ease(sat((v - a) / (b - a)));
const blend = (a, b, t) => a.map((v, k) => mix(v, b[k], sat(t)));
const gauss = t => Math.exp(-t*t);
function hash(x, y) {
  let n = Math.imul(x, 0x9e3779b9) ^ Math.imul(y, 0x7f4a7c15);
  n = Math.imul(n ^ n >>> 16, 0x21f0aaad);
  n = Math.imul(n ^ n >>> 15, 0x735a2d97);
  return ((n ^ n >>> 15) >>> 0) / 4294967296;
}
function noise(x, y) {
  const i = Math.floor(x), j = Math.floor(y);
  const a = ease(x - i), b = ease(y - j);
  return mix(mix(hash(i,j), hash(i+1,j), a), mix(hash(i,j+1), hash(i+1,j+1), a), b);
}
function profile(x, layer) {
  let height = 0, weight = 1;
  for (let n=0; n<9; n++) {
    height += weight * (noise(x, (layer + 1) * 157 + n) - .5);
    x = x*2.08 + 2.71;
    weight *= .61;
  }
  return height;
}

const w = 1920, h = 1080, lake = 693, sx = 483, sy = 344;
const mountains = [
  [464, 0, 140, [186,112,139], [255,173,136]],
  [524, 0, 149, [119,86,139], [244,147,138]],
  [591, 1, 150, [71,66,119], [176,98,133]],
  [629,-1, 135, [48,52,101], [119,79,123]],
  [661, 1, 113, [29,41,82], [76,67,113]],
  [698,-1, 101, [18,33,66], [43,54,93]],
  [738, 1, 90, [12,26,54], [25,42,70]],
];
const ridge = mountains.map(([altitude,side,scale], i) =>
  Array.from({length:w}, (_, x) => {
    const t = x/w;
    const rise = side ? Math.pow(side < 0 ? 1-t : t, 3.1) : .39*(1-gauss((x-sx)/520));
    const tree = i>=4 ? 1.4*profile(x/4, i+30) + 2.8*hash(i,x) : 0;
    return altitude - 274*rise + scale*profile(x/(237+i*44)+31, i) - tree;
  }));
const land = new Float32Array(w*lake*3);
for (let y=0;y<lake;y++) {
  for (let x=0;x<w;x++) {
    const dx=x-sx, dy=y-sy, r = Math.hypot(dx,dy);
    const depth=y/480;
    let c = blend([32,48,104], [168,124,170], Math.pow(sat(depth*1.14),.97));
    c = blend(c, [255,154,145], ramp(130,487,y));
    c = blend(c,[244,110,123],.37*gauss((r-125)/377));
    const clouds = noise(x/220+7,y/32) + .6*noise(x/80,y/15) + .21*noise(x/21,y/4);
    c=blend(c,[254,163,148],.4*ramp(.96,1.55,clouds)*gauss((y-235)/125));
    c=blend(c,[255,201,138],.94*gauss(r/262));
    c=blend(c,[255,245,188],.94*gauss(r/98));
    c=blend(c,[255,252,217],1-ramp(53,54,r));
    for (let i=0;i<ridge.length;i++) {
      const d = y - ridge[i][x];
      if (d < -1) continue;
      const [,side,,top,bottom]=mountains[i];
      let m = blend(top,bottom,ramp(0,220,d)*.38+.46*ramp(320,720,y));
      m=blend(m,[255,160,119],gauss((x-sx)/435)*gauss((y-sy)/287)*Math.pow(.77,i));
      c=blend(c,m,ramp(-.8,.8,d));
    }
    land.set(c,3*(y*w+x));
  }
}
function landscape(x,y) {
  let c;
  const height = y-lake;
  if (height<0) {
    c=land.subarray(3*(y*w+x),3*(y*w+x)+3);
  } else {
    const t=height/(h-lake);
    const f=noise(x/57,y/2.6)+.7*noise(x/26,y/1.3)+.2*noise(x/14,y/5);
    const offs=(f-.95)*(12+55*t);
    const row=Math.min(lake-1,Math.round(lake-1-height*.98+offs));
    const col=Math.max(0,Math.min(w-1,Math.round(x+offs*1.8)));
    const ref=land.subarray(3*(row*w+col),3*(row*w+col)+3);
    c=blend(ref,[35,42,84],.26+.26*t);
    c=blend(c,[120,104,153],(.15+.1*f)*gauss(height/88));
    const trail=gauss((x-sx+offs*2)/(20+78*t))*ramp(.3,.96,t);
    c=blend(c,[255,187,136],trail*(.15+.68*ramp(.92,1.37,f)));
    c=blend(c,[255,228,187],.25*gauss((height-2)/2));
  }
  const grain=(hash(x,y)-.5)*2;
  const vignette=1-.12*Math.pow(Math.hypot((x-960)/1110, (y-485)/830), 2);
  return [c[0]*vignette+grain,c[1]*vignette+grain,c[2]*vignette+grain];
}
png('dusk.png',w,h,landscape);

// The app mark uses the same dusk colours and a cut glass profile.
function mark(x,y) {
  let c=blend([20,34,76],[58,57,127],.5+.45*Math.sin(5*x-4*y));
  x=Math.abs(x-.5);
  const u=(y-.17)/.23;
  const lower=(y-.4)/.45;
  if (u>=0 && u<1 && x < .20+.16*u) {
    if (x>.20-.045*u) c=[255,189,155];
    else if (x<.155*u) c=[255,238,199];
    else c=[248,139,145];
  }
  if (lower>=0 && lower<1 && x<.36*(1-lower)) {
    c=x<.155*(1-lower) ? blend([202,218,255],[255,245,236],lower) : blend([114,139,255],[192,211,255],lower);
  }
  return c;
}
png('icon.png',80,80,(x,y) => {
  const c=[0,0,0];
  for(let i=0;i<8;i++) for(let j=0;j<8;j++)
    mark((x+(i+.5)/8)/80,(y+(j+.5)/8)/80).forEach((v,k)=>c[k]+=v/64);
  return c;
});

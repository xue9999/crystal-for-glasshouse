#version 300 es
precision highp float;
uniform sampler2D inputLevel;
uniform vec2 texel, outputSize;
uniform float sourceLod;
out vec4 color;
vec3 tap(vec2 p, float x, float y) {
  vec3 c = textureLod(inputLevel, p + vec2(x, y) * texel, sourceLod).rgb;
  return c * c;
}
void main() {
  vec2 p = gl_FragCoord.xy / outputSize;
  vec3 filtered = tap(p, 0.0, 0.0) * 0.125
        + (tap(p, -2.0, -2.0) + tap(p, 2.0, -2.0)
         + tap(p, -2.0,  2.0) + tap(p, 2.0,  2.0)) * 0.03125
        + (tap(p, -2.0,  0.0) + tap(p, 2.0,  0.0)
         + tap(p,  0.0, -2.0) + tap(p, 0.0,  2.0)) * 0.0625
        + (tap(p, -1.0, -1.0) + tap(p, 1.0, -1.0)
         + tap(p, -1.0,  1.0) + tap(p, 1.0,  1.0)) * 0.125;
  color = vec4(sqrt(filtered), 1.0);
}
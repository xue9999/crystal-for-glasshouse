#version 300 es
precision highp float;
uniform sampler2D backdrop;
uniform sampler2D inkPlane;
uniform bool hasInk;
uniform vec2 stageSize, pixelScale;
out vec4 color;
void main() {
  vec2 p = vec2(gl_FragCoord.x / pixelScale.x, stageSize.y - gl_FragCoord.y / pixelScale.y);
  vec2 uv = vec2(p.x / stageSize.x, 1.0 - p.y / stageSize.y);
  vec3 base = textureLod(backdrop, uv, 0.0).rgb;
  if (hasInk) {
    vec4 ink = texelFetch(inkPlane, ivec2(gl_FragCoord.xy), 0);
    base = ink.rgb + base * (1.0 - ink.a);
  }
  color = vec4(base, 1.0);
}
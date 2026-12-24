#version 100
// A rectangle of the target, in pixels from its top left; `uv` runs over `source` in the texture.
attribute vec2 corner;
uniform vec2 target;
uniform vec4 place;
uniform vec4 source;
varying highp vec2 uv;
void main() {
    vec2 at = place.xy + corner * place.zw;
    uv = source.xy + corner * source.zw;
    // Row 0 of the texture is the top of the picture, so y is not turned over.
    gl_Position = vec4(at / target * 2.0 - 1.0, 0.0, 1.0);
}

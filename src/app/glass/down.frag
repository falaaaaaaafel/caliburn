#version 100
precision mediump float;
// The first half of a dual Kawase blur: half the size, five samples.
varying highp vec2 uv;
uniform sampler2D image;
uniform highp vec2 texel;
void main() {
    vec4 sum = texture2D(image, uv) * 4.0;
    sum += texture2D(image, uv - texel);
    sum += texture2D(image, uv + texel);
    sum += texture2D(image, uv + vec2(texel.x, -texel.y));
    sum += texture2D(image, uv + vec2(-texel.x, texel.y));
    gl_FragColor = sum / 8.0;
}

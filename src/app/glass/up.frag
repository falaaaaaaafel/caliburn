#version 100
precision mediump float;
// The second half: twice the size, eight samples around each pixel.
varying highp vec2 uv;
uniform sampler2D image;
uniform highp vec2 texel;
void main() {
    vec4 sum = texture2D(image, uv + vec2(-texel.x * 2.0, 0.0));
    sum += texture2D(image, uv + vec2(texel.x * 2.0, 0.0));
    sum += texture2D(image, uv + vec2(0.0, texel.y * 2.0));
    sum += texture2D(image, uv + vec2(0.0, -texel.y * 2.0));
    sum += texture2D(image, uv + vec2(-texel.x, texel.y)) * 2.0;
    sum += texture2D(image, uv + vec2(texel.x, texel.y)) * 2.0;
    sum += texture2D(image, uv + vec2(texel.x, -texel.y)) * 2.0;
    sum += texture2D(image, uv + vec2(-texel.x, -texel.y)) * 2.0;
    gl_FragColor = sum / 12.0;
}

#version 100
precision mediump float;
varying highp vec2 uv;
uniform sampler2D image;
void main() { gl_FragColor = vec4(texture2D(image, uv).rgb, 1.0); }

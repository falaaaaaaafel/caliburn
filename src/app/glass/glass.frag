#version 100
precision highp float;
// The glass itself. `cpu.rs` does the same without the lens; change both.
uniform sampler2D sharp;   // the page behind the stage, with `pad` around it
uniform sampler2D soft;    // the same, blurred
uniform vec2 pad;
uniform vec2 behind;       // size of both, in pixels
uniform vec4 shapes[4];    // centre and half size; the last one is the sheet
uniform float radii[4];
uniform float scale;
uniform float merge;       // how far apart shapes start to flow into each other
uniform float dark;        // 0 = bright glass with dark text, 1 = the other way round
uniform vec3 surface;      // what a sheet is tinted with
uniform float veil;        // how much of what is behind is the surface and not the page
uniform float lens;        // how strongly the edge bends what is behind it
uniform vec3 tint;         // the page's own colour
uniform float tinted;      // how much of it is in the glass
uniform float hold;        // how much of the glass is a plain plate, so that text on it can be read
uniform float thick;       // the bar is as thick as a sheet

float box(vec2 p, vec4 shape, float radius) {
    vec2 q = abs(p - shape.xy) - shape.zw + radius;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
}
// Two drops that touch become one.
float melt(float a, float b) {
    float h = max(merge - abs(a - b), 0.0) / merge;
    return min(a, b) - h * h * merge * 0.25;
}
float bar(vec2 p) {
    float d = 1e5;
    for (int i = 0; i < 3; i++) {
        if (shapes[i].z > 0.0) { d = melt(d, box(p, shapes[i], radii[i])); }
    }
    return d;
}
float sheet(vec2 p) { return shapes[3].z > 0.0 ? box(p, shapes[3], radii[3]) : 1e5; }
float all(vec2 p) { return melt(bar(p), sheet(p)); }

void main() {
    vec2 p = gl_FragCoord.xy;
    float d = all(p);
    if (d > 30.0 * scale) { gl_FragColor = vec4(0.0); return; }
    float cover = clamp(0.5 - d, 0.0, 1.0);

    // A soft shadow, a little below the glass.
    float under = max(all(p - vec2(0.0, 4.0 * scale)), 0.0) / (24.0 * scale);
    float shade = 0.22 * (1.0 - min(under, 1.0)) * (1.0 - min(under, 1.0));
    if (cover == 0.0) { gl_FragColor = vec4(0.0, 0.0, 0.0, shade); return; }

    vec2 normal = vec2(all(p + vec2(1.0, 0.0)) - all(p - vec2(1.0, 0.0)), all(p + vec2(0.0, 1.0)) - all(p - vec2(0.0, 1.0)));
    normal /= max(length(normal), 0.001);

    // The rim is round like a drop, so it bends what is behind it, most at the very edge.
    float depth = clamp(-d / (15.0 * scale), 0.0, 1.0);
    float slope = 1.0 - depth;
    float bend = (1.0 - sqrt(1.0 - slope * slope)) * lens * 26.0 * scale;
    vec2 at = p + pad;
    vec3 clear = vec3(
        texture2D(sharp, (at - normal * bend * 0.93) / behind).r,
        texture2D(sharp, (at - normal * bend) / behind).g,
        texture2D(sharp, (at - normal * bend * 1.07) / behind).b);
    vec3 frost = texture2D(soft, (at - normal * bend) / behind).rgb;
    vec3 body = mix(clear, frost, lens > 0.0 ? 0.45 + 0.55 * smoothstep(0.0, 0.7, depth) : 1.0);
    body = mix(body, surface, veil);

    // Livelier colours, then dark or bright enough to read on.
    body = mix(vec3(dot(body, vec3(0.2126, 0.7152, 0.0722))), body, 1.55);
    body = mix(body, tint, tinted);
    body = mix(body * 0.40 + 0.58, body * 0.45 + 0.05, dark);
    body = mix(body, mix(vec3(0.965), vec3(0.085, 0.085, 0.10), dark), hold);
    // A sheet holds a lot of text: thicker glass.
    float sheeted = shapes[3].z > 0.0 ? smoothstep(0.0, 10.0 * scale, bar(p) - sheet(p)) : 0.0;
    body = mix(body, surface, 0.80 * max(sheeted, thick));

    // Light from the top left catches the edge, and leaves at the bottom right.
    float facing = dot(normal, vec2(-0.5, -0.866));
    float glint = pow(abs(facing), 3.0) * (facing > 0.0 ? 1.0 : 0.5);
    float edge = smoothstep(-1.9 * scale, -0.5 * scale, d);
    body += edge * (0.07 + 0.50 * glint) * mix(1.0, 0.62, dark);
    body += slope * slope * slope * 0.05;
    // Hides the steps between so few shades.
    body += (fract(sin(dot(p, vec2(12.9898, 78.233))) * 43758.5453) - 0.5) / 255.0;

    body = clamp(body, 0.0, 1.0);
    gl_FragColor = vec4(body * cover, cover + shade * (1.0 - cover));
}

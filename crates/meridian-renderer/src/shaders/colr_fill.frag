//_SAMPLED_

// A colour glyph's brush painted where its clips all cover. The texture
// is the coverage of clips, each in a place of its own.

// What is drawn, in its pixels, and where its top left is in the glyph's.
uniform vec2 area;
uniform vec2 origin;
// The texture of clips, in its pixels.
uniform vec2 clipped;
// How many of the clips below the brush is cut to.
uniform float clip_count;
// Where each clip's coverage is: the texture's pixel its top left is in,
// then its top left in the glyph's pixels; and its size.
uniform vec4 clip_places[CLIPS];
uniform vec4 clip_sizes[CLIPS];
// 0 one colour, 1 linear, 2 radial, 3 sweep.
uniform float kind;
// 0 pad, 1 repeat, 2 reflect.
uniform float extend;
// From the glyph's pixels to where the brush is described: across, then
// down, each as x, y and 1 multiplied in.
uniform vec4 across;
uniform vec4 down;
// Linear: from, to. Radial: the first circle's centre, the second's.
// Sweep: the centre, then the start and end angles, clockwise in degrees.
uniform vec4 geometry;
// Radial: the first circle's radius, the second's.
uniform vec2 radii;
// How many stops the colour line has, their offsets four to a vec4, and
// their colours, premultiplied.
uniform float stop_count;
uniform vec4 offsets[STOP_GROUPS];
uniform vec4 colors[STOPS];

float offset_of(int i) {
    vec4 four = offsets[i / 4];
    int lane = i - 4 * (i / 4);
    if (lane == 0)
        return four.x;
    if (lane == 1)
        return four.y;
    if (lane == 2)
        return four.z;
    return four.w;
}

float extended(float t) {
    if (extend > 1.5)
        return 1.0 - abs(2.0 * fract(0.5 * t) - 1.0);
    if (extend > 0.5)
        return fract(t);
    return clamp(t, 0.0, 1.0);
}

// The colour line at t, between the stops either side of it.
vec4 line_at(float t) {
    int count = int(stop_count + 0.5);
    if (t <= offset_of(0))
        return colors[0];
    vec4 color = colors[0];
    for (int i = 1; i < STOPS; i++) {
        if (i >= count)
            break;
        float from = offset_of(i - 1);
        float to = offset_of(i);
        if (t <= to) {
            float share = to > from ? (t - from) / (to - from) : 1.0;
            return mix(colors[i - 1], colors[i], share);
        }
        color = colors[i];
    }
    return color;
}

// Where along the colour line a point is, as two-point conical gradients
// have it: on the circle of the largest t through it whose radius is not
// negative. Below zero for none.
float conical(vec2 p, out bool found) {
    vec2 from = geometry.xy;
    vec2 to = geometry.zw;
    vec2 centers = to - from;
    float spread = radii.y - radii.x;
    vec2 off = p - from;
    float a = dot(centers, centers) - spread * spread;
    float b = dot(off, centers) + radii.x * spread;
    float c = dot(off, off) - radii.x * radii.x;
    found = false;
    if (abs(a) < 1.0e-6) {
        if (abs(b) < 1.0e-6)
            return 0.0;
        float t = c / (2.0 * b);
        found = radii.x + t * spread >= 0.0;
        return t;
    }
    float discriminant = b * b - a * c;
    if (discriminant < 0.0)
        return 0.0;
    float root = sqrt(discriminant);
    float larger = max((b + root) / a, (b - root) / a);
    float smaller = min((b + root) / a, (b - root) / a);
    if (radii.x + larger * spread >= 0.0) {
        found = true;
        return larger;
    }
    found = radii.x + smaller * spread >= 0.0;
    return smaller;
}

vec4 brush(vec2 pixel) {
    if (kind < 0.5)
        return colors[0];
    vec2 p = vec2(dot(across.xyz, vec3(pixel, 1.0)), dot(down.xyz, vec3(pixel, 1.0)));
    float t;
    if (kind < 1.5) {
        vec2 run = geometry.zw - geometry.xy;
        float length2 = dot(run, run);
        t = length2 > 0.0 ? dot(p - geometry.xy, run) / length2 : 0.0;
    } else if (kind < 2.5) {
        bool found;
        t = conical(p, found);
        if (!found)
            return vec4(0.0);
    } else {
        vec2 off = p - geometry.xy;
        // Counter-clockwise on the font's grid, up being up.
        float turned = off == vec2(0.0) ? 0.0 : degrees(atan(off.y, off.x));
        float clockwise = mod(360.0 - turned, 360.0);
        float sector = geometry.w - geometry.z;
        t = sector != 0.0 ? (clockwise - geometry.z) / sector : 0.0;
    }
    return line_at(extended(t));
}

void main() {
    vec2 pixel = origin + v_coords * area;
    float covered = 1.0;
    for (int i = 0; i < CLIPS; i++) {
        if (float(i) >= clip_count)
            break;
        vec2 inside = pixel - clip_places[i].zw;
        if (any(lessThan(inside, vec2(0.0))) || any(greaterThanEqual(inside, clip_sizes[i].xy))) {
            covered = 0.0;
        } else {
            covered *= texture2D(tex, (clip_places[i].xy + inside) / clipped).r;
        }
    }
    gl_FragColor = debug_tinted(brush(pixel) * covered * alpha);
}

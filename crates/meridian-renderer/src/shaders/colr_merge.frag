//_SAMPLED_

// A layer of a colour glyph merged down over what is under it by a
// composite mode, as far as its clips cover: what is under it drawn into
// a place of its own where the mode needs it, beside the layer and the
// clips' coverage, in the texture.

// What is drawn, in its pixels, and where its top left is in the glyph's.
uniform vec2 area;
uniform vec2 origin;
// The texture, in its pixels.
uniform vec2 size;
// Where the glyph's top left is in the texture in the layer's place, and
// in the place of what is under it; that one's z is 1 where there is one.
uniform vec2 source;
uniform vec4 backdrop;
// COLR's composite mode, by its number.
uniform float mode;
uniform float clip_count;
uniform vec4 clip_places[CLIPS];
uniform vec4 clip_sizes[CLIPS];

float lum(vec3 c) {
    return dot(c, vec3(0.3, 0.59, 0.11));
}

vec3 clip_color(vec3 c) {
    float l = lum(c);
    float n = min(min(c.r, c.g), c.b);
    float x = max(max(c.r, c.g), c.b);
    if (n < 0.0)
        c = l + (c - l) * l / (l - n);
    if (x > 1.0)
        c = l + (c - l) * (1.0 - l) / (x - l);
    return c;
}

vec3 set_lum(vec3 c, float l) {
    return clip_color(c + (l - lum(c)));
}

float sat(vec3 c) {
    return max(max(c.r, c.g), c.b) - min(min(c.r, c.g), c.b);
}

vec3 set_sat(vec3 c, float s) {
    float most = max(max(c.r, c.g), c.b);
    float least = min(min(c.r, c.g), c.b);
    if (most <= least)
        return vec3(0.0);
    return (c - least) * s / (most - least);
}

float color_dodge(float b, float s) {
    if (b == 0.0)
        return 0.0;
    if (s >= 1.0)
        return 1.0;
    return min(1.0, b / (1.0 - s));
}

float color_burn(float b, float s) {
    if (b >= 1.0)
        return 1.0;
    if (s <= 0.0)
        return 0.0;
    return 1.0 - min(1.0, (1.0 - b) / s);
}

float hard_light(float b, float s) {
    return s <= 0.5 ? b * 2.0 * s : b + (2.0 * s - 1.0) - b * (2.0 * s - 1.0);
}

float soft_light(float b, float s) {
    if (s <= 0.5)
        return b - (1.0 - 2.0 * s) * b * (1.0 - b);
    float d = b <= 0.25 ? ((16.0 * b - 12.0) * b + 4.0) * b : sqrt(b);
    return b + (2.0 * s - 1.0) * (d - b);
}

// The blend of the colours, unpremultiplied, as the W3C's compositing
// and blending gives it for modes 13 up.
vec3 blended(vec3 b, vec3 s, int m) {
    if (m == 13)
        return b + s - b * s;
    if (m == 14)
        return vec3(hard_light(s.r, b.r), hard_light(s.g, b.g), hard_light(s.b, b.b));
    if (m == 15)
        return min(b, s);
    if (m == 16)
        return max(b, s);
    if (m == 17)
        return vec3(color_dodge(b.r, s.r), color_dodge(b.g, s.g), color_dodge(b.b, s.b));
    if (m == 18)
        return vec3(color_burn(b.r, s.r), color_burn(b.g, s.g), color_burn(b.b, s.b));
    if (m == 19)
        return vec3(hard_light(b.r, s.r), hard_light(b.g, s.g), hard_light(b.b, s.b));
    if (m == 20)
        return vec3(soft_light(b.r, s.r), soft_light(b.g, s.g), soft_light(b.b, s.b));
    if (m == 21)
        return abs(b - s);
    if (m == 22)
        return b + s - 2.0 * b * s;
    if (m == 23)
        return b * s;
    if (m == 24)
        return set_lum(set_sat(s, sat(b)), lum(b));
    if (m == 25)
        return set_lum(set_sat(b, sat(s)), lum(b));
    if (m == 26)
        return set_lum(s, lum(b));
    return set_lum(b, lum(s));
}

// s over b by mode m, both premultiplied.
vec4 composed(vec4 s, vec4 b, int m) {
    // Porter and Duff's: how much of each is kept.
    vec2 kept;
    if (m == 0)
        kept = vec2(0.0, 0.0);
    else if (m == 1)
        kept = vec2(1.0, 0.0);
    else if (m == 2)
        kept = vec2(0.0, 1.0);
    else if (m == 3)
        kept = vec2(1.0, 1.0 - s.a);
    else if (m == 4)
        kept = vec2(1.0 - b.a, 1.0);
    else if (m == 5)
        kept = vec2(b.a, 0.0);
    else if (m == 6)
        kept = vec2(0.0, s.a);
    else if (m == 7)
        kept = vec2(1.0 - b.a, 0.0);
    else if (m == 8)
        kept = vec2(0.0, 1.0 - s.a);
    else if (m == 9)
        kept = vec2(b.a, 1.0 - s.a);
    else if (m == 10)
        kept = vec2(1.0 - b.a, s.a);
    else if (m == 11)
        kept = vec2(1.0 - b.a, 1.0 - s.a);
    else if (m == 12)
        return min(s + b, vec4(1.0));
    else {
        vec3 sc = s.a > 0.0 ? s.rgb / s.a : vec3(0.0);
        vec3 bc = b.a > 0.0 ? b.rgb / b.a : vec3(0.0);
        vec3 mixed = s.rgb * (1.0 - b.a) + b.rgb * (1.0 - s.a)
            + s.a * b.a * clamp(blended(bc, sc, m), 0.0, 1.0);
        return vec4(mixed, s.a + b.a - s.a * b.a);
    }
    return s * kept.x + b * kept.y;
}

void main() {
    vec2 pixel = origin + v_coords * area;
    vec4 s = texture2D(tex, (source + pixel) / size);
    vec4 b = backdrop.z > 0.5 ? texture2D(tex, (backdrop.xy + pixel) / size) : vec4(0.0);
    float covered = 1.0;
    for (int i = 0; i < CLIPS; i++) {
        if (float(i) >= clip_count)
            break;
        vec2 inside = pixel - clip_places[i].zw;
        if (any(lessThan(inside, vec2(0.0))) || any(greaterThanEqual(inside, clip_sizes[i].xy))) {
            covered = 0.0;
        } else {
            covered *= texture2D(tex, (clip_places[i].xy + inside) / size).r;
        }
    }
    vec4 merged = composed(s, b, int(mode + 0.5));
    gl_FragColor = debug_tinted(mix(b, merged, covered) * alpha);
}

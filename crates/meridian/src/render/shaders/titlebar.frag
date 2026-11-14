//_SHAPE_

// The bar as laid out, in logical pixels, and how many of them one pixel
// drawn covers.
uniform vec2 bar_size;
uniform float pixel;
// Of the top corners.
uniform float radius;
// Premultiplied.
uniform vec4 background;
// Where each button's middle is across the bar; below zero when it has none.
uniform float close;
uniform float maximize;
uniform float minimize;
uniform float maximized;
// For close, maximize and minimize: 1 where the icon theme has no icon for
// the button, which then gets a glyph drawn here.
uniform vec3 glyphs;
// How wide a button's circle is, and how large its symbol.
uniform float circle;
uniform float symbol;
// For close, maximize and minimize, premultiplied: each circle, the line
// inside its edge, and its symbol.
uniform vec4 fills[3];
uniform vec4 rims[3];
uniform vec4 symbols[3];

//_COVERAGE_

// How much of a pixel a shape covers, from how far outside it the pixel's
// middle is, in logical pixels.
float fill(float distance) {
    return clamp(0.5 - distance / pixel, 0.0, 1.0);
}

float segment(vec2 p, vec2 a, vec2 b) {
    vec2 pa = p - a;
    vec2 ba = b - a;
    return length(pa - ba * clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0));
}

// Signed: negative inside.
float box(vec2 p, vec2 low, vec2 high) {
    vec2 d = abs(p - (low + high) * 0.5) - (high - low) * 0.5;
    return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0);
}

vec4 over(vec4 top, vec4 under) {
    return top + under * (1.0 - top.a);
}

// Glyphs in a 16 px box, as symbolic icons are.
float glyph(vec2 q, float kind) {
    if (kind < 0.5) {
        return min(segment(q, vec2(4.5), vec2(11.5)),
                   segment(q, vec2(11.5, 4.5), vec2(4.5, 11.5))) - 0.75;
    }
    if (kind < 1.5) {
        if (maximized > 0.5) {
            float front = abs(box(q, vec2(4.5, 6.5), vec2(9.5, 11.5))) - 0.5;
            float back = min(segment(q, vec2(6.5, 4.5), vec2(11.5, 4.5)),
                             segment(q, vec2(11.5, 4.5), vec2(11.5, 9.5))) - 0.5;
            return min(front, back);
        }
        return abs(box(q, vec2(4.5), vec2(11.5))) - 0.5;
    }
    return box(q, vec2(4.0, 10.0), vec2(12.0, 11.5));
}

vec4 button(vec4 under, vec2 p, float center, float kind, float glyphed,
            vec4 inside, vec4 rim, vec4 ink) {
    if (center < 0.0)
        return under;
    vec2 middle = vec2(center, bar_size.y * 0.5);
    float edge = length(p - middle) - circle * 0.5;
    vec4 color = over(inside * fill(edge), under);
    color = over(rim * (fill(edge) - fill(edge + 1.0)), color);
    if (glyphed < 0.5)
        return color;
    // The glyph's box scaled to the symbol's size.
    float scale = symbol / 16.0;
    float shape = glyph((p - middle) / scale + 8.0, kind) * scale;
    return over(ink * fill(shape), color);
}

void main() {
    vec2 p = v_coords * bar_size;
    vec4 color = background
        * coverage(p / pixel, bar_size / pixel, vec4(radius, radius, 0.0, 0.0) / pixel);
    color = button(color, p, close, 0.0, glyphs.x, fills[0], rims[0], symbols[0]);
    color = button(color, p, maximize, 1.0, glyphs.y, fills[1], rims[1], symbols[1]);
    color = button(color, p, minimize, 2.0, glyphs.z, fills[2], rims[2], symbols[2]);
    color = color * alpha;

    gl_FragColor = debug_tinted(color);
}

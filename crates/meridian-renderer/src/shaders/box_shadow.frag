//_SHAPE_

// Premultiplied.
uniform vec4 color;
// What is drawn, in its pixels.
uniform vec2 area;
// The rounded rectangle casting the shadow, and the shape it casts, grown
// or shrunk by the spread and moved by the offset, from the top left of
// what is drawn.
uniform vec2 shape_origin;
uniform vec2 shape_size;
uniform vec4 shape_radii;
uniform vec2 cast_origin;
uniform vec2 cast_size;
uniform vec4 cast_radii;
// The blur's standard deviation across and down, the pixel's own width
// taken in.
uniform vec2 deviation;
// Above 0.5, the shadow falls inside the rectangle, around the cast shape.
uniform float inset;

//_COVERAGE_

//_ERFC_

// Deviations past which a Gaussian leaves less than a byte of alpha.
const float REACH = 4.0;
// Rows each bent end of an edge is summed in.
const int STEPS = 8;

// A Gaussian of deviation 1's share below z.
float below(float z) {
    return 0.5 * erfc(-0.70710678 * z);
}

// How much of the blur around p lies left of the stretch of an edge from
// row lo to row hi, where it bends round a corner of radius r centred on
// row middle: in from side, by bend's sign, as far as r at the end. Summed
// row by row, each weighed by its share of the blur down, over only the
// rows the blur reaches.
float bent(vec2 p, float side, float bend, float lo, float hi, float middle, float r) {
    float from = max(lo, p.y - REACH * deviation.y);
    float to = min(hi, p.y + REACH * deviation.y);
    if (from >= to)
        return 0.0;
    float near_x = side + bend * r;
    float edge_lo = min(near_x, side);
    float edge_hi = max(near_x, side);
    float rows = below((to - p.y) / deviation.y) - below((from - p.y) / deviation.y);
    if (edge_hi < p.x - REACH * deviation.x)
        return 0.0;
    if (edge_lo > p.x + REACH * deviation.x)
        return rows;
    float step = (to - from) / float(STEPS);
    float last = below((from - p.y) / deviation.y);
    float sum = 0.0;
    for (int i = 0; i < STEPS; i++) {
        float row = from + (float(i) + 1.0) * step;
        float next = below((row - p.y) / deviation.y);
        float d = row - 0.5 * step - middle;
        float x = side + bend * (r - sqrt(max(r * r - d * d, 0.0)));
        sum += (next - last) * below((x - p.x) / deviation.x);
        last = next;
    }
    return sum;
}

// How much of the blur around p lies left of one side of a rounded
// rectangle, from top to bottom, bent in at each end by the corners'
// radii: exactly where the side runs straight, row by row where it bends.
float left_of(vec2 p, float side, float bend, float top, float bottom, float r_top, float r_bottom) {
    float straight = below((side - p.x) / deviation.x)
        * (below((bottom - r_bottom - p.y) / deviation.y) - below((top + r_top - p.y) / deviation.y));
    return straight
        + bent(p, side, bend, top, top + r_top, top + r_top, r_top)
        + bent(p, side, bend, bottom - r_bottom, bottom, bottom - r_bottom, r_bottom);
}

// How much of a rounded rectangle the blur around p takes in: what lies
// left of its right side less what lies left of its left side. Its radii
// are held to half its shorter side, as coverage holds them.
float blurred(vec2 p, vec2 origin, vec2 size, vec4 radii) {
    if (size.x <= 0.0 || size.y <= 0.0)
        return 0.0;
    vec4 r = min(radii, vec4(0.5 * min(size.x, size.y)));
    float top = origin.y;
    float bottom = origin.y + size.y;
    float right = left_of(p, origin.x + size.x, -1.0, top, bottom, r.y, r.z);
    float left = left_of(p, origin.x, 1.0, top, bottom, r.x, r.w);
    return clamp(right - left, 0.0, 1.0);
}

// As CSS's box-shadow: an outer shadow shows only outside the rectangle,
// so that a translucent one shows no shadow through it; an inner one only
// inside it, where the cast shape does not cover.
void main() {
    vec2 p = v_coords * area;
    float shape = coverage(p - shape_origin, shape_size, shape_radii);
    float shadow;
    if (inset > 0.5)
        shadow = shape * (1.0 - blurred(p, cast_origin, cast_size, cast_radii));
    else if (shape >= 1.0)
        shadow = 0.0;
    else
        shadow = (1.0 - shape) * blurred(p, cast_origin, cast_size, cast_radii);

    gl_FragColor = debug_tinted(color * alpha * shadow);
}

//_SHAPE_

// Premultiplied.
uniform vec4 color;
// In the pixels it is drawn to: the square it is drawn in, the radius of
// the middle of its ring and the ring's width.
uniform vec2 shape_size;
uniform float radius;
uniform float width;
// Where the arc ends and starts, clockwise from the right, in radians from
// 0 to 2 pi: it runs clockwise from its end to its start.
uniform vec2 arc;

const float TAU = 6.28318530718;
// How much the ring under the arc shows.
const float RING = 0.15;

float stroked(float away) {
    return clamp(width * 0.5 - away + 0.5, 0.0, 1.0);
}

vec2 on_ring(float angle) {
    return radius * vec2(cos(angle), sin(angle));
}

void main() {
    vec2 point = v_coords * shape_size - shape_size * 0.5;
    float from_ring = abs(length(point) - radius);
    float ring = stroked(from_ring);
    float angle = mod(atan(point.y, point.x) + TAU, TAU);
    float length_of_arc = mod(arc.y - arc.x + TAU, TAU);
    // Its ends are round.
    float from_arc = mod(angle - arc.x + TAU, TAU) <= length_of_arc
        ? from_ring
        : min(distance(point, on_ring(arc.x)), distance(point, on_ring(arc.y)));
    float drawn = stroked(from_arc);
    float shown = drawn + (1.0 - drawn) * ring * RING;

    gl_FragColor = debug_tinted(color * alpha * shown);
}

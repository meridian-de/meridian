//_SHAPE_

// Premultiplied, at its start, shading into bottom at its end, along
// direction: from its top edge to its bottom one when that is (0, 1).
uniform vec4 color;
uniform vec4 bottom;
uniform vec2 direction;
// In the pixels it is drawn to.
uniform vec2 shape_size;
uniform vec4 radii;
// Hollowed, the shape less itself moved in from its left, top, right and
// bottom by these pixels and rounded by inner_radii: a rim.
uniform float hollow;
uniform vec4 inset;
uniform vec4 inner_radii;

//_COVERAGE_

void main() {
    vec2 point = v_coords * shape_size;
    float covered = coverage(point, shape_size, radii);
    if (hollow > 0.5) {
        vec2 inner = shape_size - inset.xy - inset.zw;
        covered *= 1.0 - coverage(point - inset.xy, inner, inner_radii);
    }
    // How far along direction from the corner it starts at to the one it
    // ends at.
    float span = abs(direction.x) * shape_size.x + abs(direction.y) * shape_size.y;
    float along = dot(point - 0.5 * shape_size, direction) / max(span, 0.001) + 0.5;
    vec4 painted = mix(color, bottom, clamp(along, 0.0, 1.0));
    vec4 shaded = painted * alpha * covered;

    gl_FragColor = debug_tinted(shaded);
}

//_SHAPE_

// Premultiplied.
uniform vec4 color;
// In the pixels it is drawn to.
uniform vec2 shape_size;
uniform vec4 radii;
// Hollowed, the shape less itself moved in from its left, top, right and
// bottom by these pixels and rounded by inner_radii: a rim, or a shine
// along one side.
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
    vec4 shaded = color * alpha * covered;

    gl_FragColor = debug_tinted(shaded);
}

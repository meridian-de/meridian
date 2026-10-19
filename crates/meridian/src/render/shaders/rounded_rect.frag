//_SHAPE_

// Premultiplied, at its top edge, shading into bottom at its bottom one.
uniform vec4 color;
uniform vec4 bottom;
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
    vec4 painted = mix(color, bottom, clamp(v_coords.y, 0.0, 1.0));
    vec4 shaded = painted * alpha * covered;

    gl_FragColor = debug_tinted(shaded);
}

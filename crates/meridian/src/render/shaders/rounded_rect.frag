//_SHAPE_

// Premultiplied.
uniform vec4 color;
// In the pixels it is drawn to.
uniform vec2 shape_size;
uniform vec4 radii;

//_COVERAGE_

void main() {
    vec4 shaded = color * alpha * coverage(v_coords * shape_size, shape_size, radii);

    gl_FragColor = debug_tinted(shaded);
}

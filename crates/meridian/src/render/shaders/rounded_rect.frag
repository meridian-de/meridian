precision highp float;

varying vec2 v_coords;
uniform float alpha;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

// Premultiplied.
uniform vec4 color;
// In the pixels it is drawn to.
uniform vec2 shape_size;
uniform vec4 radii;

//_COVERAGE_

void main() {
    vec4 shaded = color * alpha * coverage(v_coords * shape_size, shape_size, radii);

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        shaded = vec4(0.0, 0.2, 0.0, 0.2) + shaded * 0.8;
#endif

    gl_FragColor = shaded;
}

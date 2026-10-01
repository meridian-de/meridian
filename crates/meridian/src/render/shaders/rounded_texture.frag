//_SAMPLED_

// From texture coordinates to pixels from the shape's top left.
uniform mat3 to_shape;
uniform vec2 shape_size;
uniform vec4 radii;

//_COVERAGE_

#if defined(CONVERT)
//_COLOR_
#endif

vec4 texel(vec2 coords) {
    vec4 color = texture2D(tex, coords);
#if defined(NO_ALPHA)
    color = vec4(color.rgb, 1.0);
#endif
#if defined(CONVERT)
    color = convert(color);
#endif
    return color;
}

void main() {
    vec4 color = texel(v_coords);
    vec2 p = (to_shape * vec3(v_coords, 1.0)).xy;
    // Only the corners are cut: a surface reaching out of the shape, a
    // menu, is drawn whole past it.
    bool inside = all(greaterThanEqual(p, vec2(0.0))) && all(lessThanEqual(p, shape_size));
    color = color * (inside ? coverage(p, shape_size, radii) : 1.0);
    color = color * alpha;

    gl_FragColor = debug_tinted(color);
}

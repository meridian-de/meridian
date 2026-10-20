//_SAMPLED_

// From texture coordinates to pixels from the shape's top left.
uniform mat3 to_shape;
uniform vec2 shape_size;
uniform vec4 radii;
// How far in from the shape's left and right what reaches past them fades
// out, in pixels; 0 for not at all.
uniform vec2 fade;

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
    vec2 ramp = clamp(vec2(p.x, shape_size.x - p.x) / max(fade, vec2(1e-6)), 0.0, 1.0);
    color = color * mix(1.0, ramp.x, step(1e-6, fade.x)) * mix(1.0, ramp.y, step(1e-6, fade.y));
    color = color * alpha;

    gl_FragColor = debug_tinted(color);
}

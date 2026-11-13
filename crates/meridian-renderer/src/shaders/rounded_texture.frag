//_SAMPLED_

// From texture coordinates to pixels from the shape's top left.
uniform mat3 to_shape;
uniform vec2 shape_size;
uniform vec4 radii;
// How far in from the shape's left, right, top and bottom what reaches past
// them fades out, in pixels; 0 for not at all.
uniform vec4 fade;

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
    // menu, is drawn whole past it. A pixel the shape's edge passes
    // through is the shape's to cover, its middle on either side: one just
    // past it, as when the edge falls on its middle, drawn whole would run
    // a line of the surface square past the corners.
    bool inside = all(greaterThanEqual(p, vec2(-0.5))) && all(lessThanEqual(p, shape_size + 0.5));
    color = color * (inside ? coverage(p, shape_size, radii) : 1.0);
    vec4 ramp = clamp(
        vec4(p.x, shape_size.x - p.x, p.y, shape_size.y - p.y) / max(fade, vec4(1e-6)), 0.0, 1.0);
    vec4 faded = mix(vec4(1.0), ramp, step(vec4(1e-6), fade));
    color = color * (faded.x * faded.y * faded.z * faded.w);
    color = color * alpha;

    gl_FragColor = debug_tinted(color);
}

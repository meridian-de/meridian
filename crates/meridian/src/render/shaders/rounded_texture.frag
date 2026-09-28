#version 100

//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

// From texture coordinates to pixels from the shape's top left, and back.
uniform mat3 to_shape;
uniform mat3 from_shape;
uniform vec2 shape_size;
uniform vec4 radii;
// 1 when the client draws its window's shadow around it, to be bent round
// the corners cut.
uniform float shadowed;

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

// What the client drew at p, a point in the shape's pixels; nothing past
// its buffer.
vec4 drawn_at(vec2 p) {
    vec2 coords = (from_shape * vec3(p, 1.0)).xy;
    if (any(lessThan(coords, vec2(0.0))) || any(greaterThan(coords, vec2(1.0))))
        return vec4(0.0);
    return texel(coords);
}

void main() {
    vec4 color = texel(v_coords);
    vec2 p = (to_shape * vec3(v_coords, 1.0)).xy;
    // Only the corners are cut: what a client draws around its window, its
    // shadow, is kept.
    bool inside = all(greaterThanEqual(p, vec2(0.0))) && all(lessThanEqual(p, shape_size));
    float covered = inside ? coverage(p, shape_size, radii) : 1.0;
    color = color * covered;
    if (shadowed > 0.5) {
        // Past the curve of a corner cut, the client's square shadow would
        // show round it: there, its shadow is taken as far out from the
        // straight edges beside the corner, more of the nearer one.
        vec2 half_size = shape_size * 0.5;
        vec2 q = p - half_size;
        float radius = q.x < 0.0 ? (q.y < 0.0 ? radii.x : radii.w) : (q.y < 0.0 ? radii.y : radii.z);
        vec2 out_of_curve = abs(q) - (half_size - radius);
        if (radius > 0.0 && out_of_curve.x > 0.0 && out_of_curve.y > 0.0) {
            float beyond = max(length(out_of_curve) - radius, 0.0);
            vec2 side = sign(q);
            vec2 beside_x = half_size + side * vec2(half_size.x + beyond, half_size.y - radius);
            vec2 beside_y = half_size + side * vec2(half_size.x - radius, half_size.y + beyond);
            float toward_y = atan(out_of_curve.y, out_of_curve.x) / 1.5707964;
            vec4 shadow = mix(drawn_at(beside_x), drawn_at(beside_y), toward_y);
            float kept = inside ? covered : 0.0;
            color = (inside ? color : vec4(0.0)) + shadow * (1.0 - kept);
        }
    }
    color = color * alpha;

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    gl_FragColor = color;
}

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

// From texture coordinates to pixels from the shape's top left.
uniform mat3 to_shape;
uniform vec2 shape_size;
uniform vec4 radii;

//_COVERAGE_

#if defined(CONVERT)
//_COLOR_
#endif

void main() {
    vec4 color = texture2D(tex, v_coords);
#if defined(NO_ALPHA)
    color = vec4(color.rgb, 1.0);
#endif
#if defined(CONVERT)
    color = convert(color);
#endif
    vec2 p = (to_shape * vec3(v_coords, 1.0)).xy;
    // Only the corners are cut: what a client draws around its window, its
    // shadow, is kept.
    bool inside = all(greaterThanEqual(p, vec2(0.0))) && all(lessThanEqual(p, shape_size));
    color = color * alpha * (inside ? coverage(p, shape_size, radii) : 1.0);

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    gl_FragColor = color;
}

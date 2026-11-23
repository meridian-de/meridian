// A premultiplied colour moved by up to half a step of the target, by
// noise that depends on the pixel alone, so that smooth gradients do not
// band. The alpha is left as it is.
uniform float dither_step;

vec4 dithered(vec4 color) {
    float noise = fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))));
    vec3 moved = color.rgb + (noise - 0.5) * dither_step;
    return vec4(clamp(moved, 0.0, color.a), color.a);
}

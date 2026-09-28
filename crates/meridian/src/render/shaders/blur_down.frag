//_SAMPLED_

// One texel of the texture halved.
uniform vec2 texel;

//_FIRST_

// Kept inside the texture, which repeats past its edges. What is drawn is
// encoded; the blur is of light, so the first pass takes it there.
vec4 at(vec2 coords) {
    vec4 color = texture2D(tex, clamp(coords, texel * 0.5, 1.0 - texel * 0.5));
#if defined(FIRST)
    if (color.a > 0.0)
        color = vec4(pow(color.rgb / color.a, vec3(2.2)) * color.a, color.a);
#endif
    return color;
}

// Each sample lands between four texels, so that a few spread each over
// sixteen.
void main() {
    vec2 across = vec2(texel.x, -texel.y);
    vec4 sum = at(v_coords) * 4.0
        + at(v_coords - texel) + at(v_coords + texel)
        + at(v_coords - across) + at(v_coords + across);
    gl_FragColor = sum / 8.0 * alpha;
}

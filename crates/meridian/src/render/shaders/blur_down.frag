//_SAMPLED_

//_LIGHT_

// One texel of the texture being halved, in its coordinates.
uniform vec2 texel;
// How far out the points around the pixel are, as a share of a texel: less
// than one blurs less.
uniform float spread;

//_FIRST_

// A point of the texture, kept half a texel inside it, which repeats past
// its edges. The first pass reads what was drawn, encoded, and takes it to
// light, which the rest of the chain holds.
vec4 at(vec2 coords) {
    vec4 color = texture2D(tex, clamp(coords, texel * 0.5, 1.0 - texel * 0.5));
#if defined(FIRST)
    color = to_light(color);
#endif
    return color;
}

// Half of each pixel is the point under it, the rest four points each
// between four texels, one along each diagonal.
void main() {
    vec2 apart = texel * spread;
    vec2 across = vec2(apart.x, -apart.y);
    vec4 sum = 4.0 * at(v_coords)
        + at(v_coords - apart) + at(v_coords + apart)
        + at(v_coords - across) + at(v_coords + across);
    gl_FragColor = sum / 8.0 * alpha;
}

//_SAMPLED_

// One texel of the texture doubled.
uniform vec2 texel;

vec4 at(vec2 coords) {
    return texture2D(tex, clamp(coords, texel * 0.5, 1.0 - texel * 0.5));
}

// Spreads each texel over its neighbours as it is doubled: a ring around
// the pixel, closer along the diagonals.
void main() {
    vec2 half_texel = texel * 0.5;
    vec4 sum = at(v_coords + vec2(-texel.x, 0.0)) + at(v_coords + vec2(texel.x, 0.0))
        + at(v_coords + vec2(0.0, -texel.y)) + at(v_coords + vec2(0.0, texel.y))
        + 2.0 * (at(v_coords + vec2(-half_texel.x, -half_texel.y))
            + at(v_coords + vec2(half_texel.x, -half_texel.y))
            + at(v_coords + vec2(-half_texel.x, half_texel.y))
            + at(v_coords + vec2(half_texel.x, half_texel.y)));
    gl_FragColor = sum / 12.0 * alpha;
}

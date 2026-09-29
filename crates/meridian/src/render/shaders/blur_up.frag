//_SAMPLED_

// One texel of the texture being doubled, in its coordinates.
uniform vec2 texel;

vec4 at(vec2 coords) {
    return texture2D(tex, clamp(coords, texel * 0.5, 1.0 - texel * 0.5));
}

// Each texel spread over its neighbours as it is doubled: a ring around
// the pixel, the points along the diagonals nearer and weighing twice.
void main() {
    vec2 near = texel * 0.5;
    vec4 sides = at(v_coords + vec2(-texel.x, 0.0)) + at(v_coords + vec2(texel.x, 0.0))
        + at(v_coords + vec2(0.0, -texel.y)) + at(v_coords + vec2(0.0, texel.y));
    vec4 corners = at(v_coords + vec2(-near.x, -near.y)) + at(v_coords + vec2(near.x, -near.y))
        + at(v_coords + vec2(-near.x, near.y)) + at(v_coords + vec2(near.x, near.y));
    gl_FragColor = (sides + 2.0 * corners) / 12.0 * alpha;
}

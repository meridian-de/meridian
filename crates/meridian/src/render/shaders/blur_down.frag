//_SAMPLED_

// One texel of the texture halved.
uniform vec2 texel;

// Kept inside the texture, which repeats past its edges.
vec4 at(vec2 coords) {
    return texture2D(tex, clamp(coords, texel * 0.5, 1.0 - texel * 0.5));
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

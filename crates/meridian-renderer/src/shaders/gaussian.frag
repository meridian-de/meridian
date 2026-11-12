//_SAMPLED_

//_LIGHT_

//_ERFC_

// One texel of the texture read, in its coordinates, and the way across it
// this pass blurs.
uniform vec2 texel;
uniform vec2 axis;
// The blur's standard deviation, in texels, at most a third of MOST_TAPS.
uniform float deviation;

// Texels either side of a pixel the blur takes in at most.
const int MOST_TAPS = 24;

vec4 at(vec2 coords) {
    vec4 color = texture2D(tex, coords);
#if defined(FIRST)
    color = to_light(color);
#endif
    return color;
}

// One direction of a Gaussian blur: each texel weighed by the Gaussian's
// share between its edges, the shares of the texels it reaches making up
// all of it, so that what is the same all round stays as it is. A first
// pass takes the picture as drawn into light. What lies past the
// texture's edge is its edge, which is clear.
void main() {
    float reach = min(ceil(3.0 * deviation), float(MOST_TAPS));
    float across = deviation * 1.41421356;
    float near = erfc((reach + 0.5) / across);
    vec4 sum = vec4(0.0);
    float total = 0.0;
    for (int i = 0; i <= 2 * MOST_TAPS; i++) {
        float along = float(i) - reach;
        if (along > reach)
            break;
        float far = erfc(-(along + 0.5) / across);
        float share = 0.5 * (far - near);
        sum += share * at(v_coords + axis * texel * along);
        total += share;
        near = far;
    }
    gl_FragColor = sum / total * alpha;
}

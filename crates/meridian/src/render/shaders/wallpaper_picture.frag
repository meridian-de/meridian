//_SAMPLED_

// One texel of the picture.
uniform vec2 texel;
// How many texels an output pixel covers, across and down.
uniform vec2 footprint;
// 1.0 when the picture repeats, else its edges stretch on past it.
uniform float tiled;

vec4 at(vec2 coords) {
    if (tiled > 0.5)
        return texture2D(tex, fract(coords));
    return texture2D(tex, clamp(coords, texel * 0.5, 1.0 - texel * 0.5));
}

// A picture drawn smaller is averaged over each pixel's footprint: each
// sample lands between texels and so takes in two across and two down.
void main() {
    vec2 taps = clamp(ceil(footprint / 2.0), 1.0, 8.0);
    vec2 stride = footprint * texel / taps;
    vec2 start = v_coords - stride * (taps - 1.0) / 2.0;
    vec4 sum = vec4(0.0);
    for (int y = 0; y < 8; y++) {
        if (float(y) >= taps.y)
            break;
        for (int x = 0; x < 8; x++) {
            if (float(x) >= taps.x)
                break;
            sum += at(start + stride * vec2(float(x), float(y)));
        }
    }
    gl_FragColor = sum / (taps.x * taps.y) * alpha;
}

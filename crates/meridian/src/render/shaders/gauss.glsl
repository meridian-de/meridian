// Pixels either side of a pixel that a blur takes in at most: three
// deviations of the widest look, at the largest scale it is baked at.
const int MOST_REACH = MOST_REACH_VALUE;

// Each pixel's share of each layer's Gaussian by how many pixels it is
// from the one blurred, the same for every pixel: the two layers' shares
// at 2i in xy of the i-th, at 2i + 1 in zw. None past a layer's reach.
uniform vec4 weights[WEIGHTS_VALUE];
// How far the wider of the two blurs reaches, in pixels.
uniform float reach;

vec2 weight(int away) {
    vec4 pair = weights[away / 2];
    return away - away / 2 * 2 == 0 ? pair.xy : pair.zw;
}

// What a blurred texture holds at p, its pixels centred on whole numbers
// and a half, `along` pixels down `axis`: for each of two layers, the sum
// of the texture's first two channels weighted by its Gaussian. The
// texture's edge pixels stand for what is past it, which is clear.
vec2 blurred(vec2 p, vec2 axis, float image) {
    vec2 sum = vec2(0.0);
    for (int i = 0; i <= 2 * MOST_REACH; i++) {
        float along = float(i) - reach;
        if (along > reach)
            break;
        vec2 at = (floor(p) + 0.5 + axis * along) / image;
        vec2 layers = texture2D(tex, clamp(at, 0.5 / image, 1.0 - 0.5 / image)).rg;
        sum += layers * weight(int(abs(along)));
    }
    return sum;
}

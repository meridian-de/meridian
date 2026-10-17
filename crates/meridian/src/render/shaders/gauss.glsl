// Pixels either side of a pixel that a blur takes in at most: three
// deviations of the widest look, at the largest scale it is baked at.
const int MOST_REACH = MOST_REACH_VALUE;

// The complementary error function, to within 1.2e-7 (Numerical Recipes'
// Chebyshev fit), which is far finer than a byte of alpha.
float erfc(float x) {
    float z = abs(x);
    float t = 1.0 / (1.0 + 0.5 * z);
    float polynomial = -1.26551223 + t * (1.00002368 + t * (0.37409196 + t * (0.09678418
        + t * (-0.18628806 + t * (0.27886807 + t * (-1.13520398 + t * (1.48851587
        + t * (-0.82215223 + t * 0.17087277))))))));
    float value = t * exp(-z * z + polynomial);
    return x >= 0.0 ? value : 2.0 - value;
}

// What a blurred texture holds at p, its pixels centred on whole numbers
// and a half, `along` pixels down `axis`: for each of two layers with
// their own deviations, the sum of the texture's first two channels
// weighted by a Gaussian. The texture's edge pixels stand for what is past
// it, which is clear.
vec2 blurred(vec2 p, vec2 axis, vec2 deviation, float image) {
    vec2 reach = min(ceil(3.0 * deviation), float(MOST_REACH));
    float most = max(reach.x, reach.y);
    vec2 across = deviation * sqrt(2.0);
    // Each pixel's share of a Gaussian is what lies between its edges; its
    // far edge is the next one's near edge.
    vec2 near = vec2(erfc((most + 0.5) / across.x), erfc((most + 0.5) / across.y));
    vec2 sum = vec2(0.0);
    for (int i = 0; i <= 2 * MOST_REACH; i++) {
        float along = float(i) - most;
        if (along > most)
            break;
        vec2 far = vec2(erfc(-(along + 0.5) / across.x), erfc(-(along + 0.5) / across.y));
        vec2 share = 0.5 * (far - near);
        near = far;
        vec2 at = (floor(p) + 0.5 + axis * along) / image;
        vec2 layers = texture2D(tex, clamp(at, 0.5 / image, 1.0 - 0.5 / image)).rg;
        vec2 taken = vec2(
            abs(along) <= reach.x ? share.x : 0.0,
            abs(along) <= reach.y ? share.y : 0.0
        );
        sum += layers * taken;
    }
    return sum;
}

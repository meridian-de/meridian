precision highp float;

varying vec2 v_coords;
uniform float alpha;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

// The square image, and the frame in its middle, in pixels of the image.
uniform float image;
uniform float margin;
uniform float frame;
uniform float radius;
// Each blurred copy of the frame's shape: how far it is grown, the standard
// deviation of its blur, and how dark it is.
uniform vec3 first;
uniform vec3 second;
// How dark a sharp line one pixel wide around the frame is.
uniform float outline;

//_COVERAGE_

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

// The share of a Gaussian over the whole pixel k away.
float weight(float k, float deviation) {
    float across = deviation * sqrt(2.0);
    return 0.5 * (erfc(-(k + 0.5) / across) - erfc(-(k - 0.5) / across));
}

// The frame's shape grown by the layer's spread, its radius with it.
float shape(vec2 p, vec3 layer) {
    float side = frame + 2.0 * layer.x;
    float bent = max(radius + layer.x, 0.0);
    return coverage(p - vec2(margin - layer.x), vec2(side), vec4(bent));
}

// Pixels either side of a pixel that the blur takes in at most: three
// deviations of the widest look, at the largest scale it is baked at.
const int MOST_REACH = MOST_REACH_VALUE;

float blurred(vec2 p, vec3 layer) {
    float reach = min(ceil(3.0 * layer.y), float(MOST_REACH));
    float sum = 0.0;
    for (int j = 0; j <= 2 * MOST_REACH; j++) {
        float down = float(j) - reach;
        if (down > reach)
            break;
        float across_weight = weight(down, layer.y);
        for (int k = 0; k <= 2 * MOST_REACH; k++) {
            float across = float(k) - reach;
            if (across > reach)
                break;
            sum += shape(p + vec2(across, down), layer) * weight(across, layer.y) * across_weight;
        }
    }
    return sum;
}

// What each pixel lets through of what is under it, but for the window
// itself: nothing is drawn under it, so a translucent one shows no slab.
void main() {
    vec2 p = v_coords * image;
    float kept = (1.0 - first.z * blurred(p, first)) * (1.0 - second.z * blurred(p, second));
    float window = coverage(p - vec2(margin), vec2(frame), vec4(radius));
    float line = coverage(p - vec2(margin - 1.0), vec2(frame + 2.0), vec4(radius + 1.0)) - window;
    float shadow = 1.0 - kept * (1.0 - outline * line);
    vec4 color = vec4(0.0, 0.0, 0.0, clamp(shadow * (1.0 - window), 0.0, 1.0)) * alpha;

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    gl_FragColor = color;
}

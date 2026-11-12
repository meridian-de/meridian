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

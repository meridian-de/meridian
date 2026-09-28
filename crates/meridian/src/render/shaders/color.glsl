// A surface's colours, from the space it says it is in to the output's:
// sRGB primaries on a display of gamma 2.2.

// The source's transfer function, numbered as color-management-v1 names it
// (100 for a pure power), and its exponent.
uniform float tf;
uniform float tf_power;
// Minimum, maximum and reference white luminance, in cd/m², of the source
// and of the output.
uniform vec3 source_lum;
uniform vec3 output_lum;
// From the source's linear RGB to the output's.
uniform mat3 to_output;

bool is(float code) {
    return abs(tf - code) < 0.5;
}

float pq(float e) {
    const float m1 = 0.1593017578125;
    const float m2 = 78.84375;
    const float c1 = 0.8359375;
    const float c2 = 18.8515625;
    const float c3 = 18.6875;
    float p = pow(max(e, 0.0), 1.0 / m2);
    return pow(max(p - c1, 0.0) / (c2 - c3 * p), 1.0 / m1);
}

float srgb(float e) {
    return e <= 0.04045 ? e / 12.92 : pow((e + 0.055) / 1.055, 2.4);
}

// The light a value stands for, in cd/m².
vec3 light(vec3 e) {
    float low = source_lum.x;
    float high = source_lum.y;
    if (is(11.0))
        return 10000.0 * vec3(pq(e.r), pq(e.g), pq(e.b));
    if (is(1.0)) {
        // BT.1886, from the display's black and white.
        float white = pow(high, 1.0 / 2.4);
        float black = pow(low, 1.0 / 2.4);
        float span = max(white - black, 1e-5);
        float gain = pow(span, 2.4);
        float lift = black / span;
        return gain * pow(max(e + lift, 0.0), vec3(2.4));
    }
    vec3 linear;
    if (is(5.0))
        linear = e;
    else if (is(9.0) || is(14.0))
        linear = vec3(srgb(e.r), srgb(e.g), srgb(e.b));
    else
        linear = pow(max(e, 0.0), vec3(tf_power));
    return low + (high - low) * linear;
}

// Reference white stays reference white, whatever either display makes of
// it; what the output cannot show is clipped.
vec4 convert(vec4 color) {
    if (color.a <= 0.0)
        return color;
    vec3 relative = light(color.rgb / color.a) / source_lum.z;
    vec3 shown = to_output * relative * output_lum.z;
    vec3 linear = clamp((shown - output_lum.x) / (output_lum.y - output_lum.x), 0.0, 1.0);
    return vec4(pow(linear, vec3(1.0 / 2.2)) * color.a, color.a);
}

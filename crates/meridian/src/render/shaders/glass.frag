//_SAMPLED_

//_LIGHT_

//_COVERAGE_

//_DITHER_

// The blur, in light, and the shape of glass on it, in its pixels.
uniform vec2 blur_size;
uniform vec2 shape_origin;
uniform vec2 shape_size;
uniform float radius;
// 0 for none, 1 for dark, 2 for light.
uniform float contrast;
// How clear the glass is, from 0 for frosted to 1 for as clear as it gets.
uniform float clarity;

// Rec. 709 weights, for linear light.
const vec3 LUMINANCE = vec3(0.2126, 0.7152, 0.0722);
// Blurring greys colours out; what shows through glass with a contrast is
// made this much more colourful again, less so through clear glass, which
// blurs less.
const float SATURATION = 1.6;
const float CLEAR_SATURATION = 1.3;
// How bright what shows through dark glass gets at most, and light glass
// at least, as a share of white, encoded. Clear dark glass lets through
// what is brighter, as far as white text with the tint over it still
// reads at 4.5:1; dark text over light glass needs all of its floor.
const float BRIGHTEST_UNDER_DARK = 0.4;
const float BRIGHTEST_UNDER_CLEAR_DARK = 0.46;
const float DARKEST_UNDER_LIGHT = 0.48;

vec4 at(vec2 pixel) {
    vec2 texel = 1.0 / blur_size;
    return texture2D(tex, clamp(pixel * texel, texel * 0.5, 1.0 - texel * 0.5));
}

// Linear light brought within brightest, what is well darker left about as
// it is.
float rolled_off(float value, float brightest) {
    float knee = brightest / (1.0 - brightest);
    return brightest * value * (1.0 + knee) / (value + knee);
}

// More colourful, and within what the contrast lets through. Dark glass
// scales each colour as a whole, so that it keeps its hue; light glass
// lets in white, as frosting lit from the front does, as much as each
// colour needs.
vec3 through_glass(vec3 color, bool light) {
    color = max(color, 0.0);
    float grey = dot(color, LUMINANCE);
    color = grey + mix(SATURATION, CLEAR_SATURATION, clarity) * (color - grey);
    float luminance = clamp(dot(color, LUMINANCE), 0.0, 1.0);
    if (light) {
        float lifted = 1.0 - rolled_off(1.0 - luminance, 1.0 - pow(DARKEST_UNDER_LIGHT, 2.2));
        float white = luminance < 1.0 ? max(0.0, (lifted - luminance) / (1.0 - luminance)) : 0.0;
        color = mix(color, vec3(1.0), white);
    } else {
        float brightest = mix(BRIGHTEST_UNDER_DARK, BRIGHTEST_UNDER_CLEAR_DARK, clarity);
        float toned = rolled_off(luminance, pow(brightest, 2.2));
        color = luminance > 1e-6 ? color * (toned / luminance) : vec3(toned);
    }
    return clamp(color, 0.0, 1.0);
}

void main() {
    vec2 pixel = v_coords * blur_size;
    vec2 p = pixel - shape_origin;
    vec4 color = at(pixel);
    if (contrast > 0.5 && color.a > 0.0)
        color = vec4(through_glass(color.rgb / color.a, contrast > 1.5) * color.a, color.a);
    color = to_encoded(color) * alpha * coverage(p, shape_size, vec4(radius));

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    gl_FragColor = dithered(color);
}

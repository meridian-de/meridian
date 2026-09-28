//_SAMPLED_

// The blur, and where the shape is in it, in its pixels.
uniform vec2 blur_size;
uniform vec2 shape_origin;
uniform vec2 shape_size;
uniform float radius;
// 0 for none, 1 for dark, 2 for light.
uniform float contrast;

//_COVERAGE_

//_DITHER_

const vec3 LUMINANCE = vec3(0.2126, 0.7152, 0.0722);
// How much more colourful what shows through glass with a contrast is made.
const float SATURATION = 1.6;
// How bright what shows through dark glass gets at most, and light glass
// at least, as a share of white, encoded.
const float BRIGHTEST_UNDER_DARK = 0.4;
const float DARKEST_UNDER_LIGHT = 0.48;

vec4 at(vec2 pixel) {
    vec2 texel = 1.0 / blur_size;
    return texture2D(tex, clamp(pixel * texel, texel * 0.5, 1.0 - texel * 0.5));
}

// Brings linear light within brightest, keeping what is darker about as it
// is.
float rolled_off(float value, float brightest) {
    float knee = brightest / (1.0 - brightest);
    return brightest * value * (1.0 + knee) / (value + knee);
}

// More colourful, and its luminance brought within what the contrast lets
// through. Dark glass scales each colour as a whole, so that it keeps its
// hue; light glass lets in white, as much as each needs, as frosting lit
// from the front does.
vec3 through_glass(vec3 linear, bool light) {
    vec3 color = max(linear, 0.0);
    float grey = dot(color, LUMINANCE);
    color = grey + SATURATION * (color - grey);
    float luminance = clamp(dot(color, LUMINANCE), 0.0, 1.0);
    if (light) {
        float toned = 1.0 - rolled_off(1.0 - luminance, 1.0 - pow(DARKEST_UNDER_LIGHT, 2.2));
        float white = luminance < 1.0 ? max(0.0, (toned - luminance) / (1.0 - luminance)) : 0.0;
        color = color * (1.0 - white) + white;
    } else {
        float toned = rolled_off(luminance, pow(BRIGHTEST_UNDER_DARK, 2.2));
        color = luminance > 1e-6 ? color * toned / luminance : vec3(toned);
    }
    return clamp(color, 0.0, 1.0);
}

void main() {
    vec2 pixel = v_coords * blur_size;
    vec2 p = pixel - shape_origin;
    vec4 color = at(pixel);
    if (contrast > 0.5 && color.a > 0.0) {
        color = vec4(through_glass(color.rgb / color.a, contrast > 1.5) * color.a, color.a);
    }
    // The blur is of light, and the output takes it encoded.
    if (color.a > 0.0)
        color = vec4(pow(color.rgb / color.a, vec3(1.0 / 2.2)) * color.a, color.a);
    color = color * alpha * coverage(p, shape_size, vec4(radius));

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    gl_FragColor = dithered(color);
}

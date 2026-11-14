//_SAMPLED_

//_LIGHT_

//_COVERAGE_

//_DITHER_

// The blur, in light, and the shape of glass on it, in its pixels.
uniform vec2 blur_size;
uniform vec2 shape_origin;
uniform vec2 shape_size;
// Top left, top right, bottom right, bottom left. A negative one flares out
// past the side along the edge above or below it.
uniform vec4 radii;
// How far up from its bottom edge it fades out; 0 for a sharp edge.
uniform float fade;
// 0 for none, 1 for dark, 2 for light.
uniform float contrast;
// How clear the glass is, from 0 for frosted to 1 for as clear as it gets.
uniform float clarity;
// SDR white in the blur's light: 1, but for a display in HDR, where what
// shows through is toned as SDR and its highlights kept to SDR white.
uniform float white;

// Rec. 709 weights, for linear light.
const vec3 LUMINANCE = vec3(0.2126, 0.7152, 0.0722);
// Blurring greys colours out; what shows through glass with a contrast is
// made this much more colourful again, less so through clear glass, which
// blurs less.
const float SATURATION = 1.6;
const float CLEAR_SATURATION = 1.3;
// How bright what shows through dark glass gets at most, and light glass
// at least, as a share of white, encoded: the one mirrors the other, so
// that light glass over a dark window still reads light. Clear dark glass
// lets through what is brighter, as far as white text with the tint over
// it still reads at 4.5:1; dark text over light glass reads at 6:1.
const float BRIGHTEST_UNDER_DARK = 0.4;
const float BRIGHTEST_UNDER_CLEAR_DARK = 0.46;
const float DARKEST_UNDER_LIGHT = 0.6;
// How many times brighter light glass makes what shows through it before
// it lets in white: brightened, a colour keeps its hue and how colourful it
// is, where white turns it milky. Past this, a dark window's faint cast
// would come out garish.
const float MOST_BRIGHTENED = 2.5;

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
// brightens it as far as it can, then lets in white, as frosting lit from
// the front does, as much as each colour still needs.
vec3 through_glass(vec3 color, bool light) {
    color = max(color, 0.0);
    float grey = dot(color, LUMINANCE);
    color = grey + mix(SATURATION, CLEAR_SATURATION, clarity) * (color - grey);
    float luminance = clamp(dot(color, LUMINANCE), 0.0, 1.0);
    if (light) {
        float lifted = 1.0 - rolled_off(1.0 - luminance, 1.0 - pow(DARKEST_UNDER_LIGHT, 2.2));
        float brightest = max(max(color.r, color.g), color.b);
        if (luminance > 1e-6 && brightest > 1e-6) {
            color *= clamp(lifted / luminance, 1.0, max(1.0, min(MOST_BRIGHTENED, 1.0 / brightest)));
            luminance = clamp(dot(color, LUMINANCE), 0.0, 1.0);
        }
        float white = luminance < 1.0 ? max(0.0, (lifted - luminance) / (1.0 - luminance)) : 0.0;
        color = mix(color, vec3(1.0), white);
    } else {
        float brightest = mix(BRIGHTEST_UNDER_DARK, BRIGHTEST_UNDER_CLEAR_DARK, clarity);
        float toned = rolled_off(luminance, pow(brightest, 2.2));
        color = luminance > 1e-6 ? color * (toned / luminance) : vec3(toned);
    }
    return clamp(color, 0.0, 1.0);
}

// Coverage of the flare at corner, for a negative radius: outward points
// away from the side, inward into the shape from its top or bottom edge.
float flare(vec2 p, float radius, vec2 corner, vec2 outward, vec2 inward) {
    float reach = -radius;
    if (reach <= 0.0)
        return 0.0;
    vec2 local = vec2(dot(p - corner, outward), dot(p - corner, inward));
    if (local.x < 0.0 || local.y < 0.0 || local.x > reach || local.y > reach)
        return 0.0;
    return clamp(length(local - reach) - reach + 0.5, 0.0, 1.0);
}

// How much of the pixel centred on p is glass: the rectangle with its
// corners rounded, and the flares beside it.
float shape_coverage(vec2 p) {
    vec2 size = shape_size;
    return max(coverage(p, size, max(radii, 0.0)),
               max(max(flare(p, radii.x, vec2(0.0), vec2(-1.0, 0.0), vec2(0.0, 1.0)),
                       flare(p, radii.y, vec2(size.x, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0))),
                   max(flare(p, radii.z, size, vec2(1.0, 0.0), vec2(0.0, -1.0)),
                       flare(p, radii.w, vec2(0.0, size.y), vec2(-1.0, 0.0), vec2(0.0, -1.0)))));
}

void main() {
    vec2 pixel = v_coords * blur_size;
    vec4 color = at(pixel);
    if (contrast > 0.5 && color.a > 0.0)
        color = vec4(through_glass(color.rgb / (color.a * white), contrast > 1.5) * white * color.a, color.a);
#if defined(INSIDE)
    // Clear of the corners: all is glass.
    color = to_encoded(color) * alpha;
#else
    vec2 p = pixel - shape_origin;
    float faded = fade > 0.0 ? smoothstep(0.0, fade, shape_size.y - p.y) : 1.0;
    color = to_encoded(color) * alpha * shape_coverage(p) * faded;
#endif

    gl_FragColor = dithered(debug_tinted(color));
}

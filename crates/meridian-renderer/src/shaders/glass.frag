//_SAMPLED_

//_LIGHT_

//_COVERAGE_

//_DITHER_

// The blur, in light, and the shape of glass on it, in its pixels.
uniform vec2 blur_size;
uniform vec2 shape_origin;
uniform vec2 shape_size;
// Top left, top right, bottom right, bottom left. A negative one flares out
// along the edge the glass hangs from: past the side, along the edge above
// or below it, or past the top or bottom where upright is 1, along the
// edge at its left or right.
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
// How deep the band along the edge is where the glass bends what is behind
// it, and how far from where it is what its outermost pixel shows lies,
// both in the blur's pixels; a bend of 0 for glass that bends nothing.
uniform float bezel;
uniform float bend;
// 1 where the band shows what lies just outside the edge, 0 where it shows
// what lies further in.
uniform float bends_outward;
// Top, right, bottom, left: 1 for a side that runs on into what is beside
// it, the edge of the display, a flare or a fade, and bends nothing.
uniform vec4 runs_on;
uniform float upright;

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
// The edge is a rounded bevel across the band, the squircle
// h(t) = (1 - (1 - t)^4)^(1/4), STEEPNESS times as high as the band is
// deep, of glass with this index of refraction.
const float INDEX = 1.5;
const float STEEPNESS = 2.5;
// Red bends this much further than green and blue this much less, so that
// the bent edge has colour fringes; where nothing bends they meet.
const float DISPERSION = 0.1;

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
    // Under light glass, no more colourful than keeps the least of its
    // colours at half of what it was: a colour already that colourful needs
    // no more, and past it the least would go to black, and brightened from
    // there the colour turn garish.
    float least = min(min(color.r, color.g), color.b);
    float saturation = mix(SATURATION, CLEAR_SATURATION, clarity);
    if (light && least < grey)
        saturation = min(saturation, max(1.0, (grey - 0.5 * least) / (grey - least)));
    color = grey + saturation * (color - grey);
    // What is brighter than white, in HDR, is toned as white is.
    float luminance = max(dot(color, LUMINANCE), 0.0);
    if (light) {
        float lifted = 1.0 - rolled_off(1.0 - min(luminance, 1.0), 1.0 - pow(DARKEST_UNDER_LIGHT, 2.2));
        float brightest = max(max(color.r, color.g), color.b);
        if (luminance > 1e-6 && brightest > 1e-6) {
            color *= clamp(lifted / luminance, 1.0, max(1.0, min(MOST_BRIGHTENED, 1.0 / brightest)));
            luminance = clamp(dot(color, LUMINANCE), 0.0, 1.0);
        }
        float white = luminance < 1.0 ? max(0.0, (lifted - luminance) / (1.0 - luminance)) : 0.0;
        color = mix(color, vec3(1.0), white);
    } else {
        float brightest = mix(BRIGHTEST_UNDER_DARK, BRIGHTEST_UNDER_CLEAR_DARK, clarity);
        float toned = rolled_off(min(luminance, 1.0), pow(brightest, 2.2));
        color = luminance > 1e-6 ? color * (toned / luminance) : vec3(toned);
    }
    return clamp(color, 0.0, 1.0);
}

// How far aside light through the bevel at t is turned, from 0 where the
// band ends inside (t = 1) to 1 at the edge (t = 0): the tangent of the
// angle between the bevel's normal and the ray refracted along it.
float turned(float t) {
    float u = 1.0 - clamp(t, 0.0, 1.0);
    float cubed = u * u * u;
    // The slope STEEPNESS u^3 / (1 - u^4)^(3/4), as a sine and a cosine,
    // which stay finite where it stands upright at the edge.
    float rise = STEEPNESS * cubed;
    float run = pow(max(1.0 - cubed * u, 0.0), 0.75);
    float hypotenuse = inversesqrt(rise * rise + run * run);
    float sine = rise * hypotenuse;
    float cosine = run * hypotenuse;
    float refracted_sine = sine / INDEX;
    float refracted_cosine = sqrt(1.0 - refracted_sine * refracted_sine);
    float tangent = (sine * refracted_cosine - cosine * refracted_sine)
        / (cosine * refracted_cosine + sine * refracted_sine);
    // At the edge the slope is upright and the tangent sqrt(INDEX^2 - 1).
    return tangent / sqrt(INDEX * INDEX - 1.0);
}

// Out of the shape from its nearest edge, along the normal of edge_distance
// and round each corner at least as far as the band is deep, so that the way
// out turns smoothly through it.
vec2 outward(vec2 p, vec2 size, vec4 corners) {
    vec2 half_size = size * 0.5;
    float shorter = min(half_size.x, half_size.y);
    vec2 q = p - half_size;
    vec4 at_least = max(corners, bezel);
    float radius = q.x < 0.0 ? (q.y < 0.0 ? at_least.x : at_least.w) : (q.y < 0.0 ? at_least.y : at_least.z);
    radius = min(radius, shorter);
    vec2 dir;
    if (simple_corners > 0.5 || radius >= shorter - 0.01) {
        vec2 d = abs(q) - half_size + radius;
        dir = d.x > 0.0 && d.y > 0.0 ? normalize(d) : (d.x > d.y ? vec2(1.0, 0.0) : vec2(0.0, 1.0));
    } else {
        float largest = max(max(at_least.x, at_least.y), max(at_least.z, at_least.w)) * CONTINUOUS;
        float span = radius * CONTINUOUS * min(1.0, shorter / max(largest, 1e-6));
        vec2 d = abs(q) - half_size + span;
        vec2 bent = max(d, 0.0);
        vec2 sq = bent * bent;
        dir = dot(sq, sq) > 1e-8 ? normalize(sq) : (d.x > d.y ? vec2(1.0, 0.0) : vec2(0.0, 1.0));
    }
    return dir * vec2(q.x < 0.0 ? -1.0 : 1.0, q.y < 0.0 ? -1.0 : 1.0);
}

// What shows through the glass at pixel, p in the shape: along the edge,
// what lies further out compressed into the bevel, or what lies further in
// drawn out across it, each colour bent its own way. A side that runs on bends nothing, nor do the flares beside it: the
// shape is drawn out past it, further than the flares reach and the band is
// deep.
vec4 refracted(vec2 pixel, vec2 p) {
    if (bend <= 0.0 || bezel <= 0.0)
        return at(pixel);
    float beyond = bezel + max(0.0, -min(min(radii.x, radii.y), min(radii.z, radii.w))) + 1.0;
    vec4 out_by = runs_on * beyond;
    vec2 q = p + vec2(out_by.w, out_by.x);
    vec2 size = shape_size + vec2(out_by.y + out_by.w, out_by.x + out_by.z);
    vec4 corners = max(radii, 0.0);
    float depth = -edge_distance(q, size, corners);
    if (depth >= bezel || depth < -1.0)
        return at(pixel);
    vec2 shift;
    if (bends_outward > 0.5) {
        shift = outward(q, size, corners) * bend * turned(depth / bezel);
    } else {
        // Light turned by the bevel would show the outer part of the band
        // what lies further in than its inner part does, the other way
        // round. Shifted by (1 - t)^2 of a bend Placed::bevel keeps under
        // half the band's depth, red's included, each pixel shows what lies
        // further in than the one outside it, and the band meets the inside
        // smoothly.
        float rest = 1.0 - clamp(depth / bezel, 0.0, 1.0);
        shift = -outward(q, size, corners) * bend * rest * rest;
    }
    vec4 green = at(pixel + shift);
    // Fringes under a quarter pixel apart would not show.
    if (DISPERSION * length(shift) < 0.25)
        return green;
    vec4 red = at(pixel + shift * (1.0 + DISPERSION));
    vec4 blue = at(pixel + shift * (1.0 - DISPERSION));
    // Each colour is premultiplied by its own sample's alpha, which over
    // what is partly clear may differ: the most of them keeps each colour
    // within its alpha.
    return vec4(red.r, green.g, blue.b, max(max(red.a, green.a), blue.a));
}

// Coverage of the flare at corner, for a negative radius: outward points
// away from the side it is past, inward into the shape from the edge it
// runs along.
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
    // Each corner's way out of the shape across and down: a flare goes
    // one, and runs into the shape the other.
    vec2 left_up = vec2(-1.0, -1.0);
    vec2 right_up = vec2(1.0, -1.0);
    vec2 right_down = vec2(1.0, 1.0);
    vec2 left_down = vec2(-1.0, 1.0);
    vec2 out_axis = upright > 0.5 ? vec2(0.0, 1.0) : vec2(1.0, 0.0);
    vec2 in_axis = out_axis.yx;
    return max(coverage(p, size, max(radii, 0.0)),
               max(max(flare(p, radii.x, vec2(0.0), left_up * out_axis, -left_up * in_axis),
                       flare(p, radii.y, vec2(size.x, 0.0), right_up * out_axis, -right_up * in_axis)),
                   max(flare(p, radii.z, size, right_down * out_axis, -right_down * in_axis),
                       flare(p, radii.w, vec2(0.0, size.y), left_down * out_axis, -left_down * in_axis))));
}

void main() {
    vec2 pixel = v_coords * blur_size;
#if defined(INSIDE)
    vec4 color = at(pixel);
#else
    vec2 p = pixel - shape_origin;
    vec4 color = refracted(pixel, p);
#endif
    if (contrast > 0.5 && color.a > 0.0)
        color = vec4(through_glass(color.rgb / (color.a * white), contrast > 1.5) * white * color.a, color.a);
#if defined(INSIDE)
    // Clear of the corners and the band that bends: all is glass, seen
    // straight through.
    color = to_encoded(color) * alpha;
#else
    float faded = fade > 0.0 ? smoothstep(0.0, fade, shape_size.y - p.y) : 1.0;
    color = to_encoded(color) * alpha * shape_coverage(p) * faded;
#endif

    gl_FragColor = dithered(debug_tinted(color));
}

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
// Output pixels per logical pixel, for physical rim and spill widths.
uniform float scale;
// 1 to draw the optical glass rim and ambient edge light spill; 0 for plain
// blur regions.
uniform float rimmed;

// Rec. 709 weights, for linear light.
const vec3 LUMINANCE = vec3(0.2126, 0.7152, 0.0722);
// Blurring greys colours out; restore vibrancy without turning natural colours
// neon, slightly stronger inside the curved bevel lip.
const float DARK_SATURATION = 1.44;
const float DARK_CLEAR_SATURATION = 1.26;
const float LIGHT_SATURATION = 1.14;
const float LIGHT_CLEAR_SATURATION = 1.06;
const float LIGHT_DARK_SATURATION = 2.05;
const float LIGHT_DARK_CLEAR_SATURATION = 1.70;
const float BEVEL_SATURATION = 1.50;
// Dark glass attenuates linearly like smoked optical glass and rolls off
// bright highlights toward this encoded ceiling so white text stays readable
// while shadows remain deep obsidian instead of lifting to grey.
const float BRIGHTEST_UNDER_DARK = 0.42;
const float BRIGHTEST_UNDER_CLEAR_DARK = 0.51;
const float DARK_GAIN = 0.48;
const float DARK_CLEAR_GAIN = 0.74;
const float DARKEST_UNDER_DARK = 0.035;
const float DARKEST_UNDER_CLEAR_DARK = 0.008;
// Light glass works in perceptual space: midtones and bright scenes pass
// through with a minimal crystal sheen, while genuinely dark backdrops lift
// cleanly into luminous cool pearl frost preserving colour contrast.
const float LIGHT_DARK_VEIL = 0.79;
const float LIGHT_DARK_CLEAR_VEIL = 0.60;
const float LIGHT_BRIGHT_VEIL = 0.14;
const float LIGHT_BRIGHT_CLEAR_VEIL = 0.04;
// Smooth superellipse bevel h(t) = (1 - (1 - t)^2.5)^(1/2.5), avoiding a
// harsh edge fold while bending highlights smoothly around the perimeter.
const float INDEX = 1.65;
const float STEEPNESS = 1.8;
// Subtle red/blue prism split along the curved lip.
const float DISPERSION = 0.025;
// Overhead light biased top-left so top-left and bottom-right rounded corners
// catch opposing crystal highlights (surface-local y grows downward).
const vec2 LIGHT_DIR = vec2(-0.4472, -0.8944);

vec4 at(vec2 pixel) {
    vec2 texel = 1.0 / blur_size;
    return texture2D(tex, clamp(pixel * texel, texel * 0.5, 1.0 - texel * 0.5));
}

// Restores chroma lost to blur and keeps luminance within what foreground
// content needs: perceptual adaptive pearl frost for light glass so bright
// scenes stay crystal clear while dark scenes glow cleanly instead of turning
// flat grey, and smoked optical attenuation for dark glass.
vec3 through_glass(vec3 color, bool light, float bevel_edge) {
    color = max(color, 0.0);
    if (light) {
        vec3 enc = pow(clamp(color, 0.0, 1.0), vec3(1.0 / 2.2));
        float el = dot(enc, LUMINANCE);
        float darkness = 1.0 - smoothstep(0.06, 0.50, el);
        float sat = mix(
            mix(LIGHT_SATURATION, LIGHT_CLEAR_SATURATION, clarity),
            mix(LIGHT_DARK_SATURATION, LIGHT_DARK_CLEAR_SATURATION, clarity),
            darkness
        );
        sat = mix(sat, BEVEL_SATURATION, bevel_edge);
        float least = min(min(enc.r, enc.g), enc.b);
        if (least < el)
            sat = min(sat, max(1.0, (el - 0.5 * least) / (el - least)));
        enc = clamp(el + sat * (enc - el), 0.0, 1.0);
        float gamma = mix(1.0, mix(0.76, 0.68, clarity), darkness);
        vec3 lifted = pow(enc, vec3(gamma));
        float veil = mix(
            mix(LIGHT_BRIGHT_VEIL, LIGHT_BRIGHT_CLEAR_VEIL, clarity),
            mix(LIGHT_DARK_VEIL, LIGHT_DARK_CLEAR_VEIL, clarity),
            pow(darkness, 1.15)
        );
        enc = mix(lifted, vec3(0.97, 0.98, 1.0), veil);
        return clamp(pow(enc, vec3(2.2)), 0.0, 1.0);
    }
    float grey = dot(color, LUMINANCE);
    float saturation = mix(mix(DARK_SATURATION, DARK_CLEAR_SATURATION, clarity), BEVEL_SATURATION, bevel_edge);
    float least = min(min(color.r, color.g), color.b);
    if (least < grey)
        saturation = min(saturation, max(1.0, (grey - 0.5 * least) / (grey - least)));
    color = max(grey + saturation * (color - grey), 0.0);
    float luminance = max(dot(color, LUMINANCE), 0.0);
    float ceil_enc = mix(BRIGHTEST_UNDER_DARK, BRIGHTEST_UNDER_CLEAR_DARK, clarity);
    float ceil_lin = pow(ceil_enc, 2.2);
    float gain = mix(DARK_GAIN, DARK_CLEAR_GAIN, clarity);
    float floor_enc = mix(DARKEST_UNDER_DARK, DARKEST_UNDER_CLEAR_DARK, clarity);
    float floor_lin = pow(floor_enc, 2.2);
    float clamped_lum = min(luminance, 1.0);
    // Hyperbolic smoked transmission: darks stay deep, midtones keep
    // chroma, and bright backdrops roll smoothly under the dark ceiling.
    float scaled = clamped_lum * gain;
    float toned = scaled / (1.0 + scaled / max(ceil_lin, 1e-4));
    float target = floor_lin + toned * (1.0 - floor_lin / max(ceil_lin, 1e-4));
    if (luminance > 1e-6) {
        color *= target / luminance;
        // Compensate perceptual chroma loss when dark glass compresses bright
        // scenes (so bright sky stays smoked sapphire rather than flat grey).
        float compress = clamp(1.0 - target / max(clamped_lum, 1e-6), 0.0, 1.0);
        float t_lum = max(dot(color, LUMINANCE), 0.0);
        float boost = 1.0 + 0.38 * compress * (1.0 - 0.35 * clarity);
        float t_least = min(min(color.r, color.g), color.b);
        if (t_least < t_lum)
            boost = min(boost, max(1.0, (t_lum - 0.25 * t_least) / (t_lum - t_least)));
        color = max(t_lum + boost * (color - t_lum), 0.0);
        // Gently keep extreme bright neutral/warm cream from turning olive at
        // heavy frost without greying out cool or colourful scenes.
        float warm = smoothstep(0.0, 0.15, color.r - color.b) * smoothstep(0.55, 0.95, clamped_lum);
        float cool_tame = mix(0.22, 0.0, clarity) * warm * (1.0 - bevel_edge);
        vec3 neutral = vec3(0.96, 0.98, 1.04) * t_lum;
        color = mix(color, neutral, cool_tame);
    } else {
        color = vec3(0.96, 0.98, 1.04) * target;
    }
    return clamp(color, 0.0, 1.0);
}

// How far aside light through the bevel at t is turned, from 0 where the
// band ends inside (t = 1) to 1 at the edge (t = 0): Snell tangent along the
// superellipse bevel h(t) = (1 - (1 - t)^2.5)^(1/2.5).
float turned(float t) {
    float u = 1.0 - clamp(t, 0.0, 1.0);
    float u_pow = pow(u, 1.5);
    float rise = STEEPNESS * u_pow;
    float run = pow(max(1.0 - u_pow * u, 0.0), 0.6);
    float hypotenuse = inversesqrt(rise * rise + run * run);
    float sine = rise * hypotenuse;
    float cosine = run * hypotenuse;
    float refracted_sine = sine / INDEX;
    float refracted_cosine = sqrt(1.0 - refracted_sine * refracted_sine);
    float tangent = (sine * refracted_cosine - cosine * refracted_sine)
        / (cosine * refracted_cosine + sine * refracted_sine);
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

vec4 refracted_ray(vec2 pixel, float depth, vec2 normal, float dir) {
    vec2 shift = normal * (dir * bend * turned(depth / bezel));
    vec4 green = at(pixel + shift);
    if (DISPERSION * length(shift) < 0.25)
        return green;
    vec4 red = at(pixel + shift * (1.0 + DISPERSION));
    vec4 blue = at(pixel + shift * (1.0 - DISPERSION));
    return vec4(red.r, green.g, blue.b, max(max(red.a, green.a), blue.a));
}

// 4-tap rotated-grid supersampling across the bevel lip so sharp backdrops
// refract without shimmering along the curved edge.
vec4 refracted_at(vec2 pixel, float depth, vec2 normal) {
    if (bend <= 0.0 || bezel <= 0.0 || depth >= bezel || depth < -1.0)
        return at(pixel);
    float dir = bends_outward > 0.5 ? 1.0 : -1.0;
    float foot = mix(0.75, 2.0, clamp(1.0 - depth / bezel, 0.0, 1.0));
    vec2 o0 = vec2(0.375, -0.125) * foot;
    vec2 o1 = vec2(0.125, 0.375) * foot;
    vec2 o2 = vec2(-0.375, 0.125) * foot;
    vec2 o3 = vec2(-0.125, -0.375) * foot;
    float d0 = clamp(depth - dot(o0, normal), 0.0, bezel);
    float d1 = clamp(depth - dot(o1, normal), 0.0, bezel);
    float d2 = clamp(depth - dot(o2, normal), 0.0, bezel);
    float d3 = clamp(depth - dot(o3, normal), 0.0, bezel);
    return 0.25 * (
        refracted_ray(pixel + o0, d0, normal, dir) +
        refracted_ray(pixel + o1, d1, normal, dir) +
        refracted_ray(pixel + o2, d2, normal, dir) +
        refracted_ray(pixel + o3, d3, normal, dir));
}

// Restrained, razor-thin opposing specular hairline tinted lightly by the
// glass body, with a subtle outer cut edge on bright backdrops and no inward
// fog halo.
vec3 optical_rim(vec3 rgb, float depth, vec2 normal, bool light) {
    float px = max(scale, 1.0);
    float facing = dot(normal, LIGHT_DIR);
    float top_catch = pow(max(facing, 0.0), 2.2);
    float bot_bounce = pow(max(-facing, 0.0), 2.0) * 0.35;
    float corner_arc = 1.0 + 0.22 * abs(normal.x * normal.y);
    float rim_base = light ? 0.06 : 0.05;
    float lit = clamp((rim_base + (1.0 - rim_base) * (top_catch + bot_bounce)) * corner_arc, 0.0, 1.0);
    float lum = dot(rgb, LUMINANCE);

    // Subtle outer cut-edge separation: light glass keeps a delicate dark
    // edge at depth 0 before the specular hairline so it separates cleanly
    // over bright backdrops; dark glass only shades slightly on bright scenes.
    float shade_w = clamp(0.6 * px, 0.85, 1.0);
    float outer_mask = 1.0 - smoothstep(shade_w - 0.35, shade_w + 0.4, depth);
    float bright_sep = smoothstep(0.42, 0.90, lum);
    float side_weight = 0.70 + 0.30 * (normal.x * normal.x);
    float dark_k = light
        ? 0.18 * mix(0.75, 1.0, bright_sep) * side_weight
        : 0.06 * bright_sep * side_weight;
    rgb = max(mix(rgb, rgb * (1.0 - dark_k) - vec3(0.02 * dark_k), outer_mask), 0.0);

    // Razor-thin specular hairline (~1 physical px) catching overhead and
    // opposing corner light without bleeding haze into the glass interior.
    float lit_start = light ? shade_w : 0.25 * px;
    float lit_w = clamp(0.55 * px, 0.75, 1.15);
    float hairline = clamp(min(depth + 0.5, lit_start + lit_w) - max(depth - 0.5, lit_start), 0.0, 1.0);
    vec3 rim_rgb = mix(vec3(1.0), clamp(rgb * 1.4 + vec3(0.24), 0.0, 1.0), 0.25);
    rgb = 1.0 - (1.0 - rgb) * (1.0 - rim_rgb * (lit * 0.22 * hairline));
    return clamp(rgb, 0.0, 1.0);
}

// Coverage of the flare at corner, for a negative radius: outward points
// away from the side it is past, inward into the shape from the edge it
// runs along.
float flare(vec2 p, float radius, vec2 corner, vec2 outward_dir, vec2 inward_dir) {
    float reach = -radius;
    if (reach <= 0.0)
        return 0.0;
    vec2 local = vec2(dot(p - corner, outward_dir), dot(p - corner, inward_dir));
    if (local.x < 0.0 || local.y < 0.0 || local.x > reach || local.y > reach)
        return 0.0;
    return clamp(length(local - reach) - reach + 0.5, 0.0, 1.0);
}

// How much of the pixel centred on p is glass: the rectangle with its
// corners rounded, and the flares beside it.
float shape_coverage(vec2 p) {
    vec2 size = shape_size;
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
    if (contrast > 0.5 && color.a > 0.0)
        color = vec4(through_glass(color.rgb / (color.a * white), contrast > 1.5, 0.0) * white * color.a, color.a);
    color = to_encoded(color) * alpha;
#else
    vec2 p = pixel - shape_origin;
    float px = max(scale, 1.0);
    float rim_band = 3.0 * px;
    float band = max(bend > 0.0 ? bezel : 0.0, rimmed > 0.5 ? rim_band : 0.0);
    float beyond = max(bezel, rim_band) + max(0.0, -min(min(radii.x, radii.y), min(radii.z, radii.w))) + 1.0;
    vec4 out_by = runs_on * beyond;
    vec2 q = p + vec2(out_by.w, out_by.x);
    vec2 expanded = shape_size + vec2(out_by.y + out_by.w, out_by.x + out_by.z);
    vec4 corners = max(radii, 0.0);
    float depth = -edge_distance(q, expanded, corners);
    vec2 normal = (depth < band && depth >= -1.0)
        ? outward(q, expanded, corners)
        : vec2(0.0, -1.0);
    float cov = shape_coverage(p);
    float faded = fade > 0.0 ? smoothstep(0.0, fade, shape_size.y - p.y) : 1.0;
    vec4 color = refracted_at(pixel, depth, normal);
    if (rimmed > 0.5 && bend > 0.0 && bezel > 0.0 && depth >= -1.0 && depth < bezel && color.a > 0.0) {
        vec4 outside = at(pixel + normal * (depth + 4.0 * px));
        if (outside.a > 1e-4) {
            float spill = 0.025 * exp(-max(depth, 0.0) / max(bezel * 0.35, 1.0)) * outside.a;
            color.rgb = mix(color.rgb, outside.rgb * (color.a / outside.a), spill);
        }
    }
    float bevel_edge = (bend > 0.0 && bezel > 0.0 && depth >= -1.0 && depth < bezel)
        ? pow(1.0 - clamp(depth / bezel, 0.0, 1.0), 3.5)
        : 0.0;
    if (contrast > 0.5 && color.a > 0.0)
        color = vec4(through_glass(color.rgb / (color.a * white), contrast > 1.5, bevel_edge) * white * color.a, color.a);
    if (rimmed > 0.5 && depth >= -1.0 && depth < rim_band && color.a > 0.0) {
        float white_enc = pow(max(white, 1e-6), 1.0 / 2.2);
        vec3 sdr = pow(max(color.rgb / (color.a * white), 0.0), vec3(1.0 / 2.2));
        sdr = optical_rim(sdr, max(depth, 0.0), normal, contrast > 1.5);
        color = vec4(sdr * white_enc * color.a, color.a) * alpha * cov * faded;
    } else {
        color = to_encoded(color) * alpha * cov * faded;
    }
#endif

    gl_FragColor = dithered(debug_tinted(color));
}

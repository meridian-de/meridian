//_SAMPLED_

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
// How far in under the frame's edge the shadow reaches.
uniform float tucked;

//_COVERAGE_

//_GAUSS_

// What each pixel lets through of what is under it, but for the window
// itself: nothing is drawn under it, so a translucent one shows no slab.
// The texture holds each layer's shape blurred across; this blurs it down.
// A window's reaches a pixel in under its edge, so that a window drawn
// scaled, its edge on other pixels than the shadow's, shows no line of
// what is behind between the two.
void main() {
    vec2 p = v_coords * image;
    vec2 blurs = blurred(p, vec2(0.0, 1.0), vec2(first.y, second.y), image);
    float kept = (1.0 - first.z * blurs.x) * (1.0 - second.z * blurs.y);
    float window = coverage(p - vec2(margin + tucked), vec2(frame - 2.0 * tucked), vec4(max(radius - tucked, 0.0)));
    float line = coverage(p - vec2(margin - 1.0), vec2(frame + 2.0), vec4(radius + 1.0)) - window;
    float shadow = 1.0 - kept * (1.0 - outline * line);
    vec4 color = vec4(0.0, 0.0, 0.0, clamp(shadow * (1.0 - window), 0.0, 1.0)) * alpha;

    gl_FragColor = debug_tinted(color);
}

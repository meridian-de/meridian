//_SAMPLED_

// From the texture coordinates where a pixel is drawn to those it shows of
// the picture turned back.
uniform mat3 turn;
// The part of the texture the picture is, in its pixels: left, top, right
// and bottom.
uniform vec4 bounds;
uniform vec2 size;

void main() {
    vec2 coords = (turn * vec3(v_coords, 1.0)).xy;
    vec2 p = coords * size;
    // A pixel the picture's turned edge passes through is covered as far
    // as its middle is inside.
    vec4 inside = vec4(p - bounds.xy, bounds.zw - p);
    float edge = clamp(min(min(inside.x, inside.y), min(inside.z, inside.w)) + 0.5, 0.0, 1.0);
    gl_FragColor = debug_tinted(texture2D(tex, coords) * edge * alpha);
}

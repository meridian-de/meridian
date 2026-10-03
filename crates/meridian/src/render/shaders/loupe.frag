//_SAMPLED_

// How many pixels of the output it shows across and down, and its own
// size and corners' radius, in output pixels.
uniform vec2 texels;
uniform vec2 size;
uniform float radius;

//_COVERAGE_

void main() {
    vec2 p = v_coords * size;
    vec2 cell = floor(v_coords * texels);
    vec2 cell_size = size / texels;
    // Each pixel shown square and sharp, sampled at its middle.
    vec3 color = texture2D(tex, (cell + 0.5) / texels).rgb;
    vec2 in_cell = p - cell * cell_size;
    // A faint grid between the pixels.
    if (min(in_cell.x, in_cell.y) < 1.0)
        color = mix(color, vec3(0.5), 0.3);
    // The pixel picked, ringed dark outside and light inside, to show on
    // any colour.
    if (cell == floor(texels / 2.0)) {
        vec2 far = cell_size - in_cell;
        float edge = min(min(in_cell.x, in_cell.y), min(far.x, far.y));
        if (edge < 1.5)
            color = vec3(0.0);
        else if (edge < 3.0)
            color = vec3(1.0);
    }
    // A rim alike: dark outside, light inside.
    float outer = coverage(p, size, vec4(radius));
    float rim = coverage(p - 1.0, size - 2.0, vec4(radius - 1.0));
    float inner = coverage(p - 3.0, size - 6.0, vec4(radius - 3.0));
    vec4 shown = mix(vec4(vec3(0.95), 1.0), vec4(color, 1.0), inner);
    shown = mix(vec4(0.0, 0.0, 0.0, 0.45), shown, rim);
    gl_FragColor = debug_tinted(shown * outer * alpha);
}

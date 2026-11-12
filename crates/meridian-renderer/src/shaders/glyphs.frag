//_SAMPLED_

// Premultiplied.
uniform vec4 color;
// What is drawn, in its pixels, and the page of glyphs drawn from.
uniform vec2 area;
uniform vec2 page;
// How many of the glyphs below are drawn.
uniform float count;
// Where each glyph is drawn, from the top left of what is drawn, and how
// large, in whole pixels.
uniform vec4 places[RUN];
// Where each glyph's coverage starts in the page.
uniform vec4 sources[RUN];

// Glyphs that overlap cover as one shape would, so that a run split over
// elements draws as it would in one.
void main() {
    vec2 p = v_coords * area;
    float uncovered = 1.0;
    for (int i = 0; i < RUN; i++) {
        if (float(i) >= count)
            break;
        vec2 inside = p - places[i].xy;
        if (all(greaterThanEqual(inside, vec2(0.0))) && all(lessThan(inside, places[i].zw)))
            uncovered *= 1.0 - texture2D(tex, (sources[i].xy + inside) / page).r;
    }
    gl_FragColor = debug_tinted(color * alpha * (1.0 - uncovered));
}

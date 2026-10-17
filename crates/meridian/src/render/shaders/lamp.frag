//_SAMPLED_

#if defined(CONVERT)
//_COLOR_
#endif

// Where it is drawn, the window's frame and the icon it goes into, in the
// output's pixels.
uniform vec2 bounds_origin;
uniform vec2 bounds_size;
uniform vec2 frame_origin;
uniform vec2 frame_size;
uniform vec2 icon_origin;
uniform vec2 icon_size;
// What the picture of the window at rest covers, from the frame's top
// left, in the output's pixels: the frame, its shadow and what the client
// draws around it.
uniform vec2 picture_origin;
uniform vec2 picture_size;
// How far it is on its way into the icon, from 0 to 1.
uniform float along;
// The output rows at the middle of the band's first and last pixels, and
// what part of the window's height shows at each.
uniform vec2 band_rows;
uniform vec2 band_downs;

//_COVERAGE_

// The window first narrows into a funnel towards the icon, then pours down
// it, its bottom first: where a row of it, down its height, is.
float row_at(float down, float pour) {
    float moved = smoothstep(0.0, 1.0, pour * 1.6 - (1.0 - down) * 0.6);
    return mix(frame_origin.y + down * frame_size.y, icon_origin.y + down * icon_size.y, moved);
}

// How fast row_at goes down the output as down does.
float row_slope(float down, float pour) {
    float reached = pour * 1.6 - (1.0 - down) * 0.6;
    float t = clamp(reached, 0.0, 1.0);
    float moved = t * t * (3.0 - 2.0 * t);
    float moving = reached > 0.0 && reached < 1.0 ? 6.0 * t * (1.0 - t) * 0.6 : 0.0;
    float apart = icon_origin.y + down * icon_size.y - (frame_origin.y + down * frame_size.y);
    return mix(frame_size.y, icon_size.y, moved) + apart * moving;
}

// Where the window's left and right are at a row of the output: as wide as
// the funnel is there.
vec2 sides_at(float row, float funnel) {
    float reach = max(1.0, icon_origin.y + icon_size.y * 0.5 - frame_origin.y);
    float narrowed = smoothstep(0.0, 1.0, (row - frame_origin.y) / reach) * funnel;
    return vec2(
        mix(frame_origin.x, icon_origin.x, narrowed),
        mix(frame_origin.x + frame_size.x, icon_origin.x + icon_size.x, narrowed));
}

void main() {
    vec2 at = bounds_origin + v_coords * bounds_size;
    float funnel = smoothstep(0.0, 0.4, along);
    float pour = smoothstep(0.2, 1.0, along);

    // What part of the window's height shows at the row: guessed between
    // the band's ends, then made good by Newton's method, as rows only ever
    // go down the window's height.
    float span = max(band_rows.y - band_rows.x, 1.0);
    float down = mix(band_downs.x, band_downs.y, clamp((at.y - band_rows.x) / span, 0.0, 1.0));
    for (int i = 0; i < 3; i++) {
        float slope = max(row_slope(down, pour), 1e-3);
        down = clamp(down - (row_at(down, pour) - at.y) / slope, 0.0, 1.0);
    }
    float top = row_at(0.0, pour);
    float bottom = row_at(1.0, pour);

    // Beside the window, and past its top and bottom beside the row
    // nearest, the shadow and what the client draws around the frame shrink
    // with that row rather than stretching along the height, and keep their
    // depth across a leaning side rather than along the row.
    float row = clamp(at.y, top, bottom);
    vec2 sides = sides_at(row, funnel);
    vec2 lean = sides_at(row + 1.0, funnel) - sides;
    float squeeze = max((sides.y - sides.x) / frame_size.x, 1e-3);
    float x = (at.x - sides.x) / squeeze;
    if (at.x < sides.x) {
        x *= inversesqrt(1.0 + lean.x * lean.x);
    } else if (at.x > sides.y) {
        x = frame_size.x + (at.x - sides.y) * inversesqrt(1.0 + lean.y * lean.y) / squeeze;
    }
    float y = down * frame_size.y;
    if (at.y < top) {
        y = (at.y - top) / squeeze;
    } else if (at.y > bottom) {
        y = frame_size.y + (at.y - bottom) / squeeze;
    }

    // Coverage taken where the picture is drawn, as squeezed as it is there.
    vec2 in_picture = vec2(x, y) - picture_origin;
    float covered = coverage(in_picture * squeeze, picture_size * squeeze, vec4(0.0));
    vec2 coords = clamp(in_picture / picture_size, 0.0, 1.0);
    vec4 color = texture2D(tex, coords);
#if defined(CONVERT)
    color = convert(color);
#endif
    color = color * alpha * covered;

    gl_FragColor = debug_tinted(color);
}

//_SAMPLED_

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
// draws around it, which bend along with it.
uniform vec2 picture_origin;
uniform vec2 picture_size;
// How far it is on its way into the icon, from 0 to 1.
uniform float along;

//_COVERAGE_

// The window first narrows into a funnel towards the icon, then pours down
// it, its bottom first: where a row of it, down its height, is.
float row_at(float down, float pour) {
    float moved = smoothstep(0.0, 1.0, pour * 1.6 - (1.0 - down) * 0.6);
    return mix(frame_origin.y + down * frame_size.y, icon_origin.y + down * icon_size.y, moved);
}

// How many of the output's rows a row of the window takes there.
float stretch_at(float down, float pour) {
    float step = 0.001;
    float above = row_at(max(down - step, 0.0), pour);
    float below = row_at(min(down + step, 1.0), pour);
    return max((below - above) / ((min(down + step, 1.0) - max(down - step, 0.0)) * frame_size.y), 1e-3);
}

void main() {
    vec2 at = bounds_origin + v_coords * bounds_size;
    float funnel = smoothstep(0.0, 0.4, along);
    float pour = smoothstep(0.2, 1.0, along);

    // What part of the window's height shows at the row, found by halving:
    // rows only ever go down the window's height.
    float above = 0.0;
    float below = 1.0;
    for (int i = 0; i < 20; i++) {
        float middle = (above + below) * 0.5;
        if (row_at(middle, pour) < at.y) {
            above = middle;
        } else {
            below = middle;
        }
    }
    float down = (above + below) * 0.5;
    float stretch = stretch_at(down, pour);
    // Past its top and bottom, how far out, for the shadow there and for
    // the edges to be smooth.
    float y = down * frame_size.y;
    float top = row_at(0.0, pour);
    float bottom = row_at(1.0, pour);
    if (at.y < top) {
        y = (at.y - top) / stretch;
    } else if (at.y > bottom) {
        y = frame_size.y + (at.y - bottom) / stretch;
    }

    // As wide as the funnel is at the row.
    float reach = max(1.0, icon_origin.y + icon_size.y * 0.5 - frame_origin.y);
    float narrowed = smoothstep(0.0, 1.0, (at.y - frame_origin.y) / reach) * funnel;
    float left = mix(frame_origin.x, icon_origin.x, narrowed);
    float right = mix(frame_origin.x + frame_size.x, icon_origin.x + icon_size.x, narrowed);
    float squeeze = max((right - left) / frame_size.x, 1e-3);
    vec2 p = vec2((at.x - left) / squeeze, y);

    // Coverage taken where the picture is drawn, as squeezed as it is there.
    vec2 scale = vec2(squeeze, stretch);
    vec2 in_picture = p - picture_origin;
    float covered = coverage(in_picture * scale, picture_size * scale, vec4(0.0));
    vec2 coords = clamp(in_picture / picture_size, 0.0, 1.0);
    vec4 color = texture2D(tex, coords) * alpha * covered;

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    gl_FragColor = color;
}

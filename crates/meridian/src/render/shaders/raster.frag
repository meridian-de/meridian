//_SHAPE_

// What is drawn, in the pixels of the shape rasterized: its top left and
// its size.
uniform vec2 origin;
uniform vec2 size;
// How many of the lines below are the shape's.
uniform float count;
// Lines of the shape's outline, each from (x, y) to (z, w), in its pixels.
uniform vec4 lines[SEGMENTS];

// The integral of x clamped to the pixel, from 0 to x.
float clamped(float x) {
    if (x <= 0.0)
        return 0.0;
    if (x >= 1.0)
        return x - 0.5;
    return 0.5 * x * x;
}

// How much of the pixel whose top left is at the origin lies right of the
// line, within the rows the line crosses, signed by which way it goes:
// summed over every line of an outline, how much of the pixel the outline
// winds round, with nothing to carry across from pixels to its left.
float swept(vec2 from, vec2 to) {
    float top = clamp(from.y, 0.0, 1.0);
    float bottom = clamp(to.y, 0.0, 1.0);
    float rows = top - bottom;
    if (rows == 0.0)
        return 0.0;
    vec2 delta = to - from;
    float x0 = from.x + (top - from.y) / delta.y * delta.x;
    float x1 = from.x + (bottom - from.y) / delta.y * delta.x;
    float least = min(x0, x1);
    float most = max(x0, x1);
    // Along the rows it crosses, the line's x runs evenly from one to the
    // other: what lies right of it is the pixel less the mean of x held
    // within the pixel.
    float left;
    if (most <= 0.0)
        left = 0.0;
    else if (least >= 1.0)
        left = 1.0;
    else if (most - least < 1.0e-4)
        left = clamp(0.5 * (least + most), 0.0, 1.0);
    else
        left = (clamped(most) - clamped(least)) / (most - least);
    return (1.0 - left) * rows;
}

// The pixel's share of the winding of these lines, in the first channel;
// drawn with no alpha, so that it adds to what other lines left there.
void main() {
    vec2 pixel = floor(origin + v_coords * size);
    float area = 0.0;
    for (int i = 0; i < SEGMENTS; i++) {
        if (float(i) >= count)
            break;
        area += swept(lines[i].xy - pixel, lines[i].zw - pixel);
    }
    gl_FragColor = vec4(area, 0.0, 0.0, 0.0);
}

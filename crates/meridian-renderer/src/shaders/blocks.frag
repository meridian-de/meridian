//_SAMPLED_

// The picture's size in its pixels, where its blocks start in them, and
// how many of its pixels a block is a side.
uniform vec2 size;
uniform vec2 origin;
uniform float block;

// The widest block the canvas allows.
#define MOST 16

// Each pixel is the mean of the block of the picture it is in, read at the
// middles of the pixels in it, those past the picture's edges left out.
void main() {
    vec2 at = v_coords * size;
    vec2 start = origin + floor((at - origin) / block) * block;
    vec4 sum = vec4(0.0);
    float count = 0.0;
    for (int row = 0; row < MOST; row++) {
        if (float(row) >= block) {
            break;
        }
        for (int column = 0; column < MOST; column++) {
            if (float(column) >= block) {
                break;
            }
            vec2 texel = start + vec2(float(column), float(row)) + 0.5;
            if (all(greaterThanEqual(texel, vec2(0.0))) && all(lessThan(texel, size))) {
                sum += texture2D(tex, texel / size);
                count += 1.0;
            }
        }
    }
    gl_FragColor = debug_tinted(sum / max(count, 1.0) * alpha);
}

//_SAMPLED_

// The square image in pixels, the deviation of each layer's blur, and the
// way across it that this pass blurs.
uniform float image;
uniform vec2 deviation;
uniform vec2 axis;

//_GAUSS_

// One direction of each layer's blur, in the first two channels.
void main() {
    vec2 p = v_coords * image;
    gl_FragColor = vec4(blurred(p, axis, deviation, image), 0.0, 0.0) * alpha;
}

//_SHAPE_

// The square image, and the frame in its middle, in pixels of the image.
uniform float image;
uniform float margin;
uniform float frame;
uniform float radius;
// Each copy of the frame's shape: how far it is grown, and, unused here,
// the standard deviation of its blur and how dark it is.
uniform vec3 first;
uniform vec3 second;
// How far down the shadow falls.
uniform float drop;

//_COVERAGE_

// The frame's shape grown by the layer's spread, its radius with it.
float shape(vec2 p, vec3 layer) {
    float side = frame + 2.0 * layer.x;
    float bent = max(radius + layer.x, 0.0);
    return coverage(p - vec2(margin - layer.x, margin - layer.x + drop), vec2(side), vec4(bent));
}

// How much of each layer's shape covers each pixel, in the first two
// channels.
void main() {
    vec2 p = v_coords * image;
    gl_FragColor = vec4(shape(p, first), shape(p, second), 0.0, 0.0) * alpha;
}

precision highp float;
uniform float alpha;
varying vec2 v_coords;

uniform vec4 primary;
uniform vec4 secondary;
// 1.0 for a gradient from top to bottom, else from left to right.
uniform float vertical;

//_DITHER_

void main() {
    float along = vertical > 0.5 ? v_coords.y : v_coords.x;
    gl_FragColor = dithered(mix(primary, secondary, along) * alpha);
}

#version 100

precision highp float;

uniform sampler2D tex;
uniform float alpha;
varying vec2 v_coords;

uniform float scale;
uniform vec3 tint_color;
uniform mat3 swap;
uniform vec2 offset;

// The texture's colour through a matrix, scaled, plus a colour, plus an
// offset: each uniform has to land where the shader reads it.
void main() {
    vec4 color = texture2D(tex, v_coords);
    vec3 moved = swap * color.rgb * scale + tint_color + vec3(offset, 0.0);
    gl_FragColor = vec4(moved, 1.0) * alpha;
}

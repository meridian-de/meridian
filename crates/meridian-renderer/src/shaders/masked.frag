//_SAMPLED_

// Premultiplied: what the shape is drawn in, as far as its coverage goes.
uniform vec4 color;

void main() {
    gl_FragColor = debug_tinted(color * texture2D(tex, v_coords).r * alpha);
}

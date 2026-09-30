//_SAMPLED_

// Premultiplied: what the icon is drawn in, wherever it covers.
uniform vec4 color;

void main() {
    gl_FragColor = debug_tinted(color * texture2D(tex, v_coords).a * alpha);
}

//_SAMPLED_

// Premultiplied: what the icon is drawn in, wherever it covers.
uniform vec4 color;

void main() {
    gl_FragColor = color * texture2D(tex, v_coords).a * alpha;

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        gl_FragColor = vec4(0.0, 0.2, 0.0, 0.2) + gl_FragColor * 0.8;
#endif
}

//_SAMPLED_

// Premultiplied: what a symbolic icon's foreground is drawn in, then its
// success, warning and error parts.
uniform vec4 foreground;
uniform vec4 success;
uniform vec4 warning;
uniform vec4 error;

// The icon was drawn with its foreground black and its other parts pure
// red, green and blue, so each part's share of a pixel is in it, whatever
// overlapped.
void main() {
    vec4 shares = texture2D(tex, v_coords);
    float rest = max(shares.a - shares.r - shares.g - shares.b, 0.0);
    vec4 color = foreground * rest + success * shares.r + warning * shares.g + error * shares.b;
    gl_FragColor = debug_tinted(color * alpha);
}

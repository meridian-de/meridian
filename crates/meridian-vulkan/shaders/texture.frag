layout(set = 0, binding = 0) uniform sampler2D tex;

void main() {
    vec4 color = texture(tex, v_coords) * alpha;
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
    frag_color = color;
}

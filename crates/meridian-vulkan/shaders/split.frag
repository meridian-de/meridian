// A YUV buffer taken in plane by plane: luma, and chroma at half the size
// each way, Cb in its first channel and Cr in its second.
layout(set = 0, binding = TEXTURE) uniform sampler2D luma;
layout(set = 0, binding = SECOND) uniform sampler2D chroma;

layout(std140, set = 0, binding = PARAMS) uniform Params {
    // Luma's scale and offset into 0 to 1, then chroma's into -0.5 to 0.5.
    vec4 ranges;
    // What Cr adds to red, Cb and Cr take from green, Cb adds to blue.
    vec4 matrix;
};

void main() {
    float y = texture(luma, v_coords).r * ranges.x + ranges.y;
    vec2 c = texture(chroma, v_coords).rg * ranges.z + ranges.w;
    vec3 rgb = vec3(
        y + matrix.x * c.y,
        y - matrix.y * c.x - matrix.z * c.y,
        y + matrix.w * c.x);
    vec4 color = vec4(clamp(rgb, 0.0, 1.0), 1.0) * alpha;
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
    frag_color = color;
}

#version 450

layout(location = 0) out vec4 frag_color;

// Premultiplied.
layout(push_constant) uniform Solid {
    layout(offset = 64) vec4 color;
};

void main() {
    frag_color = color;
}

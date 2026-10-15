#version 450

// A rectangle of the target, one instance per damaged piece, drawn as a
// strip of two triangles. The matrices take it to clip space and to the
// texture's coordinates, as the GLES renderer's do; both are affine.
layout(push_constant) uniform Standard {
    mat3x2 matrix;
    mat3x2 tex_matrix;
};

// Left, top, width and height.
layout(location = 0) in vec4 rect;

layout(location = 0) out vec2 v_coords;

void main() {
    vec2 corner = vec2(float(gl_VertexIndex & 1), float(gl_VertexIndex >> 1));
    vec3 position = vec3(corner * rect.zw + rect.xy, 1.0);
    v_coords = tex_matrix * position;
    gl_Position = vec4(matrix * position, 0.0, 1.0);
}

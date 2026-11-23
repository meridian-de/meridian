// Premultiplied colours between light and what the output takes, encoded
// as a display of gamma 2.2, as color.glsl has it.
vec4 to_light(vec4 color) {
    if (color.a <= 0.0)
        return color;
    return vec4(pow(max(color.rgb / color.a, 0.0), vec3(2.2)) * color.a, color.a);
}

vec4 to_encoded(vec4 color) {
    if (color.a <= 0.0)
        return color;
    return vec4(pow(max(color.rgb / color.a, 0.0), vec3(1.0 / 2.2)) * color.a, color.a);
}

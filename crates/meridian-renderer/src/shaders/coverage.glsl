// How much of the pixel centred on p lies inside a rectangle of this size,
// its top left corner at the origin, with corners rounded to radii: top
// left, top right, bottom right, bottom left.
float coverage(vec2 p, vec2 size, vec4 radii) {
    vec2 half_size = size * 0.5;
    vec2 q = p - half_size;
    float radius = q.x < 0.0 ? (q.y < 0.0 ? radii.x : radii.w) : (q.y < 0.0 ? radii.y : radii.z);
    radius = min(radius, min(half_size.x, half_size.y));
    vec2 d = abs(q) - half_size + radius;
    float distance = length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - radius;
    return clamp(0.5 - distance, 0.0, 1.0);
}

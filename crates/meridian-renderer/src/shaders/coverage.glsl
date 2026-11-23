// How far along each side a continuous corner bends, as a share of the
// radius of the round corner it stands for: there they meet at 45 degrees.
const float CONTINUOUS = 1.4;

// 1 to round every corner as a circular arc of its radius instead.
uniform float simple_corners;

// How far p is outside the edge of a rectangle of this size, its top left
// corner at the origin, with corners rounded to radii: top left, top right,
// bottom right, bottom left; negative inside. A corner as round as half the
// shorter side is a circle's, for the ends of a pill and a circle; any
// other is continuous, the curve |x|^3 + |y|^3 = 1 easing into the sides
// over CONTINUOUS times its radius, and where the most rounded one would
// pass half the shorter side all four shrink together. With simple_corners
// set, every corner is a circle's.
float edge_distance(vec2 p, vec2 size, vec4 radii) {
    vec2 half_size = size * 0.5;
    float shorter = min(half_size.x, half_size.y);
    vec2 q = p - half_size;
    float radius = q.x < 0.0 ? (q.y < 0.0 ? radii.x : radii.w) : (q.y < 0.0 ? radii.y : radii.z);
    radius = min(radius, shorter);
    if (simple_corners > 0.5 || radius >= shorter - 0.01) {
        vec2 d = abs(q) - half_size + radius;
        return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - radius;
    }
    float largest = max(max(radii.x, radii.y), max(radii.z, radii.w)) * CONTINUOUS;
    float span = radius * CONTINUOUS * min(1.0, shorter / max(largest, 1e-6));
    vec2 d = abs(q) - half_size + span;
    vec2 bent = max(d, 0.0);
    vec2 cubed = bent * bent * bent;
    float norm = pow(cubed.x + cubed.y, 1.0 / 3.0);
    // The curve's level set measured along its gradient, so that its edge
    // is as soft as a straight one.
    float slope = norm > 1e-6 ? length(bent * bent) / (norm * norm) : 1.0;
    return (norm - span) / slope + min(max(d.x, d.y), 0.0);
}

// How much of the pixel centred on p lies inside the rectangle
// edge_distance measures.
float coverage(vec2 p, vec2 size, vec4 radii) {
    return clamp(0.5 - edge_distance(p, size, radii), 0.0, 1.0);
}

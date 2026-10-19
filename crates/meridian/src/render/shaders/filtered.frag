//_SAMPLED_

//_LIGHT_

// What the colours are multiplied by, and how much of their colour is
// kept: below 1 towards grey, above it further from it.
uniform float brightness;
uniform float saturation;

// A picture through a filter of its colours, as CSS's brightness() and
// saturate() have them, taken back from light first when blurred in it.
// Both are linear in the colour, so they work on it premultiplied.
void main() {
    vec4 color = texture2D(tex, v_coords);
#if defined(LIGHT)
    color = to_encoded(color);
#endif
    vec3 rgb = color.rgb * brightness;
    float grey = dot(rgb, vec3(0.2126, 0.7152, 0.0722));
    rgb = mix(vec3(grey), rgb, saturation);
    gl_FragColor = vec4(clamp(rgb, 0.0, color.a), color.a) * alpha;
}

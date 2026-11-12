//_SAMPLED_

//_LIGHT_

// Each pixel the mean of the four texels under it of a texture twice as
// large, sampled where they meet. The first halving takes the picture as
// drawn into light, for blurs to mix light as light does.
void main() {
    vec4 color = texture2D(tex, v_coords);
#if defined(FIRST)
    color = to_light(color);
#endif
    gl_FragColor = color * alpha;
}

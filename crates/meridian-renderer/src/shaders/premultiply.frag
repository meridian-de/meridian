//_SAMPLED_

void main() {
    vec4 color = texture2D(tex, v_coords);
#if defined(NO_ALPHA)
    color.a = 1.0;
#endif
    gl_FragColor = vec4(color.rgb * color.a, color.a) * alpha;
}

//_SAMPLED_

// How much of each pixel a shape covers, from how much of it its outline
// winds round: any winding but none covers it, or, by the even-odd rule,
// only an odd one.
void main() {
    float area = texture2D(tex, v_coords).r;
#if defined(EVEN_ODD)
    float covered = abs(area - 2.0 * floor(0.5 * area + 0.5));
#else
    float covered = abs(area);
#endif
    gl_FragColor = vec4(min(covered, 1.0));
}

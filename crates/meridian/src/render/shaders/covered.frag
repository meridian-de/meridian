//_SAMPLED_

// How much of each pixel a shape covers, from how much of it its outline
// winds round: any winding but none covers it.
void main() {
    float area = texture2D(tex, v_coords).r;
    gl_FragColor = vec4(min(abs(area), 1.0));
}

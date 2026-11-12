// What is drawn, tinted green where the renderer's debug flags show what
// each frame draws.
vec4 debug_tinted(vec4 color) {
#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        return vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif
    return color;
}

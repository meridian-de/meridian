// A decoded picture turned from NV12 into XRGB for a compositor that does not
// take NV12, both in buffers, by the range and matrix the stream says;
// chroma was taken over each 2x2 block of pixels, so each pixel leans on the
// sample nearest it and a quarter on the next.

struct Picture {
    size: vec2<u32>,
    // Bytes between rows of luma, and of chroma, and where chroma starts.
    stride: u32,
    chroma_at: u32,
    // Pixels between rows of what is written.
    rgb_stride: u32,
    // Where luma starts, and what luma and chroma are stretched by.
    levels: vec4<f32>,
    // What of chroma makes red, takes from green, and makes blue: red's of
    // red chroma, green's of blue and of red chroma, blue's of blue chroma.
    coefficients: vec4<f32>,
}

var<immediate> picture: Picture;

@group(0) @binding(0) var<storage, read> nv12: array<u32>;
@group(0) @binding(1) var<storage, read_write> rgb: array<u32>;

fn byte_at(at: u32) -> f32 {
    return f32((nv12[at / 4u] >> ((at % 4u) * 8u)) & 0xffu);
}

fn chroma_at(x: u32, y: u32) -> vec2<f32> {
    let half = picture.size / 2u;
    let at = picture.chroma_at + min(y, half.y - 1u) * picture.stride + min(x, half.x - 1u) * 2u;
    return vec2<f32>(byte_at(at), byte_at(at + 1u));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= picture.size) {
        return;
    }
    let near = id.xy / 2u;
    // The neighbour on the side of the block this pixel is on.
    let far_x = select(max(near.x, 1u) - 1u, near.x + 1u, id.x % 2u == 1u);
    let far_y = select(max(near.y, 1u) - 1u, near.y + 1u, id.y % 2u == 1u);
    let chroma = ((chroma_at(near.x, near.y) * 9.0
        + chroma_at(far_x, near.y) * 3.0
        + chroma_at(near.x, far_y) * 3.0
        + chroma_at(far_x, far_y)) / 16.0 - 128.0) * picture.levels.z;
    let luma = (byte_at(id.y * picture.stride + id.x) - picture.levels.x) * picture.levels.y;
    let made = picture.coefficients;
    let colour = vec3<f32>(
        luma + made.x * chroma.y,
        luma - made.y * chroma.x - made.z * chroma.y,
        luma + made.w * chroma.x,
    );
    let bytes = vec3<u32>(clamp(colour + 0.5, vec3<f32>(0.0), vec3<f32>(255.0)));
    rgb[id.y * picture.rgb_stride + id.x] = 0xff000000u | (bytes.r << 16u) | (bytes.g << 8u) | bytes.b;
}

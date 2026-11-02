// A recorded picture turned from BGRX into the NV12 encoders take: in the
// range and by the weights it is given, each invocation writing a 2x2 block of luma and the
// chroma they share. Where the picture shows nothing of the source, as
// around a window that has shrunk, it is black.

struct Place {
    // Where a picture pixel's centre falls in the source, in its
    // normalized coordinates: dot(row, (x, y, 1)) for each axis.
    row_x: vec4<f32>,
    row_y: vec4<f32>,
    // The picture's size; past it, up to the coded size, it is black.
    size: vec2<u32>,
    // How much red, green and blue make up luma.
    weights: vec4<f32>,
    // In a byte's values: where luma starts, how far it spans, and how far
    // chroma spans.
    levels: vec4<f32>,
}

var<immediate> place: Place;

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var filtering: sampler;
@group(0) @binding(2) var luma: texture_storage_2d<r8unorm, write>;
@group(0) @binding(3) var chroma: texture_storage_2d<rg8unorm, write>;

fn colour_at(pixel: vec2<u32>) -> vec3<f32> {
    if any(pixel >= place.size) {
        return vec3<f32>(0.0);
    }
    let centre = vec3<f32>(vec2<f32>(pixel) + 0.5, 1.0);
    let at = vec2<f32>(dot(place.row_x.xyz, centre), dot(place.row_y.xyz, centre));
    if any(at < vec2<f32>(0.0)) || any(at > vec2<f32>(1.0)) {
        return vec3<f32>(0.0);
    }
    return textureSampleLevel(source, filtering, at, 0.0).rgb;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let corner = id.xy * 2u;
    if any(corner >= textureDimensions(luma)) {
        return;
    }
    var sum = vec3<f32>(0.0);
    for (var dy = 0u; dy < 2u; dy++) {
        for (var dx = 0u; dx < 2u; dx++) {
            let pixel = corner + vec2<u32>(dx, dy);
            let colour = colour_at(pixel);
            let y = dot(colour, place.weights.rgb);
            textureStore(luma, pixel, vec4<f32>((place.levels.x + place.levels.y * y) / 255.0, 0.0, 0.0, 1.0));
            sum += colour;
        }
    }
    let colour = sum * 0.25;
    let y = dot(colour, place.weights.rgb);
    let cb = (colour.b - y) / (2.0 * (1.0 - place.weights.b));
    let cr = (colour.r - y) / (2.0 * (1.0 - place.weights.r));
    let codes = 128.0 + place.levels.z * vec2<f32>(cb, cr);
    textureStore(chroma, id.xy, vec4<f32>(codes / 255.0, 0.0, 1.0));
}

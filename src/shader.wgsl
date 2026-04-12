// Fullscreen quad shader: renders a single surface texture over the entire output.
// No vertex buffer needed — positions and UVs are computed from vertex_index.

struct VertexOutput {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VertexOutput {
    // Two triangles (6 vertices) covering NDC [-1, 1] x [-1, 1].
    var positions = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
    );
    // UV origin is top-left; NDC Y is flipped relative to texture Y.
    var uvs = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(1.0, 0.0),
    );
    var out: VertexOutput;
    out.pos = vec4<f32>(positions[vi], 0.0, 1.0);
    out.uv = uvs[vi];
    return out;
}

@group(0) @binding(0) var t_surface: texture_2d<f32>;
@group(0) @binding(1) var s_surface: sampler;

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    // Texture is uploaded as Bgra8Unorm from wl_shm XRGB8888 pixels.
    // GPU maps bytes [B,G,R,X] → WGSL channels [r=R, g=G, b=B, a=X].
    let color = textureSample(t_surface, s_surface, in.uv);
    return vec4<f32>(color.r, color.g, color.b, 1.0);
}

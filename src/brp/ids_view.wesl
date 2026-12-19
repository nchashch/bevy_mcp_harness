// The ids view's material (`ids_view.rs`): one flat colour per mesh, which encodes its row
// in the capture's ids table. No lighting, fog, exposure or tonemapping: the colour must
// reach the target byte for byte. A cut-out (an alpha-masked leaf, a fence) keeps its holes.
import bevy_pbr::render::forward_io::VertexOutput;

struct IdsMaterial {
    // The index's colour, linear (the sRGB target encodes it back to the bytes).
    color: vec4<f32>,
    // x: the alpha cutoff, negative for an opaque mesh; y: the material's own alpha.
    cutout: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> material: IdsMaterial;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var mask_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var mask_sampler: sampler;

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    var alpha = material.cutout.y;
    @if(VERTEX_UVS_A) {
        alpha = alpha * textureSample(mask_texture, mask_sampler, in.uv).a;
    }
    if material.cutout.x >= 0.0 && alpha < material.cutout.x {
        discard;
    }
    return vec4<f32>(material.color.rgb, 1.0);
}

#[cfg(any(target_os = "android", all(test, not(target_arch = "wasm32"))))]
mod adreno;
#[cfg(test)]
mod alloc_count;
pub mod api;
pub mod bytes;
mod color;
pub mod convert;
mod emulate;
pub mod error;
pub mod instance;
#[cfg(not(target_arch = "wasm32"))]
pub mod interop;
pub mod pending;
mod pipeline_cache;
mod pixels;
#[cfg_attr(target_arch = "wasm32", path = "pump_web.rs")]
pub(crate) mod pump;
pub mod registry;
pub mod surface;

use nsh_core::prelude::*;

#[allow(unused_imports, unreachable_pub)]
pub use crate::surface::entries::*;

#[native_module("nsh-webgpu/native")]
fn native(registry: &mut Registry) {
    use crate::api::{
        adapter::WgpuAdapter, bind_group::WgpuBindGroup, bind_group_layout::WgpuBindGroupLayout,
        buffer::WgpuBuffer, canvas_context::WgpuCanvasContext, command_encoder::WgpuCommandEncoder,
        compute_pass_encoder::WgpuComputePassEncoder, compute_pipeline::WgpuComputePipeline,
        device::WgpuDevice, external_texture::WgpuExternalTexture, gpu::Wgpu,
        image_bitmap::WgpuImageBitmap, native_buffer::WgpuNativeBuffer,
        pipeline_layout::WgpuPipelineLayout, query_set::WgpuQuerySet, queue::WgpuQueue,
        render_bundle::WgpuRenderBundle, render_bundle_encoder::WgpuRenderBundleEncoder,
        render_pass_encoder::WgpuRenderPassEncoder, render_pipeline::WgpuRenderPipeline,
        sampler::WgpuSampler, shader_module::WgpuShaderModule, texture::WgpuTexture,
        texture_view::WgpuTextureView,
    };
    use crate::surface::offscreen::WgpuOffscreenCanvas;
    registry
        .module::<Wgpu>()
        .module::<WgpuAdapter>()
        .module::<WgpuDevice>()
        .module::<WgpuQueue>()
        .module::<WgpuBuffer>()
        .module::<WgpuTexture>()
        .module::<WgpuTextureView>()
        .module::<WgpuSampler>()
        .module::<WgpuBindGroupLayout>()
        .module::<WgpuBindGroup>()
        .module::<WgpuPipelineLayout>()
        .module::<WgpuShaderModule>()
        .module::<WgpuRenderPipeline>()
        .module::<WgpuComputePipeline>()
        .module::<WgpuCommandEncoder>()
        .module::<WgpuRenderPassEncoder>()
        .module::<WgpuComputePassEncoder>()
        .module::<WgpuRenderBundleEncoder>()
        .module::<WgpuRenderBundle>()
        .module::<WgpuQuerySet>()
        .module::<WgpuExternalTexture>()
        .module::<WgpuImageBitmap>()
        .module::<WgpuNativeBuffer>()
        .module::<WgpuCanvasContext>()
        .module::<WgpuOffscreenCanvas>();
}

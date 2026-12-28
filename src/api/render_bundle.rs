use crate::registry::Id;

#[derive(Clone)]
pub struct RenderBundleEntry {
    pub bundle: Option<wgpu::RenderBundle>,
    pub device: Id,
    pub draws: u64,
}

use nsh_core::prelude::*;

use crate::{error::guard, registry};

#[module]
pub struct WgpuRenderBundle;

#[module]
impl WgpuRenderBundle {
    pub fn is_valid(bundle: u32) -> Result<bool, String> {
        guard(|| Ok(registry::get::<RenderBundleEntry>(bundle)?.bundle.is_some()))
    }
}

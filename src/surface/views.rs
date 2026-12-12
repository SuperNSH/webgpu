use std::sync::Arc;

use parking_lot::{Mutex, MutexGuard};
use rustc_hash::{FxBuildHasher, FxHashMap};

#[derive(Clone)]
pub struct View {
    pub surface: Arc<wgpu::Surface<'static>>,
    pub width: u32,
    pub height: u32,
    device: Option<wgpu::Device>,
}

static VIEWS: Mutex<FxHashMap<u32, View>> = Mutex::new(FxHashMap::with_hasher(FxBuildHasher));

fn views() -> MutexGuard<'static, FxHashMap<u32, View>> {
    VIEWS.lock()
}

pub fn attach(context_id: u32, surface: wgpu::Surface<'static>, width: u32, height: u32) {
    let replaced = views().insert(
        context_id,
        View {
            surface: Arc::new(surface),
            width,
            height,
            device: None,
        },
    );
    drop(replaced);
}

pub fn resize(context_id: u32, width: u32, height: u32) {
    if let Some(view) = views().get_mut(&context_id) {
        view.width = width;
        view.height = height;
    }
}

pub fn detach(context_id: u32) {
    let view = take(context_id);
    drop(view);
}

pub(crate) fn take(context_id: u32) -> Option<View> {
    views().remove(&context_id)
}

pub fn get(context_id: u32) -> Option<View> {
    views().get(&context_id).cloned()
}

pub(crate) fn configured_with(
    context_id: u32,
    surface: &Arc<wgpu::Surface<'static>>,
    device: &wgpu::Device,
) -> Option<wgpu::Device> {
    let mut all = views();
    let view = all.get_mut(&context_id)?;
    if !Arc::ptr_eq(&view.surface, surface) {
        return None;
    }
    view.device
        .replace(device.clone())
        .filter(|before| before != device)
}

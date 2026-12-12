use crate::pending::Slot;

// why: a browser completes GPU work on its own event loop, and wasm has no thread to poll on.

pub(crate) fn watch(_device: &wgpu::Device, _slot: &Slot) {}

#[derive(Default)]
pub(crate) struct Submits;

pub(crate) fn submitted(_device: &wgpu::Device, _submits: &std::sync::Arc<Submits>) {}

pub(crate) fn purge(_device: &wgpu::Device) {}

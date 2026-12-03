use crate::registry::Id;

pub struct CommandBufferEntry {
    pub buffer: Option<wgpu::CommandBuffer>,
    pub device: Id,
}

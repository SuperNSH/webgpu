use std::os::fd::{AsRawFd, BorrowedFd, IntoRawFd};

use ash::vk;
use wgpu::hal::api::Vulkan;

use super::unsupported;
use crate::{api::device::DeviceEntry, error::NativeError};

fn hal_uses(desc: &wgpu::TextureDescriptor<'_>) -> wgpu::TextureUses {
    let usage = desc.usage;
    let mut uses = wgpu::TextureUses::empty();
    for (from, to) in [
        (wgpu::TextureUsages::COPY_SRC, wgpu::TextureUses::COPY_SRC),
        (wgpu::TextureUsages::COPY_DST, wgpu::TextureUses::COPY_DST),
        (
            wgpu::TextureUsages::TEXTURE_BINDING,
            wgpu::TextureUses::RESOURCE,
        ),
        (
            wgpu::TextureUsages::STORAGE_BINDING,
            wgpu::TextureUses::STORAGE_READ_WRITE,
        ),
    ] {
        if usage.contains(from) {
            uses |= to;
        }
    }
    if usage.contains(wgpu::TextureUsages::RENDER_ATTACHMENT) {
        uses |= if desc.format.is_depth_stencil_format() {
            wgpu::TextureUses::DEPTH_STENCIL_WRITE
        } else {
            wgpu::TextureUses::COLOR_TARGET
        };
    }
    uses
}

fn vk_format(format: wgpu::TextureFormat) -> Option<vk::Format> {
    use wgpu::TextureFormat as F;
    Some(match format {
        F::Bgra8Unorm => vk::Format::B8G8R8A8_UNORM,
        F::Bgra8UnormSrgb => vk::Format::B8G8R8A8_SRGB,
        F::Rgba8Unorm => vk::Format::R8G8B8A8_UNORM,
        F::Rgba8UnormSrgb => vk::Format::R8G8B8A8_SRGB,
        F::Rgba16Float => vk::Format::R16G16B16A16_SFLOAT,
        F::Rgb10a2Unorm => vk::Format::A2B10G10R10_UNORM_PACK32,
        F::R8Unorm => vk::Format::R8_UNORM,
        F::Rg8Unorm => vk::Format::R8G8_UNORM,
        _ => return None,
    })
}

fn vk_usage(desc: &wgpu::TextureDescriptor<'_>) -> vk::ImageUsageFlags {
    let mut usage = vk::ImageUsageFlags::empty();
    for (from, to) in [
        (
            wgpu::TextureUsages::COPY_SRC,
            vk::ImageUsageFlags::TRANSFER_SRC,
        ),
        (
            wgpu::TextureUsages::COPY_DST,
            vk::ImageUsageFlags::TRANSFER_DST,
        ),
        (
            wgpu::TextureUsages::TEXTURE_BINDING,
            vk::ImageUsageFlags::SAMPLED,
        ),
        (
            wgpu::TextureUsages::STORAGE_BINDING,
            vk::ImageUsageFlags::STORAGE,
        ),
        (
            wgpu::TextureUsages::RENDER_ATTACHMENT,
            vk::ImageUsageFlags::COLOR_ATTACHMENT,
        ),
    ] {
        if desc.usage.contains(from) {
            usage |= to;
        }
    }
    usage
}

fn failed(call: &str) -> impl FnOnce(vk::Result) -> NativeError + '_ {
    move |e| NativeError::operation(format!("import_dmabuf: {call} failed: {e}"))
}

/// # Safety
///
/// `fd` is a DMA-BUF laid out as `stride`, `modifier` and `desc` describe.
pub(super) unsafe fn import_dmabuf(
    entry: &DeviceEntry,
    fd: BorrowedFd<'_>,
    stride: u32,
    modifier: u64,
    desc: &wgpu::TextureDescriptor<'_>,
) -> Result<wgpu::Texture, NativeError> {
    let format = vk_format(desc.format).ok_or_else(|| {
        unsupported(&format!(
            "import_dmabuf: {:?} has no DMA-BUF Vulkan format here",
            desc.format
        ))
    })?;
    let hal_texture = {
        // SAFETY: the guard is only read and is dropped before wgpu is called again.
        let hal = unsafe { entry.device.as_hal::<Vulkan>() }
            .ok_or_else(|| unsupported("import_dmabuf: the device is not a Vulkan device"))?;
        let device = hal.raw_device();
        let mut missing = None;
        let Some(fd_device) = entry.dmabuf_fd_device.get_or_init(|| {
            let needed = [
                ash::khr::external_memory_fd::NAME,
                ash::ext::external_memory_dma_buf::NAME,
                ash::ext::image_drm_format_modifier::NAME,
            ];
            missing = needed
                .iter()
                .find(|name| !hal.enabled_device_extensions().contains(name))
                .copied();
            if missing.is_some() {
                return None;
            }
            Some(ash::khr::external_memory_fd::Device::new(
                hal.shared_instance().raw_instance(),
                device,
            ))
        }) else {
            let detail = match missing {
                Some(name) => name.to_string_lossy().into_owned(),
                None => "VK_KHR_external_memory_fd, VK_EXT_external_memory_dma_buf, or \
                    VK_EXT_image_drm_format_modifier"
                    .to_owned(),
            };
            return Err(unsupported(&format!(
                "import_dmabuf: the Vulkan device lacks {detail}"
            )));
        };
        let layout = [vk::SubresourceLayout {
            offset: 0,
            size: 0,
            row_pitch: u64::from(stride),
            array_pitch: 0,
            depth_pitch: 0,
        }];
        let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(modifier)
            .plane_layouts(&layout);
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let flags = if desc.view_formats.is_empty() {
            vk::ImageCreateFlags::empty()
        } else {
            vk::ImageCreateFlags::MUTABLE_FORMAT
        };
        let info = vk::ImageCreateInfo::default()
            .flags(flags)
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width: desc.size.width,
                height: desc.size.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk_usage(desc))
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut external)
            .push_next(&mut explicit);
        // SAFETY: `info` and its chain outlive the call, and the extensions it uses are enabled.
        let image = unsafe { device.create_image(&info, None) }.map_err(failed("vkCreateImage"))?;
        let memory = match bind_imported(device, fd_device, image, fd) {
            Ok(memory) => memory,
            Err(e) => {
                // SAFETY: nothing else references `image` yet.
                unsafe { device.destroy_image(image, None) };
                return Err(e);
            }
        };
        let hal_desc = wgpu::hal::TextureDescriptor {
            label: desc.label,
            size: desc.size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: desc.format,
            usage: hal_uses(desc),
            memory_flags: wgpu::hal::MemoryFlags::empty(),
            view_formats: desc.view_formats.to_vec(),
        };
        // SAFETY: `image` was made for `hal_desc` and bound to dedicated `memory`, both handed to wgpu-hal to free.
        unsafe {
            hal.texture_from_raw(
                image,
                &hal_desc,
                None,
                wgpu::hal::vulkan::TextureMemory::Dedicated(memory),
            )
        }
    };
    // why: UNINITIALIZED makes wgpu's first barrier leave UNDEFINED and may discard pixels; COPY_SRC | RESOURCE stays GENERAL.
    let initial = wgpu::TextureUses::COPY_SRC | wgpu::TextureUses::RESOURCE;
    // SAFETY: `hal_texture` came from this device and its memory holds the DMA-BUF's contents.
    Ok(unsafe {
        entry
            .device
            .create_texture_from_hal::<Vulkan>(hal_texture, desc, initial)
    })
}

fn bind_imported(
    device: &ash::Device,
    fd_device: &ash::khr::external_memory_fd::Device,
    image: vk::Image,
    fd: BorrowedFd<'_>,
) -> Result<vk::DeviceMemory, NativeError> {
    let handle_type = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
    // SAFETY: `image` was just created on `device` and has no memory bound.
    let requirements = unsafe { device.get_image_memory_requirements(image) };
    let mut properties = vk::MemoryFdPropertiesKHR::default();
    // SAFETY: `fd` is borrowed for the call and only queried.
    unsafe { fd_device.get_memory_fd_properties(handle_type, fd.as_raw_fd(), &mut properties) }
        .map_err(failed("vkGetMemoryFdPropertiesKHR"))?;
    let types = requirements.memory_type_bits & properties.memory_type_bits;
    if types == 0 {
        return Err(NativeError::operation(
            "import_dmabuf: no Vulkan memory type can hold both the image and the DMA-BUF",
        ));
    }
    let owned = fd
        .try_clone_to_owned()
        .map_err(|e| NativeError::operation(format!("import_dmabuf: dup: {e}")))?;
    let mut import = vk::ImportMemoryFdInfoKHR::default()
        .handle_type(handle_type)
        .fd(owned.as_raw_fd());
    let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
    let info = vk::MemoryAllocateInfo::default()
        .allocation_size(requirements.size)
        .memory_type_index(types.trailing_zeros())
        .push_next(&mut import)
        .push_next(&mut dedicated);
    // SAFETY: the import chain outlives the call.
    let memory =
        unsafe { device.allocate_memory(&info, None) }.map_err(failed("vkAllocateMemory"))?;
    // why: a successful vkAllocateMemory takes ownership of the imported fd and closes it itself.
    let _ = owned.into_raw_fd();
    // SAFETY: `memory` is a dedicated allocation for `image`.
    if let Err(e) = unsafe { device.bind_image_memory(image, memory, 0) } {
        // SAFETY: `memory` is unbound and unshared.
        unsafe { device.free_memory(memory, None) };
        return Err(failed("vkBindImageMemory")(e));
    }
    Ok(memory)
}

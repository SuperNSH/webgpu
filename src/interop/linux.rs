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

#[cfg(any(test, feature = "surfaces"))]
pub(crate) const DRM_FORMAT_MOD_LINEAR: u64 = 0;

#[cfg(any(test, feature = "surfaces"))]
pub(crate) const fn dmabuf_fourcc(format: wgpu::TextureFormat, opaque: bool) -> Option<u32> {
    use wgpu::TextureFormat as F;
    let bytes = match (format, opaque) {
        (F::Rgba8Unorm | F::Rgba8UnormSrgb, true) => *b"XB24",
        (F::Rgba8Unorm | F::Rgba8UnormSrgb, false) => *b"AB24",
        (F::Bgra8Unorm | F::Bgra8UnormSrgb, true) => *b"XR24",
        (F::Bgra8Unorm | F::Bgra8UnormSrgb, false) => *b"AR24",
        (F::Rgba16Float, true) => *b"XB4H",
        (F::Rgba16Float, false) => *b"AB4H",
        _ => return None,
    };
    Some(u32::from_le_bytes(bytes))
}

#[cfg(any(test, feature = "surfaces"))]
#[derive(Debug, Clone, PartialEq, Eq)]
enum DmabufPlan {
    ModifierList(Vec<u64>),
    Linear,
}

#[cfg(any(test, feature = "surfaces"))]
pub(crate) struct ExportedDmabuf {
    pub(crate) texture: wgpu::Texture,
    pub(crate) raw_image: vk::Image,
    pub(crate) fd: std::os::fd::OwnedFd,
    pub(crate) fourcc: u32,
    pub(crate) modifier: u64,
    pub(crate) offset: u32,
    pub(crate) stride: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) format: wgpu::TextureFormat,
    pub(crate) opaque: bool,
    pub(crate) in_general: bool,
}

#[cfg(any(test, feature = "surfaces"))]
fn export_failed(call: &str) -> impl FnOnce(vk::Result) -> NativeError + '_ {
    move |e| NativeError::operation(format!("export_dmabuf: {call} failed: {e}"))
}

#[cfg(any(test, feature = "surfaces"))]
fn is_exportable(features: vk::ExternalMemoryFeatureFlags) -> bool {
    features.contains(vk::ExternalMemoryFeatureFlags::EXPORTABLE)
}

#[cfg(any(test, feature = "surfaces"))]
fn has_export_extensions(enabled: &[&'static std::ffi::CStr]) -> bool {
    enabled.contains(&ash::khr::external_memory_fd::NAME)
        && enabled.contains(&ash::ext::external_memory_dma_buf::NAME)
}

#[cfg(any(test, feature = "surfaces"))]
fn select_modifiers(
    props: &[vk::DrmFormatModifierPropertiesEXT],
    has_modifier_ext: bool,
    fourcc: u32,
    display_formats: &[(u32, u64)],
) -> Vec<u64> {
    if !has_modifier_ext {
        return Vec::new();
    }
    let mut out = Vec::new();
    for prop in props {
        let modifier = prop.drm_format_modifier;
        if prop.drm_format_modifier_plane_count == 1
            && prop
                .drm_format_modifier_tiling_features
                .contains(vk::FormatFeatureFlags::TRANSFER_DST)
            && display_formats.contains(&(fourcc, modifier))
            && !out.contains(&modifier)
        {
            out.push(modifier);
        }
    }
    out
}

#[cfg(any(test, feature = "surfaces"))]
fn choose_export_plan(
    vk_modifier_props: &[vk::DrmFormatModifierPropertiesEXT],
    has_modifier_ext: bool,
    fourcc: u32,
    display_formats: &[(u32, u64)],
    linear_exportable: bool,
    mut modifier_exportable: impl FnMut(u64) -> bool,
) -> Option<DmabufPlan> {
    if has_modifier_ext {
        let modifiers: Vec<u64> =
            select_modifiers(vk_modifier_props, true, fourcc, display_formats)
                .into_iter()
                .filter(|&modifier| modifier_exportable(modifier))
                .collect();
        if !modifiers.is_empty() {
            return Some(DmabufPlan::ModifierList(modifiers));
        }
    }
    if display_formats.contains(&(fourcc, DRM_FORMAT_MOD_LINEAR)) && linear_exportable {
        return Some(DmabufPlan::Linear);
    }
    None
}

#[cfg(any(test, feature = "surfaces"))]
fn query_modifier_props(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    vk_fmt: vk::Format,
) -> Vec<vk::DrmFormatModifierPropertiesEXT> {
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
    let mut format_props = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: `format_props` and its `p_next` chain outlive the call.
    unsafe {
        instance.get_physical_device_format_properties2(physical_device, vk_fmt, &mut format_props);
    }
    let count = list.drm_format_modifier_count as usize;
    if count == 0 {
        return Vec::new();
    }
    let mut props = vec![vk::DrmFormatModifierPropertiesEXT::default(); count];
    let actual = {
        let mut list = vk::DrmFormatModifierPropertiesListEXT::default()
            .drm_format_modifier_properties(&mut props);
        let mut format_props = vk::FormatProperties2::default().push_next(&mut list);
        // SAFETY: `props` holds `count` elements and outlives the call via `format_props`.
        unsafe {
            instance.get_physical_device_format_properties2(
                physical_device,
                vk_fmt,
                &mut format_props,
            );
        }
        list.drm_format_modifier_count as usize
    };
    props.truncate(actual.min(props.len()));
    props
}

#[cfg(any(test, feature = "surfaces"))]
fn is_image_exportable(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    vk_fmt: vk::Format,
    tiling: vk::ImageTiling,
    modifier: Option<u64>,
    extent: (u32, u32),
) -> bool {
    let mut ext_info = vk::PhysicalDeviceExternalImageFormatInfo::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let mut mod_info = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let mut info = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(vk_fmt)
        .ty(vk::ImageType::TYPE_2D)
        .tiling(tiling)
        .usage(vk::ImageUsageFlags::TRANSFER_DST)
        .push_next(&mut ext_info);
    if let Some(m) = modifier {
        mod_info = mod_info.drm_format_modifier(m);
        info = info.push_next(&mut mod_info);
    }
    let mut ext_props = vk::ExternalImageFormatProperties::default();
    let mut props = vk::ImageFormatProperties2::default().push_next(&mut ext_props);
    // SAFETY: `info`, `props`, and their `p_next` chains outlive the call.
    if unsafe {
        instance.get_physical_device_image_format_properties2(physical_device, &info, &mut props)
    }
    .is_err()
    {
        return false;
    }
    let max = props.image_format_properties.max_extent;
    let features = ext_props
        .external_memory_properties
        .external_memory_features;
    is_exportable(features) && max.width >= extent.0 && max.height >= extent.1
}

#[cfg(any(test, feature = "surfaces"))]
fn allocate_exportable_memory(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    device: &ash::Device,
    image: vk::Image,
) -> Result<vk::DeviceMemory, NativeError> {
    // SAFETY: `image` was created on `device` and has no memory bound yet.
    let requirements = unsafe { device.get_image_memory_requirements(image) };
    // SAFETY: `physical_device` belongs to `instance`.
    let mem_props = unsafe { instance.get_physical_device_memory_properties(physical_device) };
    let memory_type_index = (0..mem_props.memory_type_count)
        .find(|&i| {
            (requirements.memory_type_bits & (1 << i)) != 0
                && mem_props.memory_types[i as usize]
                    .property_flags
                    .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
        })
        .or_else(|| {
            (requirements.memory_type_bits != 0)
                .then(|| requirements.memory_type_bits.trailing_zeros())
        })
        .ok_or_else(|| {
            unsupported("export_dmabuf: no Vulkan memory type can back the exported image")
        })?;
    let mut export = vk::ExportMemoryAllocateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
    let alloc_info = vk::MemoryAllocateInfo::default()
        .allocation_size(requirements.size)
        .memory_type_index(memory_type_index)
        .push_next(&mut export)
        .push_next(&mut dedicated);
    // SAFETY: `alloc_info` and its `p_next` chain outlive the call.
    let memory = unsafe { device.allocate_memory(&alloc_info, None) }
        .map_err(export_failed("vkAllocateMemory"))?;
    // SAFETY: `memory` is a dedicated allocation sized for `image`.
    if let Err(e) = unsafe { device.bind_image_memory(image, memory, 0) } {
        // SAFETY: `memory` is unbound and unshared.
        unsafe { device.free_memory(memory, None) };
        return Err(export_failed("vkBindImageMemory")(e));
    }
    Ok(memory)
}

#[cfg(any(test, feature = "surfaces"))]
fn query_export_metadata(
    instance: &ash::Instance,
    device: &ash::Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
    plan: &DmabufPlan,
    aspect: vk::ImageAspectFlags,
) -> Result<(std::os::fd::OwnedFd, u64, u32, u32), NativeError> {
    use std::os::fd::FromRawFd;

    let modifier = match plan {
        DmabufPlan::ModifierList(_) => {
            let mod_device = ash::ext::image_drm_format_modifier::Device::new(instance, device);
            let mut mod_props = vk::ImageDrmFormatModifierPropertiesEXT::default();
            // SAFETY: `image` was created with `VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT`.
            unsafe { mod_device.get_image_drm_format_modifier_properties(image, &mut mod_props) }
                .map_err(export_failed("vkGetImageDrmFormatModifierPropertiesEXT"))?;
            mod_props.drm_format_modifier
        }
        DmabufPlan::Linear => DRM_FORMAT_MOD_LINEAR,
    };
    let subresource = vk::ImageSubresource {
        aspect_mask: aspect,
        mip_level: 0,
        array_layer: 0,
    };
    // SAFETY: `aspect` matches the image's tiling (`MEMORY_PLANE_0_EXT` for modifiers, `COLOR` for linear).
    let layout = unsafe { device.get_image_subresource_layout(image, subresource) };
    let offset = u32::try_from(layout.offset)
        .map_err(|_| unsupported("export_dmabuf: plane offset exceeds u32::MAX"))?;
    let stride = u32::try_from(layout.row_pitch)
        .map_err(|_| unsupported("export_dmabuf: plane stride exceeds u32::MAX"))?;
    if stride == 0 {
        return Err(unsupported("export_dmabuf: plane stride is zero"));
    }
    let fd_device = ash::khr::external_memory_fd::Device::new(instance, device);
    let get_info = vk::MemoryGetFdInfoKHR::default()
        .memory(memory)
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    // SAFETY: `memory` was allocated with `DMA_BUF_EXT` export enabled.
    let raw_fd =
        unsafe { fd_device.get_memory_fd(&get_info) }.map_err(export_failed("vkGetMemoryFdKHR"))?;
    if raw_fd < 0 {
        return Err(unsupported(
            "export_dmabuf: vkGetMemoryFdKHR returned invalid fd",
        ));
    }
    // SAFETY: `vkGetMemoryFdKHR` returns a fresh owned file descriptor on success.
    let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(raw_fd) };
    Ok((fd, modifier, offset, stride))
}

#[cfg(any(test, feature = "surfaces"))]
pub(crate) fn export_dmabuf(
    entry: &DeviceEntry,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    opaque: bool,
    display_formats: &[(u32, u64)],
) -> Result<ExportedDmabuf, NativeError> {
    if width == 0 || height == 0 {
        return Err(unsupported("export_dmabuf: zero-sized texture"));
    }
    let fourcc = dmabuf_fourcc(format, opaque)
        .ok_or_else(|| unsupported(&format!("export_dmabuf: {format:?} has no DMA-BUF fourcc")))?;
    let vk_fmt = vk_format(format).ok_or_else(|| {
        unsupported(&format!(
            "export_dmabuf: {format:?} has no DMA-BUF Vulkan format"
        ))
    })?;
    if display_formats.is_empty() {
        return Err(unsupported(
            "export_dmabuf: display reports no DMA-BUF formats",
        ));
    }
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let desc = wgpu::TextureDescriptor {
        label: Some("nsh-webgpu dmabuf export"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    };
    let (hal_texture, raw_image, fd, modifier, offset, stride) = {
        // SAFETY: the guard is only read and is dropped before wgpu is called again.
        let hal = unsafe { entry.device.as_hal::<Vulkan>() }
            .ok_or_else(|| unsupported("export_dmabuf: the device is not a Vulkan device"))?;
        let enabled = hal.enabled_device_extensions();
        if !has_export_extensions(enabled) {
            return Err(unsupported(
                "export_dmabuf: Vulkan device lacks VK_KHR_external_memory_fd or VK_EXT_external_memory_dma_buf",
            ));
        }
        let has_modifier_ext = enabled.contains(&ash::ext::image_drm_format_modifier::NAME);
        let instance = hal.shared_instance().raw_instance();
        let physical_device = hal.raw_physical_device();
        let device = hal.raw_device();
        let vk_modifier_props = if has_modifier_ext {
            query_modifier_props(instance, physical_device, vk_fmt)
        } else {
            Vec::new()
        };
        let linear_exportable = display_formats.contains(&(fourcc, DRM_FORMAT_MOD_LINEAR))
            && is_image_exportable(
                instance,
                physical_device,
                vk_fmt,
                vk::ImageTiling::LINEAR,
                None,
                (width, height),
            );
        let plan = choose_export_plan(
            &vk_modifier_props,
            has_modifier_ext,
            fourcc,
            display_formats,
            linear_exportable,
            |modifier| {
                is_image_exportable(
                    instance,
                    physical_device,
                    vk_fmt,
                    vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT,
                    Some(modifier),
                    (width, height),
                )
            },
        )
        .ok_or_else(|| {
            unsupported(&format!(
                "export_dmabuf: no exportable DMA-BUF format/modifier for {format:?}"
            ))
        })?;
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let mut mod_list = vk::ImageDrmFormatModifierListCreateInfoEXT::default();
        let (tiling, aspect) = match &plan {
            DmabufPlan::ModifierList(mods) => {
                mod_list = mod_list.drm_format_modifiers(mods);
                (
                    vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT,
                    vk::ImageAspectFlags::MEMORY_PLANE_0_EXT,
                )
            }
            DmabufPlan::Linear => (vk::ImageTiling::LINEAR, vk::ImageAspectFlags::COLOR),
        };
        let mut info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk_fmt)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(tiling)
            .usage(vk::ImageUsageFlags::TRANSFER_DST)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut external);
        if matches!(plan, DmabufPlan::ModifierList(_)) {
            info = info.push_next(&mut mod_list);
        }
        // SAFETY: `info` and its `p_next` chain outlive the call and required extensions are enabled.
        let image =
            unsafe { device.create_image(&info, None) }.map_err(export_failed("vkCreateImage"))?;
        let memory = match allocate_exportable_memory(instance, physical_device, device, image) {
            Ok(memory) => memory,
            Err(e) => {
                // SAFETY: nothing else references `image`.
                unsafe { device.destroy_image(image, None) };
                return Err(e);
            }
        };
        let (fd, modifier, offset, stride) =
            match query_export_metadata(instance, device, image, memory, &plan, aspect) {
                Ok(meta) => meta,
                Err(e) => {
                    // SAFETY: `image` and `memory` are not yet owned by wgpu-hal.
                    unsafe {
                        device.destroy_image(image, None);
                        device.free_memory(memory, None);
                    }
                    return Err(e);
                }
            };
        let hal_desc = wgpu::hal::TextureDescriptor {
            label: desc.label,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUses::COPY_DST,
            memory_flags: wgpu::hal::MemoryFlags::empty(),
            view_formats: Vec::new(),
        };
        // SAFETY: `image` was made for `hal_desc` and bound to dedicated `memory`, both handed to wgpu-hal to free.
        let hal_texture = unsafe {
            hal.texture_from_raw(
                image,
                &hal_desc,
                None,
                wgpu::hal::vulkan::TextureMemory::Dedicated(memory),
            )
        };
        (hal_texture, image, fd, modifier, offset, stride)
    };
    // SAFETY: `hal_texture` came from this device in `VK_IMAGE_LAYOUT_UNDEFINED`.
    let texture = unsafe {
        entry.device.create_texture_from_hal::<Vulkan>(
            hal_texture,
            &desc,
            wgpu::TextureUses::UNINITIALIZED,
        )
    };
    Ok(ExportedDmabuf {
        texture,
        raw_image,
        fd,
        fourcc,
        modifier,
        offset,
        stride,
        width,
        height,
        format,
        opaque,
        in_general: false,
    })
}

#[cfg(any(test, feature = "surfaces"))]
struct LayoutBarrier {
    old_layout: vk::ImageLayout,
    new_layout: vk::ImageLayout,
    src_stage: vk::PipelineStageFlags,
    src_access: vk::AccessFlags,
    dst_stage: vk::PipelineStageFlags,
    dst_access: vk::AccessFlags,
}

#[cfg(any(test, feature = "surfaces"))]
fn record_layout_barrier(
    device: &wgpu::Device,
    raw_device: &ash::Device,
    image: vk::Image,
    transition: LayoutBarrier,
) -> Result<wgpu::CommandBuffer, NativeError> {
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("nsh-webgpu dmabuf barrier"),
    });
    let barrier = vk::ImageMemoryBarrier::default()
        .src_access_mask(transition.src_access)
        .dst_access_mask(transition.dst_access)
        .old_layout(transition.old_layout)
        .new_layout(transition.new_layout)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        });
    // SAFETY: encoder is unused by wgpu encoding APIs, `raw_device` matches `device`, and the command buffer is left open for `finish`.
    let recorded = unsafe {
        encoder.as_hal_mut::<Vulkan, _, _>(|hal_encoder| {
            let Some(hal_encoder) = hal_encoder else {
                return false;
            };
            let cmd = hal_encoder.raw_handle();
            raw_device.cmd_pipeline_barrier(
                cmd,
                transition.src_stage,
                transition.dst_stage,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier],
            );
            true
        })
    };
    if !recorded {
        return Err(unsupported(
            "copy_to_dmabuf: could not access Vulkan command encoder",
        ));
    }
    Ok(encoder.finish())
}

#[cfg(any(test, feature = "surfaces"))]
pub(crate) fn copy_to_dmabuf(
    device: &DeviceEntry,
    src: &wgpu::Texture,
    slot: &mut ExportedDmabuf,
) -> Result<wgpu::SubmissionIndex, NativeError> {
    if !src.usage().contains(wgpu::TextureUsages::COPY_SRC) {
        return Err(NativeError::operation(
            "copy_to_dmabuf: source texture has no COPY_SRC usage",
        ));
    }
    if src.width() != slot.width || src.height() != slot.height || src.format() != slot.format {
        return Err(NativeError::operation(
            "copy_to_dmabuf: source texture does not match DMA-BUF slot",
        ));
    }
    let raw_device = {
        // SAFETY: only clones the Vulkan device dispatch table and drops the guard before recording.
        let hal = unsafe { device.device.as_hal::<Vulkan>() }
            .ok_or_else(|| unsupported("copy_to_dmabuf: the device is not a Vulkan device"))?;
        hal.raw_device().clone()
    };
    let mut commands = Vec::with_capacity(if slot.in_general { 3 } else { 2 });
    if slot.in_general {
        commands.push(record_layout_barrier(
            &device.device,
            &raw_device,
            slot.raw_image,
            LayoutBarrier {
                old_layout: vk::ImageLayout::GENERAL,
                new_layout: vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                src_stage: vk::PipelineStageFlags::TOP_OF_PIPE,
                src_access: vk::AccessFlags::empty(),
                dst_stage: vk::PipelineStageFlags::TRANSFER,
                dst_access: vk::AccessFlags::TRANSFER_WRITE,
            },
        )?);
    }
    let mut copy_encoder = device
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("nsh-webgpu dmabuf copy"),
        });
    copy_encoder.copy_texture_to_texture(
        src.as_image_copy(),
        slot.texture.as_image_copy(),
        wgpu::Extent3d {
            width: slot.width,
            height: slot.height,
            depth_or_array_layers: 1,
        },
    );
    commands.push(copy_encoder.finish());
    // why: wgpu leaves COPY_DST targets in TRANSFER_DST_OPTIMAL and omits VK_EXT_queue_family_foreign, so transition to GENERAL before GDK imports the DMA-BUF.
    commands.push(record_layout_barrier(
        &device.device,
        &raw_device,
        slot.raw_image,
        LayoutBarrier {
            old_layout: vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            new_layout: vk::ImageLayout::GENERAL,
            src_stage: vk::PipelineStageFlags::TRANSFER,
            src_access: vk::AccessFlags::TRANSFER_WRITE,
            dst_stage: vk::PipelineStageFlags::BOTTOM_OF_PIPE,
            dst_access: vk::AccessFlags::empty(),
        },
    )?);
    let submitted = device.queue.submit(commands);
    slot.in_general = true;
    Ok(submitted)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ash::vk;

    use super::{
        DRM_FORMAT_MOD_LINEAR, DmabufPlan, choose_export_plan, copy_to_dmabuf, dmabuf_fourcc,
        export_dmabuf, is_exportable, select_modifiers,
    };
    use crate::{api::device::DeviceEntry, error::ErrorName, registry};

    fn modifier_prop(
        modifier: u64,
        plane_count: u32,
        features: vk::FormatFeatureFlags,
    ) -> vk::DrmFormatModifierPropertiesEXT {
        vk::DrmFormatModifierPropertiesEXT::default()
            .drm_format_modifier(modifier)
            .drm_format_modifier_plane_count(plane_count)
            .drm_format_modifier_tiling_features(features)
    }

    #[test]
    fn dmabuf_fourcc_maps_supported_formats_and_alpha() {
        use wgpu::TextureFormat as F;

        assert_eq!(
            dmabuf_fourcc(F::Rgba8Unorm, true),
            Some(u32::from_le_bytes(*b"XB24"))
        );
        assert_eq!(
            dmabuf_fourcc(F::Rgba8Unorm, false),
            Some(u32::from_le_bytes(*b"AB24"))
        );
        assert_eq!(
            dmabuf_fourcc(F::Rgba8UnormSrgb, true),
            Some(u32::from_le_bytes(*b"XB24"))
        );
        assert_eq!(
            dmabuf_fourcc(F::Rgba8UnormSrgb, false),
            Some(u32::from_le_bytes(*b"AB24"))
        );
        assert_eq!(
            dmabuf_fourcc(F::Bgra8Unorm, true),
            Some(u32::from_le_bytes(*b"XR24"))
        );
        assert_eq!(
            dmabuf_fourcc(F::Bgra8Unorm, false),
            Some(u32::from_le_bytes(*b"AR24"))
        );
        assert_eq!(
            dmabuf_fourcc(F::Bgra8UnormSrgb, true),
            Some(u32::from_le_bytes(*b"XR24"))
        );
        assert_eq!(
            dmabuf_fourcc(F::Bgra8UnormSrgb, false),
            Some(u32::from_le_bytes(*b"AR24"))
        );
        assert_eq!(
            dmabuf_fourcc(F::Rgba16Float, true),
            Some(u32::from_le_bytes(*b"XB4H"))
        );
        assert_eq!(
            dmabuf_fourcc(F::Rgba16Float, false),
            Some(u32::from_le_bytes(*b"AB4H"))
        );
        assert_eq!(dmabuf_fourcc(F::Rgba32Float, false), None);
        assert_eq!(dmabuf_fourcc(F::Depth32Float, true), None);
        assert_eq!(dmabuf_fourcc(F::R8Unorm, true), None);
        assert_eq!(dmabuf_fourcc(F::Rgb10a2Unorm, false), None);
    }

    #[test]
    fn negotiation_filters_modifiers_rejects_importable_only_and_falls_back_to_linear() {
        let fourcc = u32::from_le_bytes(*b"XB24");
        assert!(!is_exportable(vk::ExternalMemoryFeatureFlags::empty()));
        assert!(!is_exportable(vk::ExternalMemoryFeatureFlags::IMPORTABLE));
        assert!(is_exportable(vk::ExternalMemoryFeatureFlags::EXPORTABLE));
        assert!(is_exportable(
            vk::ExternalMemoryFeatureFlags::IMPORTABLE | vk::ExternalMemoryFeatureFlags::EXPORTABLE
        ));

        let props = [
            modifier_prop(10, 2, vk::FormatFeatureFlags::TRANSFER_DST),
            modifier_prop(11, 1, vk::FormatFeatureFlags::SAMPLED_IMAGE),
            modifier_prop(12, 1, vk::FormatFeatureFlags::TRANSFER_DST),
            modifier_prop(13, 1, vk::FormatFeatureFlags::TRANSFER_DST),
            modifier_prop(13, 1, vk::FormatFeatureFlags::TRANSFER_DST),
        ];
        let display = [
            (fourcc, 10),
            (fourcc, 11),
            (fourcc, 13),
            (fourcc, DRM_FORMAT_MOD_LINEAR),
        ];
        assert_eq!(
            select_modifiers(&props, false, fourcc, &display),
            Vec::<u64>::new()
        );
        assert_eq!(select_modifiers(&props, true, fourcc, &display), vec![13]);

        assert_eq!(
            choose_export_plan(&props, true, fourcc, &display, true, |m| m == 13),
            Some(DmabufPlan::ModifierList(vec![13]))
        );
        assert_eq!(
            choose_export_plan(&props, true, fourcc, &display, true, |_| false),
            Some(DmabufPlan::Linear)
        );
        assert_eq!(
            choose_export_plan(&props, false, fourcc, &display, true, |_| true),
            Some(DmabufPlan::Linear)
        );
        assert_eq!(
            choose_export_plan(&props, true, fourcc, &display, false, |_| false),
            None
        );
        assert_eq!(
            choose_export_plan(&props, true, fourcc, &[], true, |_| true),
            None
        );
    }

    #[test]
    fn export_dmabuf_succeeds_or_falls_back_cleanly_on_vulkan_device() {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let id = DeviceEntry::register(device, queue, Some(adapter));
        let entry = DeviceEntry::get(id).expect("the device");
        let fourcc = dmabuf_fourcc(wgpu::TextureFormat::Rgba8Unorm, true).expect("fourcc");
        let formats = [(fourcc, DRM_FORMAT_MOD_LINEAR)];

        let unsupported_err = export_dmabuf(
            &entry,
            8,
            8,
            wgpu::TextureFormat::Rgba32Float,
            true,
            &formats,
        )
        .err()
        .expect("unsupported format");
        assert_eq!(unsupported_err.name, ErrorName::Unsupported);

        match export_dmabuf(
            &entry,
            8,
            8,
            wgpu::TextureFormat::Rgba8Unorm,
            true,
            &formats,
        ) {
            Ok(mut exported) => {
                use std::os::fd::AsRawFd;

                assert!(exported.stride > 0);
                assert_eq!(exported.fourcc, fourcc);
                assert!(exported.fd.as_raw_fd() >= 0);
                assert_eq!(exported.modifier, DRM_FORMAT_MOD_LINEAR);
                assert_eq!(exported.offset % 4, 0);
                assert!(exported.opaque);
                let src = entry.device.create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d {
                        width: 8,
                        height: 8,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                let first = copy_to_dmabuf(&entry, &src, &mut exported).expect("first copy");
                entry
                    .device
                    .poll(wgpu::PollType::Wait {
                        submission_index: Some(first),
                        timeout: Some(Duration::from_secs(5)),
                    })
                    .expect("first poll");
                assert!(exported.in_general);
                let second = copy_to_dmabuf(&entry, &src, &mut exported).expect("second copy");
                entry
                    .device
                    .poll(wgpu::PollType::Wait {
                        submission_index: Some(second),
                        timeout: Some(Duration::from_secs(5)),
                    })
                    .expect("second poll");
            }
            Err(err) => {
                assert_eq!(err.name, ErrorName::Unsupported, "{err}");
            }
        }
        registry::release(id);
    }
}

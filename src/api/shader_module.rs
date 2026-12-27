use nsh_core::{JsonValue, prelude::*};
use serde::Deserialize;
use serde_json::json;

use crate::{
    api::device::DeviceEntry,
    convert::parse,
    emulate,
    error::guard,
    registry::{self, Id},
};

#[derive(Clone)]
pub struct ShaderModuleEntry {
    pub module: wgpu::ShaderModule,
    pub device: Id,
    pub(crate) code: std::sync::Arc<str>,
}

impl ShaderModuleEntry {
    pub fn lookup(id: u32) -> Option<Self> {
        registry::get::<ShaderModuleEntry>(id).ok()
    }
}

fn utf16_units(code: &str, byte: usize) -> u64 {
    let mut byte = byte.min(code.len());
    while !code.is_char_boundary(byte) {
        byte -= 1;
    }
    code[..byte].encode_utf16().count() as u64
}

fn spec_location(code: &str, l: &wgpu::SourceLocation) -> (u64, u64, u64, u64) {
    let offset = l.offset as usize;
    let end = offset + l.length as usize;
    let line_start = code[..offset.min(code.len())]
        .rfind('\n')
        .map_or(0, |i| i + 1);
    let offset16 = utf16_units(code, offset);
    let line_pos = offset16 - utf16_units(code, line_start) + 1;
    (
        l.line_number as u64,
        line_pos,
        offset16,
        utf16_units(code, end) - offset16,
    )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShaderModuleDescriptor {
    #[serde(default)]
    label: String,
    code: String,
    #[serde(default)]
    #[allow(dead_code)]
    compilation_hints: Vec<JsonValue>,
}

#[module]
pub struct WgpuShaderModule;

#[module]
impl WgpuShaderModule {
    pub fn create(device: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let desc: ShaderModuleDescriptor = parse("GPUShaderModuleDescriptor", descriptor)?;
            let code: std::sync::Arc<str> = desc.code.into();
            let rewritten = (!emulate::has_external_textures(&entry.device))
                .then(|| emulate::without_external_textures(&code))
                .flatten();
            let module = entry
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some(desc.label.as_str()).filter(|l| !l.is_empty()),
                    source: wgpu::ShaderSource::Wgsl(rewritten.as_deref().unwrap_or(&code).into()),
                });
            Ok(registry::insert(ShaderModuleEntry {
                module,
                device,
                code,
            }))
        })
    }

    pub fn compilation_info(module: u32) -> Result<Vec<JsonValue>, String> {
        guard(|| {
            let entry = registry::get::<ShaderModuleEntry>(module)?;
            let info = pollster::block_on(entry.module.get_compilation_info());
            Ok(info
                .messages
                .into_iter()
                .map(|m| {
                    let kind = match m.message_type {
                        wgpu::CompilationMessageType::Error => "error",
                        wgpu::CompilationMessageType::Warning => "warning",
                        wgpu::CompilationMessageType::Info => "info",
                    };
                    let (line, pos, offset, length) = m
                        .location
                        .map_or((0, 0, 0, 0), |l| spec_location(&entry.code, &l));
                    json!({
                        "message": m.message,
                        "type": kind,
                        "lineNum": line,
                        "linePos": pos,
                        "offset": offset,
                        "length": length,
                    })
                })
                .collect())
        })
    }
}

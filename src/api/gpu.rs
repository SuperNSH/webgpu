use nsh_core::{JsonValue, prelude::*};
use serde::Deserialize;

use crate::{
    api::{adapter::AdapterEntry, device::DeviceEntry},
    convert::{de, parse},
    error::{NativeError, guard},
    instance::{RequestAdapter, instance, request_adapter},
    pending, pump,
    registry::{self, Id},
};

#[cfg(target_arch = "wasm32")]
pub(crate) async fn blocking<R>(f: impl FnOnce() -> R) -> Result<R, std::convert::Infallible> {
    Ok(f())
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestAdapterOptions {
    #[serde(default, deserialize_with = "de::opt")]
    power_preference: Option<wgpu::PowerPreference>,
    #[serde(default)]
    force_fallback_adapter: bool,
    #[serde(default)]
    feature_level: Option<String>,
}

fn is_known_feature_level(level: Option<&str>) -> bool {
    matches!(level, None | Some("core") | Some("compatibility"))
}

#[module]
pub struct Wgpu;

#[module]
impl Wgpu {
    pub async fn request_adapter(options: JsonValue) -> Result<Option<u32>, String> {
        let options: RequestAdapterOptions =
            parse("GPURequestAdapterOptions", options).map_err(String::from)?;
        if !is_known_feature_level(options.feature_level.as_deref()) {
            return Ok(None);
        }
        // why: wgpu 30.0.2 has no feature_level or compatibility adapters, so "compatibility" returns the core adapter.
        let request = RequestAdapter {
            power_preference: options.power_preference.unwrap_or_default(),
            force_fallback_adapter: options.force_fallback_adapter,
        };
        let adapter = blocking(move || request_adapter(&request))
            .await
            .map_err(|e| NativeError::operation(format!("requestAdapter: {e}")))?;
        Ok(adapter.map(|adapter| {
            registry::insert(AdapterEntry {
                adapter,
                fallback: options.force_fallback_adapter,
            })
        }))
    }

    pub fn preferred_canvas_format() -> String {
        if cfg!(target_os = "android") {
            "rgba8unorm".into()
        } else {
            "bgra8unorm".into()
        }
    }

    pub fn wgsl_language_features() -> Vec<String> {
        instance()
            .wgsl_language_features()
            .iter_names()
            .map(|(name, _)| name.to_ascii_lowercase())
            .collect()
    }

    pub async fn wait(ticket: u32) -> Result<(), String> {
        pending::wait(ticket).await.map_err(String::from)
    }

    pub fn purge_gpu_resources() {
        for device in DeviceEntry::every_device() {
            pump::purge(&device);
        }
    }

    pub fn release(id: u32) -> Result<(), String> {
        guard(|| {
            registry::release(id as Id);
            Ok(())
        })
    }

    pub fn release_many(ids: Vec<u32>) -> Result<(), String> {
        guard(|| {
            registry::release_many(&ids);
            Ok(())
        })
    }

    pub fn object_count() -> u32 {
        registry::len() as u32
    }

    pub fn alive(id: u32) -> bool {
        registry::contains(id as Id)
    }
}

#[cfg(test)]
mod tests {
    use super::{Wgpu, is_known_feature_level};

    #[test]
    fn recognizes_spec_feature_levels() {
        assert!(is_known_feature_level(None));
        assert!(is_known_feature_level(Some("core")));
        assert!(is_known_feature_level(Some("compatibility")));
        assert!(!is_known_feature_level(Some("foobar")));
        assert!(!is_known_feature_level(Some("")));
        assert!(!is_known_feature_level(Some("CORE")));
    }

    #[test]
    fn unknown_feature_level_returns_none() {
        let options = serde_json::json!({ "featureLevel": "foobar" });
        let result = pollster::block_on(Wgpu::request_adapter(options));
        assert_eq!(result, Ok(None));
    }
}

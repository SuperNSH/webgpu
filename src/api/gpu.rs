use nsh_core::{JsonValue, prelude::*};
use serde::Deserialize;

use crate::{
    api::adapter::AdapterEntry,
    convert::parse,
    error::{NativeError, guard},
    instance::{RequestAdapter, instance, request_adapter},
    pending,
    registry::{self, Id},
};

#[cfg(target_arch = "wasm32")]
pub(crate) async fn blocking<R>(f: impl FnOnce() -> R) -> Result<R, std::convert::Infallible> {
    Ok(f())
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestAdapterOptions {
    #[serde(default)]
    power_preference: Option<wgpu::PowerPreference>,
    #[serde(default)]
    force_fallback_adapter: bool,
    #[serde(default)]
    #[allow(dead_code)]
    feature_level: Option<String>,
}

#[module]
pub struct Wgpu;

#[module]
impl Wgpu {
    pub async fn request_adapter(options: JsonValue) -> Result<Option<u32>, String> {
        let options: RequestAdapterOptions =
            parse("GPURequestAdapterOptions", options).map_err(String::from)?;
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
        for _ in 0..8 {
            let device = match pending::check(ticket)? {
                Ok(outcome) => return outcome.map_err(String::from),
                Err(device) => device,
            };
            let polled =
                match blocking(move || device.poll(wgpu::PollType::wait_indefinitely())).await {
                    Ok(polled) => polled.map(drop).map_err(|e| e.to_string()),
                    #[allow(unreachable_code, unused_variables)]
                    Err(e) => Err(e.to_string()),
                };
            if let Err(e) = polled {
                pending::forget(ticket);
                return Err(NativeError::operation(format!("poll: {e}")).into());
            }
        }
        pending::forget(ticket);
        Err(NativeError::operation("the GPU did not finish the work").into())
    }

    pub fn release(id: u32) -> Result<(), String> {
        guard(|| {
            registry::release(id as Id);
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

use nsh_webgpu::api::{adapter::WgpuAdapter, device::WgpuDevice};
use serde_json::json;

use crate::common::{adapter, assert_throws, block};

const LIMITS: &[&str] = &[
    "maxTextureDimension1D",
    "maxTextureDimension2D",
    "maxTextureDimension3D",
    "maxTextureArrayLayers",
    "maxBindGroups",
    "maxBindGroupsPlusVertexBuffers",
    "maxBindingsPerBindGroup",
    "maxDynamicUniformBuffersPerPipelineLayout",
    "maxDynamicStorageBuffersPerPipelineLayout",
    "maxSampledTexturesPerShaderStage",
    "maxSamplersPerShaderStage",
    "maxStorageBuffersPerShaderStage",
    "maxStorageTexturesPerShaderStage",
    "maxUniformBuffersPerShaderStage",
    "maxUniformBufferBindingSize",
    "maxStorageBufferBindingSize",
    "minUniformBufferOffsetAlignment",
    "minStorageBufferOffsetAlignment",
    "maxVertexBuffers",
    "maxBufferSize",
    "maxVertexAttributes",
    "maxVertexBufferArrayStride",
    "maxInterStageShaderVariables",
    "maxColorAttachments",
    "maxColorAttachmentBytesPerSample",
    "maxComputeWorkgroupStorageSize",
    "maxComputeInvocationsPerWorkgroup",
    "maxComputeWorkgroupSizeX",
    "maxComputeWorkgroupSizeY",
    "maxComputeWorkgroupSizeZ",
    "maxComputeWorkgroupsPerDimension",
    "maxImmediateSize",
    "maxStorageBuffersInVertexStage",
    "maxStorageBuffersInFragmentStage",
    "maxStorageTexturesInVertexStage",
    "maxStorageTexturesInFragmentStage",
];

fn driver_can_render_rg11b10ufloat() -> bool {
    let format = nsh_webgpu::instance::request_adapter(&Default::default())
        .expect("an adapter on this machine")
        .get_texture_format_features(wgpu::TextureFormat::Rg11b10Ufloat);
    format
        .allowed_usages
        .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
        && format
            .flags
            .contains(wgpu::TextureFormatFeatureFlags::BLENDABLE)
}

#[test]
fn adapter_features_are_spec_names_and_all_of_them_can_be_required() {
    let adapter = adapter();
    let features = WgpuAdapter::features(adapter).unwrap();
    eprintln!("adapter features: {features:?}");
    assert!(features.contains(&"core-features-and-limits".to_owned()));
    let ios_simulator = cfg!(all(target_os = "ios", target_abi = "sim"));
    let has = |name: &str| features.iter().any(|f| f == name);
    assert!(
        ios_simulator || has("depth-clip-control"),
        "depth-clip-control"
    );
    if cfg!(target_os = "android") {
        assert_eq!(
            has("rg11b10ufloat-renderable"),
            driver_can_render_rg11b10ufloat(),
            "rg11b10ufloat-renderable"
        );
    } else {
        assert!(
            ios_simulator || has("rg11b10ufloat-renderable"),
            "rg11b10ufloat-renderable"
        );
    }
    assert!(
        has("texture-compression-bc")
            || (has("texture-compression-etc2") && has("texture-compression-astc")),
        "{features:?}"
    );
    assert!(features.iter().all(|f| !f.is_empty()));
    let device = block(WgpuAdapter::request_device(
        adapter,
        json!({ "requiredFeatures": features }),
    ))
    .unwrap();
    assert_eq!(WgpuDevice::features(device).unwrap(), features);
    let plain = block(WgpuAdapter::request_device(
        crate::common::adapter(),
        json!({}),
    ))
    .unwrap();
    assert_eq!(
        WgpuDevice::features(plain).unwrap(),
        vec!["core-features-and-limits"]
    );
    for name in ["texture-formats-tier2", "chromium-experimental-foo"] {
        let result = block(WgpuAdapter::request_device(
            crate::common::adapter(),
            json!({ "requiredFeatures": [name] }),
        ));
        assert_throws(result, "TypeError");
    }
}

#[test]
fn limits_have_every_spec_name_and_the_spec_bounds() {
    let adapter = adapter();
    let limits = WgpuAdapter::limits(adapter).unwrap();
    for name in LIMITS {
        assert!(limits[name].as_f64().unwrap() >= 0.0, "{name}");
    }
    assert_eq!(limits.as_object().unwrap().len(), LIMITS.len());
    let get = |n: &str| limits[n].as_f64().unwrap();
    assert!(get("maxBindGroupsPlusVertexBuffers") > get("maxBindGroups"));
    assert_eq!(get("minStorageBufferOffsetAlignment").log2() % 1.0, 0.0);
    assert_eq!(get("minUniformBufferOffsetAlignment").log2() % 1.0, 0.0);
    assert!(get("maxTextureDimension1D") >= 2048.0);
    assert!(get("maxTextureDimension2D") >= 2048.0);
    assert!(get("maxTextureDimension3D") >= 256.0);
    let device = block(WgpuAdapter::request_device(
        adapter,
        json!({ "requiredLimits": {
            "maxBufferSize": 4 * 1024 * 1024,
            "maxComputeWorkgroupStorageSize": get("maxComputeWorkgroupStorageSize").min(16352.0),
            "maxComputeWorkgroupsPerDimension": get("maxComputeWorkgroupsPerDimension").min(65535.0),
            "maxStorageBufferBindingSize": get("maxStorageBufferBindingSize").min(268435456.0),
            "maxComputeWorkgroupSizeX": get("maxComputeWorkgroupSizeX").min(512.0),
            "maxComputeInvocationsPerWorkgroup": get("maxComputeInvocationsPerWorkgroup").min(512.0),
            "maxBindGroupsPlusVertexBuffers": 24,
        } }),
    ))
    .unwrap();
    let device_limits = WgpuDevice::limits(device).unwrap();
    assert_eq!(
        device_limits["maxBufferSize"],
        json!(256.0 * 1024.0 * 1024.0)
    );
    assert_eq!(
        device_limits["maxComputeInvocationsPerWorkgroup"],
        json!(get("maxComputeInvocationsPerWorkgroup").min(512.0))
    );
    for limits in [
        json!({ "maxBindGroups": get("maxBindGroups") + 1.0 }),
        json!({ "maxFoo": 1 }),
    ] {
        assert_throws(
            block(WgpuAdapter::request_device(
                crate::common::adapter(),
                json!({ "requiredLimits": limits }),
            )),
            "OperationError",
        );
    }
}

#[test]
fn adapter_info_fields() {
    let info = WgpuAdapter::info(adapter()).unwrap();
    for key in [
        "vendor",
        "architecture",
        "device",
        "description",
        "subgroupMinSize",
        "subgroupMaxSize",
        "isFallbackAdapter",
    ] {
        assert!(info.get(key).is_some(), "{key}");
    }
    let software = [
        "swiftshader",
        "llvmpipe",
        "lavapipe",
        "microsoft basic render",
    ]
    .iter()
    .any(|s| {
        info["description"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains(s)
    });
    assert_eq!(info["isFallbackAdapter"], software);
}

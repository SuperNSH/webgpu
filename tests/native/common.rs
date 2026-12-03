use std::sync::OnceLock;

use nsh_webgpu::api::{adapter::WgpuAdapter, gpu::Wgpu};
use serde_json::json;

pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .expect("a runtime")
    })
}

pub(crate) fn block<F: Future>(future: F) -> F::Output {
    runtime().block_on(future)
}

pub(crate) fn device() -> u32 {
    let adapter = block(Wgpu::request_adapter(json!({})))
        .expect("requestAdapter")
        .expect("an adapter on this machine");
    block(WgpuAdapter::request_device(adapter, json!({}))).expect("requestDevice")
}

pub(crate) fn wait(ticket: u32) -> Result<(), String> {
    block(Wgpu::wait(ticket))
}

pub mod entries;
pub mod views;

#[cfg(all(feature = "surfaces", target_os = "android"))]
pub mod android;
#[cfg(all(feature = "surfaces", any(target_os = "macos", target_os = "ios")))]
pub mod apple;
#[cfg(not(target_arch = "wasm32"))]
#[cfg(any(test, all(feature = "surfaces", target_os = "android")))]
pub(crate) mod frame_rate;
#[cfg(all(feature = "surfaces", target_os = "ios"))]
pub mod ios;
#[cfg(all(feature = "surfaces", target_os = "linux"))]
pub mod linux;
#[cfg(all(feature = "surfaces", target_os = "macos"))]
pub mod macos;
pub mod offscreen;
#[cfg(target_arch = "wasm32")]
pub mod web;
#[cfg(all(feature = "surfaces", windows))]
pub mod windows;

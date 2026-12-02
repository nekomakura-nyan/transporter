//! N-API bindings for `web-transporter`.
//!
//! Keep this crate thin: it only translates JavaScript values into the
//! `transporter-core` / `transporter-abi` types. All HTTP and routing logic
//! belongs in the core crates.

#![deny(clippy::all)]

use napi_derive::napi;

/// Version of the native binding crate.
#[napi]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Version of the `transporter-abi` seam.
#[napi(js_name = "abiVersion")]
pub fn abi_version() -> u32 {
    transporter_core::ABI_VERSION
}

/// Human-readable core banner.
#[napi]
pub fn describe() -> String {
    transporter_core::describe()
}

/// The Rust target this addon was built for, e.g. `x86_64-windows`.
#[napi(js_name = "nativeTarget")]
pub fn native_target() -> String {
    format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS)
}

/// Minimal round-trip used by the M0 smoke test.
#[napi]
pub fn hello(name: Option<String>) -> String {
    match name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => format!("Hello, {name}!"),
        _ => "Hello, world!".to_string(),
    }
}

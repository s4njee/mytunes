//! flutter_rust_bridge API surface of the Rust core for the mobile app.
//!
//! Public functions under [`api`] are exported to Dart by
//! `flutter_rust_bridge_codegen generate` (run from `apps/mobile`).

#[cfg(target_os = "android")]
mod android;
pub mod api;
mod frb_generated;
mod media_storage;

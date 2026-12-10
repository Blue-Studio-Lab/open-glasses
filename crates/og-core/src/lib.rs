//! og-core: the portable brain of Open Glasses.
//!
//! Pure logic with no I/O, shared by the hub (Rust), the iOS app (via UniFFI) and
//! the Android app (via UniFFI): frame selection, image token budgeting,
//! context building with prompt caching, model routing, SSE parsing and
//! sentence splitting for streaming speech.

pub mod budget;
pub mod context;
pub mod frame;
pub mod router;
pub mod speech;
pub mod sse;
pub mod vision;

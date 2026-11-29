//! Antigravity CLI through the real daemon, with a stand-in for `agy`: see
//! `integrations/antigravity/e2e.rs`.
#![cfg(target_os = "linux")]

mod runtime_support;

#[path = "../../../../integrations/antigravity/e2e.rs"]
mod e2e;

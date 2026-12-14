//! Explicit installation and invocation for trusted, local Modleaf plug-ins.
//!
//! This process runner limits protocol bytes and execution time. It is not an
//! operating-system sandbox. A plug-in runs under the account of the host.

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
use std::path::Path;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
use anyhow::Result;
use modleaf_sdk::Manifest;
use serde::Serialize;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod fs;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod local;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod process;

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use local::{Runtime, scaffold};

/// A validated installed manifest and its recorded executable digest.
#[derive(Clone, Debug, Serialize)]
pub struct Installed {
    pub manifest: Manifest,
    pub enabled: bool,
    pub sha256: String,
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub struct Runtime;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
impl Runtime {
    pub fn new(_: &Path) -> Self {
        Self
    }
    pub fn list(&self) -> Result<Vec<Installed>> {
        anyhow::bail!("local plug-ins require macOS or Linux")
    }
    pub fn install(&self, _: &Path, _: &Path) -> Result<Installed> {
        anyhow::bail!("local plug-ins require macOS or Linux")
    }
    pub fn set_enabled(&self, _: &str, _: bool) -> Result<()> {
        anyhow::bail!("local plug-ins require macOS or Linux")
    }
    pub fn run(&self, _: &str, _: &str, _: &str) -> Result<String> {
        anyhow::bail!("local plug-ins require macOS or Linux")
    }
    pub fn uninstall(&self, _: &str) -> Result<()> {
        anyhow::bail!("local plug-ins require macOS or Linux")
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn scaffold(_: &Path, _: &str, _: &str) -> Result<()> {
    anyhow::bail!("local plug-in scaffolding requires macOS or Linux")
}

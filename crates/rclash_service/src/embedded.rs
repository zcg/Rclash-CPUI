//! Experimental in-process Rust kernel hosting (issue #14).
//!
//! The service binary is the long-lived, privileged process, so hosting a Rust
//! kernel here removes the child-process supervisor, pipe/loopback controller
//! hop, and process restart on reload/TUN changes. Every backend is behind an
//! opt-in Cargo feature; the default build links none of this and keeps
//! spawning external binaries exactly as before.
//!
//! Upstream status at the pinned revisions (see
//! `docs/plans/embedded-rust-kernels.md` for the full evaluation):
//!
//! * `meow-rs` — engine assembly lives in the private `meow-app/src/main.rs`
//!   `run(...)`; there is no public library constructor yet. Enabling
//!   `embedded-meow` compiles the host contract below so the service can be
//!   wired as soon as the upstream `embedded::launch` entry lands.
//! * `clash-rs` — `clash-lib` requires nightly (`#![feature(ip)]`,
//!   `#![feature(duration_millis_float)]`) while this workspace pins stable
//!   Rust 1.100; it stays behind `embedded-clash-rs` and reports why.
//! * `concord` — exposes an IPC core plus an Android-only in-process C API;
//!   desktop in-process embedding remains behind `embedded-concord`.

use std::path::PathBuf;

/// Engine requested from the embedded host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddedEngine {
    Meow,
    ClashRs,
    Concord,
}

impl EmbeddedEngine {
    pub fn name(self) -> &'static str {
        match self {
            Self::Meow => "meow-rs",
            Self::ClashRs => "clash-rs",
            Self::Concord => "concord",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "meow" | "meow-rs" => Some(Self::Meow),
            "clash-rs" | "clashrs" => Some(Self::ClashRs),
            "concord" => Some(Self::Concord),
            _ => None,
        }
    }

    /// Whether this binary was built with the matching Cargo feature.
    pub fn compiled_in(self) -> bool {
        match self {
            Self::Meow => cfg!(feature = "embedded-meow"),
            Self::ClashRs => cfg!(feature = "embedded-clash-rs"),
            Self::Concord => cfg!(feature = "embedded-concord"),
        }
    }
}

/// Request handed to an embedded kernel. Paths are resolved by the caller
/// (`rclash_backend` runtime config staging) before crossing this boundary.
#[derive(Debug, Clone)]
pub struct EmbeddedLaunch {
    pub engine: EmbeddedEngine,
    pub runtime_dir: PathBuf,
    pub config_path: PathBuf,
    pub controller_endpoint: String,
    pub controller_secret: String,
    pub log_level: String,
}

/// Handle to a running in-process kernel. Dropping it triggers graceful stop;
/// `shutdown` waits for listeners and tunnels to release their resources.
pub struct EmbeddedHandle {
    pub engine: EmbeddedEngine,
    pub controller_endpoint: String,
    stop: Option<Box<dyn FnOnce() + Send>>,
}

impl EmbeddedHandle {
    pub fn new(
        engine: EmbeddedEngine,
        controller_endpoint: String,
        stop: impl FnOnce() + Send + 'static,
    ) -> Self {
        Self {
            engine,
            controller_endpoint,
            stop: Some(Box::new(stop)),
        }
    }

    pub fn shutdown(mut self) {
        if let Some(stop) = self.stop.take() {
            stop();
        }
    }
}

impl Drop for EmbeddedHandle {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop();
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EmbeddedError {
    #[error(
        "embedded kernel {0} is not compiled into this service build (enable its Cargo feature)"
    )]
    FeatureDisabled(&'static str),
    #[error("embedded kernel {0} is compiled in but has no library entry at the pinned upstream revision: {1}")]
    UpstreamEntryMissing(&'static str, &'static str),
    #[error("embedded kernel launch failed: {0}")]
    Launch(String),
}

/// Engines compiled into this service binary.
pub fn available_engines() -> Vec<EmbeddedEngine> {
    [
        EmbeddedEngine::Meow,
        EmbeddedEngine::ClashRs,
        EmbeddedEngine::Concord,
    ]
    .into_iter()
    .filter(|engine| engine.compiled_in())
    .collect()
}

/// Launch a kernel inside the service process.
///
/// The feature-specific backends are intentionally isolated here so the
/// external-process supervisor in `rclash_backend::core_supervisor` does not
/// have to change for callers that keep the default feature set.
pub async fn launch(request: EmbeddedLaunch) -> Result<EmbeddedHandle, EmbeddedError> {
    if !request.engine.compiled_in() {
        return Err(EmbeddedError::FeatureDisabled(request.engine.name()));
    }
    match request.engine {
        EmbeddedEngine::Meow => launch_meow(request).await,
        EmbeddedEngine::ClashRs => launch_clash_rs(request).await,
        EmbeddedEngine::Concord => launch_concord(request).await,
    }
}

#[cfg(feature = "embedded-meow")]
async fn launch_meow(_request: EmbeddedLaunch) -> Result<EmbeddedHandle, EmbeddedError> {
    Err(EmbeddedError::UpstreamEntryMissing(
        "meow-rs",
        "meow-app is a binary-only crate; `run` in crates/meow-app/src/main.rs must move into a public library function",
    ))
}

#[cfg(not(feature = "embedded-meow"))]
async fn launch_meow(_request: EmbeddedLaunch) -> Result<EmbeddedHandle, EmbeddedError> {
    Err(EmbeddedError::FeatureDisabled("meow-rs"))
}

#[cfg(feature = "embedded-clash-rs")]
async fn launch_clash_rs(_request: EmbeddedLaunch) -> Result<EmbeddedHandle, EmbeddedError> {
    Err(EmbeddedError::UpstreamEntryMissing(
        "clash-rs",
        "clash-lib requires nightly Rust (`feature(ip)`, `feature(duration_millis_float)`) and is not compatible with the workspace toolchain",
    ))
}

#[cfg(not(feature = "embedded-clash-rs"))]
async fn launch_clash_rs(_request: EmbeddedLaunch) -> Result<EmbeddedHandle, EmbeddedError> {
    Err(EmbeddedError::FeatureDisabled("clash-rs"))
}

#[cfg(feature = "embedded-concord")]
async fn launch_concord(_request: EmbeddedLaunch) -> Result<EmbeddedHandle, EmbeddedError> {
    Err(EmbeddedError::UpstreamEntryMissing(
        "concord",
        "the in-process C API is Android-only; desktop integration still uses the authenticated IPC core",
    ))
}

#[cfg(not(feature = "embedded-concord"))]
async fn launch_concord(_request: EmbeddedLaunch) -> Result<EmbeddedHandle, EmbeddedError> {
    Err(EmbeddedError::FeatureDisabled("concord"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(engine: EmbeddedEngine) -> EmbeddedLaunch {
        EmbeddedLaunch {
            engine,
            runtime_dir: PathBuf::from("runtime"),
            config_path: PathBuf::from("runtime/config.yaml"),
            controller_endpoint: "127.0.0.1:9090".into(),
            controller_secret: "secret".into(),
            log_level: "info".into(),
        }
    }

    #[test]
    fn engine_names_round_trip() {
        for engine in [
            EmbeddedEngine::Meow,
            EmbeddedEngine::ClashRs,
            EmbeddedEngine::Concord,
        ] {
            assert_eq!(EmbeddedEngine::from_name(engine.name()), Some(engine));
        }
        assert_eq!(EmbeddedEngine::from_name("unknown"), None);
    }

    #[test]
    fn available_engines_matches_features() {
        let available = available_engines();
        assert_eq!(
            available.contains(&EmbeddedEngine::Meow),
            cfg!(feature = "embedded-meow")
        );
        assert_eq!(
            available.contains(&EmbeddedEngine::ClashRs),
            cfg!(feature = "embedded-clash-rs")
        );
        assert_eq!(
            available.contains(&EmbeddedEngine::Concord),
            cfg!(feature = "embedded-concord")
        );
    }

    #[tokio::test]
    async fn launch_reports_feature_or_upstream_status() {
        let result = launch(sample(EmbeddedEngine::Meow)).await;
        match result {
            Err(EmbeddedError::FeatureDisabled("meow-rs")) => {
                if cfg!(feature = "embedded-meow") { panic!("expected meow feature disabled"); }
            }
            Err(EmbeddedError::UpstreamEntryMissing("meow-rs", _)) => {
                if !cfg!(feature = "embedded-meow") { panic!("expected meow feature enabled"); }
            }
            Ok(_) => panic!("no embedded meow entry exists at the pinned revision"),
            Err(other) => panic!("unexpected error: {other}"),
        }
    }
}

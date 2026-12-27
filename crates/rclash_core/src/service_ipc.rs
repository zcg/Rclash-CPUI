//! Wire protocol between the app and `rclash_service`.
//! Each frame is a little-endian `u32` length followed by one JSON message.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_UNIX_SOCKET: &str = "/var/run/rclash-service.sock";
pub const DEFAULT_WINDOWS_PIPE: &str = r"\\.\pipe\rclash-service";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServiceRequest {
    Ping,
    Status,
    StartCore {
        binary_path: PathBuf,
        expected_sha256: Option<String>,
        /// Explicit engine kind from the client so custom-renamed binaries (e.g. `my-core.exe`)
        /// are recognized correctly. Older clients omit this field.
        #[serde(default)]
        engine: Option<crate::config::CoreEngine>,
        config_yaml: String,
        #[serde(default)]
        geodb_sources: Vec<(String, PathBuf)>,
        #[serde(default)]
        sysproxy_backup_json: Option<String>,
        #[serde(default)]
        controller_addr: Option<String>,
        /// Optional Concord embedded-host IPC parameters. Older services ignore this field
        /// and launch the core with `concord run` (HTTP mode) as before.
        #[serde(default)]
        concord_ipc: Option<ConcordIpcLaunch>,
        #[serde(default)]
        concord_tsnet_lib: Option<PathBuf>,
    },
    ReloadConfig {
        config_yaml: String,
    },
    StopCore,
}

/// Parameters telling `rclash_service` to launch Concord in embedded-host mode: the core dials
/// 127.0.0.1:`listen_port` and authenticates with the 32-hex-digit session `token` via stdin.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConcordIpcLaunch {
    pub listen_port: u16,
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServiceResponse {
    Pong {
        version: String,
        protocol_version: u32,
    },
    Started {
        pid: u32,
        isolated_runtime_dir: PathBuf,
        #[serde(default)]
        controller_addr: Option<String>,
        #[serde(default)]
        controller_secret: Option<String>,
    },
    Reloaded,
    Stopped,
    Status {
        running: bool,
        pid: Option<u32>,
        owner_key: Option<String>,
        isolated_runtime_dir: Option<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_exit_error: Option<String>,
    },
    Error {
        code: String,
        message: String,
    },
}

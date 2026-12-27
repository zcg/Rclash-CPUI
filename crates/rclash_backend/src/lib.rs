pub mod backoff;
#[macro_use]
pub(crate) mod ts_forward;
pub mod client;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod concord_ipc;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub mod core_supervisor;
pub mod delay_cache;
pub mod diagnose;
pub mod diff;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub mod discovery;
pub mod external_backend;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub mod geodb;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub mod importer;
pub mod net_egress;
pub mod override_pipeline;
pub mod profile_sync;
pub mod proxy_chain;
pub mod retry;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub mod script_engine;
pub mod storage;
pub mod streams;
pub mod subscription;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub mod sysproxy;
pub mod sysproxy_watch;
pub mod transport;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub mod tun_service;

pub use client::MihomoClient;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use core_supervisor::verge_controller_socket_candidates;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub use core_supervisor::{
    current_target_os_arch, detect_active_tun_collision, detect_active_verge_controller,
    detect_collisions, install_core_binary, install_core_binary_for_engine,
    managed_controller_endpoint, parse_macos_tun_collision_from_netstat, resolve_core_binary,
    resolve_core_binary_for_engine, resolve_core_binary_with_context,
    resolve_core_binary_with_context_for_engine, rust_target_triple_for_os_arch,
    select_release_asset, select_release_asset_for_engine, sha256_file, verify_and_extract_archive,
    verify_and_extract_archive_for_engine, verify_sha256_file, CollisionKind, CollisionReport,
    CoreBinarySource, CoreReleaseAsset, CoreReleaseManager, CoreSupervisor, ManagedCoreBackend,
    ManagedCoreConfig, ManagedRuntimeHandle, ResolvedCoreBinary,
};
pub use diff::{
    compute_yaml_diff, compute_yaml_diff_async, DiffPreview, MAX_PREVIEW_HUNKS,
    MAX_SYNC_DIFF_BYTES, MAX_SYNC_DIFF_LINES,
};
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub use discovery::{default_discovery_candidates, discover_local_endpoints, probe_endpoint};
pub use external_backend::{ExternalCoreBackend, StreamPlan, StreamViewMode};
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub use geodb::{GeoDbAssetSpec, GeoDbFileStatus, GeoDbManager, GEODB_ASSETS};
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub use importer::{
    default_clash_verge_dirs, detect_flclash_dir, import_profiles, ClashVergeImporter,
    ImportReport, ImportedCoreSettings, SkippedImportItem,
};
pub use net_egress::{
    best_interface_name as best_egress_interface_name, interface_exists as interface_exists_info,
    is_virtual_candidate as is_virtual_interface_candidate,
    list_interface_candidates as list_interface_candidates_info,
    resolve_outbound_interface as resolve_outbound_interface_name,
};
pub use override_pipeline::{
    apply_yaml_merge, rewrite_interface_in_yaml, ConfigValidator, OverridePipeline,
    PipelineOutcome, RuntimeInjection, YamlSyntaxValidator,
};
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub use override_pipeline::{ConcordCliValidator, MihomoCliValidator};
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub use script_engine::{discover_runner_binary, SubprocessScriptEngine};
pub use storage::ProfileStore;
pub use streams::{
    batch_logs_stream, filter_rules_indices, throttle_connections_stream, ConnectionsTracker,
    CONNECTIONS_THROTTLE_MS, LOGS_THROTTLE_MS, SEARCH_DEBOUNCE_MS,
};
pub use subscription::{
    fetch_url, probe_url_via_proxy, FetchRoute, HttpFetchResponse, ProxyProbeOutcome,
    SubscriptionFetchResult, SubscriptionFetcher,
};
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub use sysproxy::{
    collect_proxy_env_conflicts, detect_proxy_env_conflicts, format_proxy_env_conflict_summary,
    shell_proxy_export_snippet, CrashSafeSystemProxy, DirtyLockRecord, LinuxDesktopProxyKind,
    NicProxySnapshot, OsSystemProxyDriver, ProxyEnvConflict, ProxyEnvSource, RecoveryOutcome,
    SystemProxyBackup, SystemProxyDriver, ProxyOwnership,
};
pub use transport::MihomoTransport;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub use tun_service::{
    applescript_escape, is_path_on_nosuid_mount, linux_setcap_command, service_install_command,
    service_install_command_for_engine, service_sync_core_command, service_sync_mihomo_command,
    service_uninstall_command, sh_single_quote, trusted_service_bin_dir, trusted_service_core_path,
    trusted_service_mihomo_path, DualTrackTunManager, ServiceIpcClient, ServiceStartedSession,
    packaged_service_binary_path, service_readiness, ServiceReadiness, TunTrackStatus,
    LINUX_MIHOMO_CAPS,
};

#[cfg(windows)]
pub(crate) fn hide_console_window(cmd: &mut tokio::process::Command) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn hide_console_window(_cmd: &mut tokio::process::Command) {}

static RUNTIME_WARNINGS: std::sync::OnceLock<std::sync::Mutex<Vec<String>>> = std::sync::OnceLock::new();

pub fn emit_runtime_warning(msg: String) {
    let slot = RUNTIME_WARNINGS.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    if let Ok(mut v) = slot.lock() {
        v.push(msg);
    }
}

pub fn take_runtime_warnings() -> Vec<String> {
    match RUNTIME_WARNINGS.get() {
        Some(slot) => slot.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default(),
        None => Vec::new(),
    }
}

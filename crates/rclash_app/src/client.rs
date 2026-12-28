//! UI-thread state and async operations for the CPUI desktop/mobile client.
//!
//! All network/core work runs on a Tokio runtime; completions are posted back
//! through an event channel and applied on the UI thread in
//! [`Client::drain_events`]. The UI thread also owns a [`cpui::Waker`] so every
//! background event wakes the immediate-mode loop.

use crate::managed::{self, SnapshotData};
use async_channel::{Receiver, Sender};
use cpui::Waker;
use futures::StreamExt;
use rclash_backend::profile_sync::{
    remove_secret_reference, resolve_secret_reference, store_secret_reference, SubscriptionRequest,
    SubscriptionSecrets,
};
use rclash_backend::streams::ConnectionsTracker;
use rclash_backend::{ExternalCoreBackend, ProfileStore};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use rclash_backend::{GeoDbFileStatus, GeoDbManager};
use rclash_core::config::{AppPaths, Preferences, ProfileIndex};
use rclash_core::models::{
    ConnectionKey, ConnectionSnapshot, ConnectionStatusFilter, CoreConfig, CoreConfigPatch,
    CoreEndpoint, CoreVersion, LogEntry, LogLevel, MemorySample, ProxiesSnapshot, ProxyProvider,
    RoutingMode, RuleProvider, TrafficSample,
};
use rclash_core::navigation::NavPage;
use rclash_core::traits::CoreBackend;
use rclash_core::BackendCapabilities;
use rclash_state::RuleSnapshot;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use rclash_backend::ManagedCoreBackend;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub type ImportReport = rclash_backend::ImportReport;

#[cfg(any(target_os = "android", target_os = "ios"))]
#[derive(Debug, Clone, Default)]
pub struct ImportReport {
    pub imported_profiles: Vec<String>,
    pub imported_overrides: Vec<String>,
    pub imported_geodb: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExitIpInfo {
    pub ip: String,
    pub country_code: String,
    pub org: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceProbeStatus {
    Idle,
    Probing,
    Ok(u32),
    Failed,
}

#[derive(Debug, Clone)]
pub struct ServiceProbeEntry {
    pub id: &'static str,
    pub name: &'static str,
    pub url: &'static str,
    pub status: ServiceProbeStatus,
}

impl ServiceProbeEntry {
    pub fn defaults() -> Vec<Self> {
        [
            ("google", "Google", "https://www.gstatic.com/generate_204"),
            ("github", "GitHub", "https://github.com"),
            ("youtube", "YouTube", "https://www.youtube.com/generate_204"),
            ("openai", "OpenAI", "https://openai.com"),
        ]
        .into_iter()
        .map(|(id, name, url)| Self {
            id,
            name,
            url,
            status: ServiceProbeStatus::Idle,
        })
        .collect()
    }
}

/// Bounded coalescing slots for high-frequency state snapshots (latest-value-wins).
/// Unlike an unbounded event queue, each slot holds at most ONE pending payload,
/// so a stalled UI thread can never accumulate dozens of large connection snapshots.
#[derive(Default)]
pub struct SnapshotCoalescer {
    pub memory: std::sync::Mutex<Option<(u64, MemorySample)>>,
    pub connections: std::sync::Mutex<Option<(u64, ConnectionSnapshot)>>,
    pub memory_dirty: std::sync::atomic::AtomicBool,
    pub connections_dirty: std::sync::atomic::AtomicBool,
}

impl SnapshotCoalescer {
    pub fn push_memory(&self, generation: u64, sample: MemorySample) -> bool {
        if let Ok(mut slot) = self.memory.lock() {
            *slot = Some((generation, sample));
            if !self
                .memory_dirty
                .swap(true, std::sync::atomic::Ordering::AcqRel)
            {
                return true; // caller should notify UI
            }
        }
        false
    }

    pub fn push_connections(&self, generation: u64, snapshot: ConnectionSnapshot) -> bool {
        if let Ok(mut slot) = self.connections.lock() {
            *slot = Some((generation, snapshot));
            if !self
                .connections_dirty
                .swap(true, std::sync::atomic::Ordering::AcqRel)
            {
                return true; // caller should notify UI
            }
        }
        false
    }

    pub fn take_memory(&self) -> Option<(u64, MemorySample)> {
        let val = self.memory.lock().ok().and_then(|mut s| s.take());
        self.memory_dirty
            .store(false, std::sync::atomic::Ordering::Release);
        val
    }

    pub fn take_connections(&self) -> Option<(u64, ConnectionSnapshot)> {
        let val = self.connections.lock().ok().and_then(|mut s| s.take());
        self.connections_dirty
            .store(false, std::sync::atomic::Ordering::Release);
        val
    }
}

pub const TRAFFIC_HISTORY: usize = 90;
pub const MAX_LOGS: usize = 2000;

/// Applies the engine feature matrix reported by `/version` (or the engine hint).
fn apply_engine_features_for_host(caps: &mut BackendCapabilities, kind: &str) {
    caps.apply_engine_features(kind);
    // Tailscale management is a local-device capability: only for locally managed cores or
    // the Android embedded host, never a remote/external HTTP endpoint.
    #[cfg(target_os = "android")]
    {
        caps.can_manage_tailscale = true;
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    if !caps.is_managed {
        caps.can_manage_tailscale = false;
    }
    // The Android host talks to the embedded engine over the FFI protocol, which has no
    // rule-disable method (only Concord's HTTP controller route exposes it); keep the rule
    // toggle hidden there instead of failing when it is clicked.
    #[cfg(target_os = "android")]
    {
        caps.can_disable_rules = false;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubRefreshState {
    Idle,
    Updating,
    Success,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Disconnected,
    Connecting,
    Connected,
    Error,
    ManagedStarting,
    ManagedStopping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfilesTab {
    Managed,
    Endpoints,
    Editor,
}

pub enum Event {
    Snapshot {
        generation: u64,
        data: SnapshotData,
    },
    Action {
        message: Option<String>,
        error: Option<String>,
        refresh: bool,
    },
    GroupDelay {
        group: String,
        generation: u64,
        result: Result<BTreeMap<String, u32>, String>,
    },
    NodeDelay {
        name: String,
        generation: u64,
        result: Result<u32, String>,
    },
    Traffic {
        generation: u64,
        sample: TrafficSample,
    },
    TelemetryCoalesced,
    Memory {
        generation: u64,
        sample: MemorySample,
    },
    Connections {
        generation: u64,
        snapshot: ConnectionSnapshot,
    },
    Log {
        generation: u64,
        entry: LogEntry,
    },
    Connect {
        generation: u64,
        effective_port: Option<u16>,
        backend: Option<Arc<dyn CoreBackend>>,
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        managed: Option<Arc<ManagedCoreBackend>>,
        error: Option<String>,
    },
    Profiles {
        index: Result<ProfileIndex, String>,
        message: Option<String>,
    },
    Preview {
        result: rclash_backend::PipelineOutcome,
    },
    SubRefreshStatus {
        id: String,
        state: SubRefreshState,
        error: Option<String>,
        quiet: bool,
    },
    SubBatchRefreshDone {
        updated: usize,
        failed: usize,
        index: Option<ProfileIndex>,
    },
    TailscaleStatus(rclash_core::config::TailscaleStatus),
    TailscaleAction {
        ok: bool,
        message: String,
    },
    TailscalePingDone {
        addr: String,
        text: String,
    },
    TailscaleStatusFetchQuiet,
    TailscaleFetchFinished,
    TailscaleRepairIpc {
        enable: bool,
        op: u64,
    },
    TailscaleApplyFailed {
        enable: bool,
        message: String,
        op: u64,
    },
    RefreshExitIpAfterSwitch,
    Prefs(Box<Preferences>),
    #[cfg(target_os = "android")]
    AndroidCoreReady {
        base_url: String,
        secret: String,
    },
    #[cfg(target_os = "android")]
    AndroidCoreStopped,
    /// Emitted after the VPN service fully stopped so the new active profile can be applied.
    #[cfg(target_os = "android")]
    AndroidRestartRequested,
    #[cfg(target_os = "android")]
    UiBackgrounded,
    #[cfg(target_os = "android")]
    UiForegrounded,
    ExitIp {
        result: Option<ExitIpInfo>,
    },
    ServiceProbe {
        id: &'static str,
        status: ServiceProbeStatus,
    },
    SysProxy {
        enabled: bool,
        error: Option<String>,
        silent: bool,
    },
    SysproxyRegistryChanged,
    ControllerPing {
        generation: u64,
        ok: bool,
    },
    WatchdogTick {
        generation: u64,
    },
    CapabilityResult {
        cap: String,
        unsupported: bool,
        message: Option<String>,
        error: Option<String>,
    },
    InterfaceApplied {
        ok: bool,
        message: String,
    },
    LinkTestFinished {
        ok: bool,
        message: String,
    },
    ServiceStatus {
        running: bool,
    },
    ServiceAction {
        error: Option<String>,
        running: bool,
    },
    TunRestart {
        error: Option<String>,
    },
    CoreExited {
        generation: u64,
        message: String,
    },
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    RestartCoreAfterExit,
    AutoSubRetryNow,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    GeoDb {
        result: Result<(), String>,
        statuses: Vec<GeoDbFileStatus>,
    },
}

/// Minimal encrypted-at-rest style file vault for subscription URLs / controller
/// secrets. On mobile this should be replaced by the platform keystore.
pub struct FileSecrets {
    path: PathBuf,
    values: Mutex<HashMap<String, String>>,
}

impl FileSecrets {
    fn load(data_dir: std::path::PathBuf) -> Self {
        let path = data_dir.join("secrets.json");
        let values = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        Self {
            path,
            values: Mutex::new(values),
        }
    }
    fn flush(&self, values: &HashMap<String, String>) -> Result<(), rclash_core::CoreError> {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let raw = serde_json::to_vec_pretty(values)
            .map_err(|e| rclash_core::CoreError::Serialization(e.to_string()))?;
        rclash_core::config::write_atomic_secure(&self.path, &raw)
            .map_err(|e| rclash_core::CoreError::Transport(e.to_string()))
    }
}

impl SubscriptionSecrets for FileSecrets {
    fn insert(&self, url: &str) -> Result<String, rclash_core::CoreError> {
        let mut values = self.values.lock().unwrap_or_else(|e| e.into_inner());
        let mut n = values.len() as u64 + 1;
        let key = loop {
            let candidate = format!("secret-{n}");
            if !values.contains_key(&candidate) {
                break candidate;
            }
            n += 1;
        };
        values.insert(key.clone(), url.to_owned());
        self.flush(&values)?;
        Ok(key)
    }
    fn get(&self, key: &str) -> Result<String, rclash_core::CoreError> {
        self.values
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
            .ok_or_else(|| rclash_core::CoreError::NotFound("secret".into()))
    }
    fn remove(&self, key: &str) -> Result<(), rclash_core::CoreError> {
        let mut values = self.values.lock().unwrap_or_else(|e| e.into_inner());
        values.remove(key);
        self.flush(&values)
    }
}

fn parse_exit_ip(body: &[u8]) -> Option<ExitIpInfo> {
    let data: serde_json::Value = serde_json::from_slice(body).ok()?;
    let field = |key: &str| {
        data.get(key)?
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    if field("status").is_some_and(|status| status != "success") {
        return None;
    }
    let ip = field("query").or_else(|| field("ip"))?;
    ip.parse::<std::net::IpAddr>().ok()?;
    Some(ExitIpInfo {
        ip: ip.to_owned(),
        country_code: field("countryCode")
            .or_else(|| field("country_code"))
            .unwrap_or_default()
            .to_owned(),
        org: field("org")
            .or_else(|| field("organization"))
            .or_else(|| field("isp"))
            .unwrap_or_default()
            .to_owned(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MsgKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone)]
pub struct MessageItem {
    pub id: u64,
    pub time: String,
    pub kind: MsgKind,
    pub text: String,
}

pub struct Client {
    pub runtime_handle: tokio::runtime::Handle,
    _runtime: Arc<Runtime>,
    tx: Sender<Event>,
    pub rx: Receiver<Event>,
    pub waker: Option<Waker>,
    pub messages: Vec<MessageItem>,
    pub pending_toasts: Vec<(String, MsgKind)>,
    msg_next_id: u64,
    msg_last_notice: Option<String>,
    msg_last_error_seen: Option<String>,
    #[cfg(target_os = "android")]
    pub waker_shared: Arc<Mutex<Option<Waker>>>,
    pub paths: AppPaths,
    pub prefs: Preferences,
    pub secrets: Arc<FileSecrets>,
    pub profile_index: ProfileIndex,
    pub backend: Option<Arc<dyn CoreBackend>>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub managed: Option<Arc<ManagedCoreBackend>>,
    pub generation: u64,
    pub health: Health,
    pub version: Option<CoreVersion>,
    pub config: CoreConfig,
    pub proxies: ProxiesSnapshot,
    pub proxy_providers: Vec<ProxyProvider>,
    pub rules: RuleSnapshot,
    pub rule_providers: Vec<RuleProvider>,
    pub connections: ConnectionsTracker,
    pub logs: VecDeque<LogEntry>,
    pub traffic: VecDeque<(u64, u64)>,
    pub latest_traffic: TrafficSample,
    pub latest_memory: MemorySample,
    coalescer: std::sync::Arc<SnapshotCoalescer>,
    pub health_error: Option<String>,
    pub last_error: Option<String>,
    pub notice: Option<String>,
    pub retry_after: Option<(Instant, RoutingMode)>,
    pub capabilities: BackendCapabilities,
    // Local view state
    pub logs_paused: bool,
    pub logs_level: LogLevel,
    pub logs_search: String,
    pub rules_search: String,
    pub conn_search: String,
    pub conn_status: ConnectionStatusFilter,
    pub conn_sort: usize,
    pub conn_selected: Option<ConnectionKey>,
    pub proxies_search: String,
    pub proxies_group: Option<String>,
    pub delays: HashMap<String, Option<u32>>,
    delay_cache: rclash_backend::delay_cache::DelayCache,
    pub testing_groups: HashSet<String>,
    pub testing_nodes: HashSet<String>,
    pub group_gen: HashMap<String, u64>,
    pub node_gen: HashMap<String, u64>,
    pub profiles_tab: ProfilesTab,
    pub selected_profile_id: Option<String>,
    pub editor_profile_id: Option<String>,
    pub editor_content: String,
    pub editor_dirty: bool,
    pub preview: Option<rclash_backend::PipelineOutcome>,
    pub preview_open: bool,
    pub tailscale_status: Option<rclash_core::config::TailscaleStatus>,
    pub tailscale_busy: bool,
    pub tailscale_disabling: bool,
    pub ts_runtime_touched: bool,
    tailscale_prev_enable: bool,
    tailscale_op_id: u64,
    pending_ts_desired: Option<bool>,
    selection_restored_for_gen: Option<u64>,
    selection_manually_touched: std::collections::BTreeSet<String>,
    pub sub_refresh_states: HashMap<String, SubRefreshState>,
    pub sub_refresh_updated_at: HashMap<String, i64>,
    pub last_home_refresh_at: Option<Instant>,
    pub last_auto_sub_update_at: Option<Instant>,
    pub batch_refresh_running: bool,
    last_batch_silent: bool,
    auto_sub_retry_pending: bool,
    pending_tailscale_login: bool,
    auto_opened_ts_url: Option<String>,
    pub starting_since: Option<Instant>,
    pub tailscale_pings: HashMap<String, String>,
    pub sub_name: String,
    pub sub_url: String,
    pub endpoint_name: String,
    pub endpoint_url: String,
    pub endpoint_secret: String,
    pub import_source: Option<PathBuf>,
    pub flclash_source: Option<PathBuf>,
    pub exit_ip: Option<ExitIpInfo>,
    pub exit_ip_loading: bool,
    pub exit_ip_failed: bool,
    pub service_probes: Vec<ServiceProbeEntry>,
    pub sysproxy_busy: bool,
    /// True while a profile switch / save restarts the Android VPN with the new profile.
    #[cfg(target_os = "android")]
    android_restart_pending: bool,
    pub interface_busy: bool,
    pub link_warning: Option<String>,
    pub tun_busy: bool,
    pub service_running: bool,
    pub service_busy: bool,
    pub started_at: Instant,
    pub total_up: u64,
    pub total_down: u64,
    pub lightweight: bool,
    telemetry_task: Option<tokio::task::JoinHandle<()>>,
    log_task: Option<tokio::task::JoinHandle<()>>,
    log_control_tx: Option<tokio::sync::watch::Sender<Option<LogLevel>>>,
    tailscale_task: Option<tokio::task::JoinHandle<()>>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    exit_task: Option<tokio::task::JoinHandle<()>>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    core_restart_task: Option<tokio::task::JoinHandle<()>>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    core_restart_attempts: u32,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    auto_restart_in_progress: bool,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    core_crash_times: Vec<Instant>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    core_healthy_since: Option<Instant>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    controller_fail_streak: u8,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    controller_probe_busy: bool,
    watchdog_task: Option<tokio::task::JoinHandle<()>>,
    watchdog_last_tick: std::time::Instant,
    applied_interface: Option<String>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    watchdog_cooldown_until: Option<Instant>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    sysproxy_repair_last: Option<Instant>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    sysproxy_watch: Option<rclash_backend::sysproxy_watch::SysproxyWatchHandle>,
    sysproxy_dirty_now: bool,
    last_traffic_ts: u64,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub geodb_statuses: Vec<GeoDbFileStatus>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub geodb_busy: bool,
    pub new_profile_name: String,
    pub editor_name: String,
    pub last_import_report: Option<ImportReport>,
    pub page: NavPage,
    pub screen_sleep: bool,
    pub silent_autostart: bool,
    pub start_requested: bool,
    pub active_streams: HashSet<u64>,
}

fn emit(tx: &Sender<Event>, waker: &Option<Waker>, event: Event) {
    let _ = tx.try_send(event);
    if let Some(waker) = waker {
        waker.wake();
    }
}

impl Client {
    pub fn new(paths: AppPaths, prefs: Preferences, silent_autostart: bool) -> Self {
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("rclash-tokio")
                .enable_all()
                .build()
                .expect("tokio runtime"),
        );
        let runtime_handle = runtime.handle().clone();
        let (tx, rx) = async_channel::unbounded();
        let secrets = Arc::new(FileSecrets::load(paths.data_dir.clone()));
        let delay_cache = rclash_backend::delay_cache::DelayCache::load(&paths);
        let store = ProfileStore::new(paths.clone());
        let index = rclash_backend::profile_sync::open_library(&store)
            .or_else(|_| store.try_load_index())
            .unwrap_or_default();
        let selected = index.active_profile_or_first().map(|p| p.id.clone());
        let config = CoreConfig {
            mode: prefs.routing_mode,
            mixed_port: prefs.managed_mixed_port,
            ..Default::default()
        };
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let import_source = rclash_backend::ClashVergeImporter::detect_source_dir();
        #[cfg(any(target_os = "android", target_os = "ios"))]
        let import_source: Option<PathBuf> = None;
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let flclash_source = rclash_backend::detect_flclash_dir();
        #[cfg(any(target_os = "android", target_os = "ios"))]
        let flclash_source: Option<PathBuf> = None;
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let geodb_statuses = GeoDbManager::new(paths.clone()).statuses();
        Self {
            runtime_handle,
            _runtime: runtime,
            tx,
            rx,
            waker: None,

            messages: Vec::new(),

            pending_toasts: Vec::new(),

            msg_next_id: 1,

            msg_last_notice: None,

            msg_last_error_seen: None,
            #[cfg(target_os = "android")]
            waker_shared: Arc::new(Mutex::new(None)),
            paths,
            prefs,
            secrets,
            profile_index: index,
            backend: None,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            managed: None,
            generation: 0,
            health: Health::Disconnected,
            version: None,
            config,
            proxies: ProxiesSnapshot::default(),
            proxy_providers: Vec::new(),
            rules: RuleSnapshot::default(),
            rule_providers: Vec::new(),
            connections: ConnectionsTracker::new(),
            logs: VecDeque::new(),
            traffic: VecDeque::new(),
            latest_traffic: TrafficSample::default(),
            latest_memory: MemorySample::default(),
            coalescer: std::sync::Arc::new(SnapshotCoalescer::default()),
            health_error: None,
            last_error: None,
            notice: None,
            retry_after: None,
            capabilities: BackendCapabilities::default(),
            logs_paused: false,
            logs_level: LogLevel::Info,
            logs_search: String::new(),
            rules_search: String::new(),
            conn_search: String::new(),
            conn_status: ConnectionStatusFilter::Active,
            conn_sort: 0,
            conn_selected: None,
            proxies_search: String::new(),
            proxies_group: None,
            delays: HashMap::new(),
            delay_cache,
            testing_groups: HashSet::new(),
            testing_nodes: HashSet::new(),
            group_gen: HashMap::new(),
            node_gen: HashMap::new(),
            #[cfg(any(target_os = "android", target_os = "ios"))]
            profiles_tab: ProfilesTab::Endpoints,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            profiles_tab: ProfilesTab::Managed,
            selected_profile_id: selected.clone(),
            editor_profile_id: None,
            editor_content: String::new(),
            editor_dirty: false,
            preview: None,
            preview_open: false,
            sub_name: String::new(),
            sub_url: String::new(),
            endpoint_name: String::new(),
            endpoint_url: String::new(),
            endpoint_secret: String::new(),
            import_source,
            flclash_source,
            exit_ip: None,
            exit_ip_loading: false,
            exit_ip_failed: false,
            service_probes: ServiceProbeEntry::defaults(),
            sysproxy_busy: false,
            #[cfg(target_os = "android")]
            android_restart_pending: false,
            interface_busy: false,
            link_warning: None,
            tun_busy: false,
            service_running: false,
            service_busy: false,
            started_at: Instant::now(),
            total_up: 0,
            total_down: 0,
            lightweight: false,
            telemetry_task: None,
            log_task: None,
            tailscale_status: None,
            tailscale_busy: false,
            tailscale_disabling: false,
            ts_runtime_touched: false,
            tailscale_prev_enable: false,
            tailscale_op_id: 0,
            pending_ts_desired: None,
            selection_restored_for_gen: None,
            selection_manually_touched: std::collections::BTreeSet::new(),
            sub_refresh_states: HashMap::new(),
            sub_refresh_updated_at: HashMap::new(),
            last_home_refresh_at: None,
            last_auto_sub_update_at: None,
            batch_refresh_running: false,
            last_batch_silent: false,
            auto_sub_retry_pending: false,
            pending_tailscale_login: false,
            auto_opened_ts_url: None,
            starting_since: None,
            tailscale_pings: HashMap::new(),
            log_control_tx: None,
            tailscale_task: None,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            exit_task: None,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            core_restart_task: None,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            core_restart_attempts: 0,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            auto_restart_in_progress: false,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            core_crash_times: Vec::new(),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            core_healthy_since: None,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            controller_fail_streak: 0,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            controller_probe_busy: false,
            watchdog_task: None,
            watchdog_last_tick: Instant::now(),
            applied_interface: None,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            watchdog_cooldown_until: None,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            sysproxy_repair_last: None,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            sysproxy_watch: None,
            sysproxy_dirty_now: false,
            last_traffic_ts: 0,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            geodb_statuses,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            geodb_busy: false,
            new_profile_name: String::new(),
            editor_name: String::new(),
            last_import_report: None,
            page: NavPage::Home,
            screen_sleep: crate::platform::is_screen_asleep(),
            silent_autostart,
            start_requested: false,
            active_streams: HashSet::new(),
        }
    }

    pub fn seed_cached_delays(&mut self) {
        let Some(pid) = self.profile_index.active_profile_id.clone().or_else(|| {
            self.profile_index
                .active_profile_or_first()
                .map(|p| p.id.clone())
        }) else {
            return;
        };
        let cached = self.delay_cache.get_profile(&pid);
        for (name, d) in cached {
            self.delays.entry(name).or_insert(Some(d));
        }
    }

    pub fn save_prefs(&self) {
        if std::env::args().any(|a| a == "--ui-preview") {
            return;
        }
        if let Err(err) = self.prefs.save_atomic(&self.paths.preferences_file()) {
            eprintln!("[rclash] failed to save preferences: {err}");
        }
    }

    pub fn tx_sender(&self) -> async_channel::Sender<Event> {
        self.tx.clone()
    }

    pub fn waker_shared(&self) -> std::sync::Arc<Mutex<Option<Waker>>> {
        #[cfg(target_os = "android")]
        {
            self.waker_shared.clone()
        }
        #[cfg(not(target_os = "android"))]
        {
            std::sync::Arc::new(Mutex::new(self.waker.clone()))
        }
    }

    pub fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker.clone());
        #[cfg(target_os = "android")]
        if let Ok(mut shared) = self.waker_shared.lock() {
            *shared = Some(waker);
        }
    }

    /// Attaches an in-memory preview backend without starting any core process or touching
    /// the system proxy. Used only by the `--ui-preview` visual review binary mode.
    pub fn preview_attach_backend(&mut self, backend: std::sync::Arc<dyn CoreBackend>) {
        self.generation += 1;
        let generation = self.generation;
        self.start_requested = true;
        self.prefs.managed_mode_enabled = true;
        self.prefs.sysproxy_enabled = true;
        self.prefs.tun_enabled = true;
        self.health = Health::Connected;
        self.attach_backend(generation, backend);
    }

    pub fn startup(&mut self) {
        if self.start_requested {
            return;
        }
        self.start_requested = true;
        if std::env::args().any(|a| a == "--ui-preview") {
            return;
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if self.prefs.find_process_mode == "strict" {
            // Default process lookup is now off; legacy implicit default is migrated to off.
            // Users can still re-enable On-demand or Always from Connections at any time.
            self.set_find_process_mode("off".to_owned());
        }
        if self.silent_autostart {
            // Autostart keeps running in the tray without showing the window.
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            // Strip inherited external HTTP_PROXY env vars so internal HTTP/TLS helpers never
            // accidentally route control/API/subscription traffic through a stale third-party proxy.
            if std::env::var_os("RCLASH_ALLOW_ENV_PROXY").is_none() {
                for key in [
                    "HTTP_PROXY",
                    "HTTPS_PROXY",
                    "ALL_PROXY",
                    "http_proxy",
                    "https_proxy",
                    "all_proxy",
                ] {
                    // SAFETY: startup runs on main thread before client async tasks spawn.
                    unsafe {
                        std::env::remove_var(key);
                    }
                }
            }
            // Restore OS proxy from a previous crash before re-enabling managed mode.
            let recovery = rclash_backend::CrashSafeSystemProxy::new(
                self.paths.clone(),
                std::sync::Arc::new(rclash_backend::OsSystemProxyDriver),
            );
            if let Ok(rclash_backend::RecoveryOutcome::RestoredFromCrash { .. }) =
                recovery.recover_if_dirty()
            {
                self.prefs.sysproxy_enabled = false;
                self.save_prefs();
            }
            let manager = GeoDbManager::new(self.paths.clone());
            let _ = manager.initialize_from_bundled(None);
            self.geodb_statuses = manager.statuses();
            self.refresh_service_status();
            if self.prefs.managed_mode_enabled
                && self.profile_index.active_profile_or_first().is_some()
            {
                self.start_managed();
                return;
            }
        }
        self.connect_saved_endpoint();
    }

    pub fn connect_saved_endpoint(&mut self) {
        let active_id = self
            .prefs
            .active_endpoint_id
            .clone()
            .or_else(|| self.prefs.endpoints.first().map(|e| e.id.clone()));
        let Some(id) = active_id else {
            self.health = Health::Disconnected;
            self.backend = None;
            self.capabilities = BackendCapabilities::default();
            return;
        };
        self.connect_endpoint(&id);
    }

    fn resolve_endpoint(
        &self,
        endpoint: &CoreEndpoint,
    ) -> Result<CoreEndpoint, rclash_core::CoreError> {
        let mut resolved = endpoint.clone();
        if let Some(secret) = endpoint.secret.as_deref() {
            resolved.secret = Some(resolve_secret_reference(self.secrets.as_ref(), secret)?);
        }
        Ok(resolved)
    }

    pub fn connect_endpoint(&mut self, id: &str) {
        let Some(saved) = self.prefs.endpoints.iter().find(|e| e.id == id).cloned() else {
            self.last_error = Some("Endpoint not found".into());
            return;
        };
        self.prefs.active_endpoint_id = Some(id.to_owned());
        self.save_prefs();
        self.generation += 1;
        let generation = self.generation;
        self.health = Health::Connecting;
        self.health_error = None;
        self.last_error = None;
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            self.managed = None;
        }
        let endpoint = match self.resolve_endpoint(&saved) {
            Ok(endpoint) => endpoint,
            Err(err) => {
                self.health = Health::Error;
                self.health_error = Some(err.to_string());
                return;
            }
        };
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let runtime = self.runtime_handle.clone();
        runtime.spawn(async move {
            let result = ExternalCoreBackend::new(endpoint);
            let (backend, error) = match result {
                Ok(backend) => (Some(Arc::new(backend) as Arc<dyn CoreBackend>), None),
                Err(err) => (None, Some(err.to_string())),
            };
            emit(
                &tx,
                &waker,
                Event::Connect {
                    generation,
                    effective_port: None,
                    backend,
                    #[cfg(not(any(target_os = "android", target_os = "ios")))]
                    managed: None,
                    error,
                },
            );
        });
    }

    pub fn caps_for_engine_hint(&self) -> BackendCapabilities {
        let mut caps = BackendCapabilities::managed();
        let hint = self.prefs.core_engine.display_name();
        let kind = rclash_core::capabilities::BackendCapabilities::detect_engine_kind(hint, "");
        apply_engine_features_for_host(&mut caps, kind);
        caps
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn start_managed(&mut self) {
        self.start_managed_inner(false);
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn start_managed_inner(&mut self, is_auto_retry: bool) {
        if std::env::args().any(|a| a == "--ui-preview") {
            self.health = Health::Connected;
            self.prefs.managed_mode_enabled = true;
            if let Some(backend) = self.backend.clone() {
                let generation = self.generation;
                self.spawn_telemetry(generation, backend);
            }
            return;
        }
        if matches!(
            self.health,
            Health::ManagedStarting | Health::ManagedStopping
        ) {
            return;
        }
        let Some(profile) = self.profile_index.active_profile_or_first().cloned() else {
            self.last_error = Some(
                "No active profile available for Managed Core. Import one in Profiles.".into(),
            );
            return;
        };
        self.generation += 1;
        if let Some(t) = self.core_restart_task.take() {
            t.abort()
        }
        self.core_restart_attempts = 0;
        if !is_auto_retry {
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            {
                self.core_crash_times.clear();
                self.core_healthy_since = None;
                self.controller_fail_streak = 0;
            }
        }
        let generation = self.generation;
        let previous_managed = self.managed.take();
        self.backend = None;
        self.health = Health::ManagedStarting;
        self.starting_since = Some(Instant::now());
        self.health_error = None;
        self.last_error = None;
        self.tailscale_disabling = false;
        self.capabilities = self.caps_for_engine_hint();
        self.prefs.managed_mode_enabled = true;
        self.save_prefs();
        let paths = self.paths.clone();
        let index = self.profile_index.clone();
        let prefs = self.prefs.clone();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let geodb = GeoDbManager::new(paths.clone());
        let _ = geodb.initialize_from_bundled(None);
        self.geodb_statuses = geodb.statuses();
        self.runtime_handle.spawn(async move {
            if let Some(old) = previous_managed {
                managed::stop(&old).await;
            }
            let result = match tokio::time::timeout(
                Duration::from_secs(45),
                managed::start(&paths, &index, &profile, &prefs),
            )
            .await
            {
                Ok(result) => result,
                Err(_) => Err(rclash_core::CoreError::Transport(
                    "Timed out starting the managed core".into(),
                )),
            };
            match result {
                Ok((managed, effective_port)) => {
                    let backend = Arc::clone(&managed) as Arc<dyn CoreBackend>;
                    emit(
                        &tx,
                        &waker,
                        Event::Connect {
                            generation,
                            effective_port: Some(effective_port),
                            backend: Some(backend),
                            managed: Some(managed),
                            error: None,
                        },
                    );
                }
                Err(err) => emit(
                    &tx,
                    &waker,
                    Event::Connect {
                        generation,
                        effective_port: None,
                        backend: None,
                        managed: None,
                        error: Some(err.to_string()),
                    },
                ),
            }
        });
    }

    #[cfg(target_os = "android")]
    pub fn start_managed(&mut self) {
        if self.health == Health::ManagedStarting {
            return;
        }
        let zh = matches!(
            self.prefs.effective_locale(),
            rclash_core::config::SupportedLocale::ZhCn
        );
        let Some(profile) = self.profile_index.active_profile_or_first().cloned() else {
            self.last_error = Some(if zh {
                "请先添加订阅或本地配置，再启动本地 VPN。".into()
            } else {
                "Add a subscription or local profile before starting the VPN.".into()
            });
            return;
        };
        let store = ProfileStore::new(self.paths.clone());
        let raw_yaml = store.read_profile_yaml(&profile).map_err(|e| e.to_string());
        let yaml = match inject_tailscale_into_yaml(raw_yaml, &self.prefs.tailscale) {
            Ok(yaml) => yaml,
            Err(err) => {
                self.last_error = Some(if zh {
                    format!("读取配置失败: {err}")
                } else {
                    format!("Failed to read profile: {err}")
                });
                return;
            }
        };
        self.health = Health::ManagedStarting;
        self.health_error = None;
        self.last_error = None;
        self.notice = Some(if zh {
            "正在请求系统 VPN 权限并启动本地内核...".into()
        } else {
            "Requesting VPN permission and starting the local core…".into()
        });
        let log_level = match self.prefs.managed_log_level {
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warning => "warning",
            LogLevel::Error => "error",
            LogLevel::Silent => "silent",
        };
        crate::android_vpn::request_vpn_start(yaml, 1500, log_level);
    }

    #[cfg(target_os = "ios")]
    pub fn start_managed(&mut self) {
        self.last_error =
            Some("iOS 本地内核需通过 Network Extension 宿主，当前版本请使用远程端点。".into());
    }

    #[cfg(target_os = "android")]
    fn connect_android_local(&mut self, _base_url: String, _secret: String) {
        let test_url = self.prefs.delay_test_url.clone();
        self.generation += 1;
        let generation = self.generation;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.health = Health::Connecting;
        self.runtime_handle.spawn_blocking(move || {
            let result = crate::android_rpc_backend::AndroidRpcBackend::start(test_url);
            let (backend, error) = match result {
                Ok(b) => (Some(Arc::new(b) as Arc<dyn CoreBackend>), None),
                Err(err) => (None, Some(err.to_string())),
            };
            emit(
                &tx,
                &waker,
                Event::Connect {
                    generation,
                    effective_port: None,
                    backend,
                    error,
                },
            );
        });
        self.prefs.managed_mode_enabled = true;
        self.prefs.tun_enabled = true;
        self.save_prefs();
    }

    pub fn stop_managed(&mut self) {
        if std::env::args().any(|a| a == "--ui-preview") {
            self.stop_telemetry();
            self.health = Health::Disconnected;
            self.prefs.managed_mode_enabled = false;
            return;
        }
        self.generation += 1;
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            if let Some(task) = self.core_restart_task.take() {
                task.abort();
            }
            self.core_restart_attempts = 0;
            self.core_crash_times.clear();
            self.core_healthy_since = None;
            self.controller_fail_streak = 0;
            self.auto_restart_in_progress = false;
        }
        self.pending_ts_desired = None;
        self.tailscale_disabling = false;
        self.tailscale_busy = false;
        self.stop_telemetry();
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            let paths = self.paths.clone();
            self.runtime_handle.spawn_blocking(move || {
                let proxy = rclash_backend::CrashSafeSystemProxy::new(
                    paths,
                    std::sync::Arc::new(rclash_backend::OsSystemProxyDriver),
                );
                let _ = proxy.clear_system_proxy();
            });
            if self.prefs.sysproxy_enabled {
                self.prefs.sysproxy_enabled = false;
                self.save_prefs();
            }
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if let Some(managed) = self.managed.take() {
            self.health = Health::ManagedStopping;
            self.backend = None;
            let generation = self.generation;
            let tx = self.tx.clone();
            let waker = self.waker.clone();
            let runtime = self.runtime_handle.clone();
            runtime.spawn(async move {
                managed::stop(&managed).await;
                emit(
                    &tx,
                    &waker,
                    Event::Connect {
                        generation,
                        effective_port: None,
                        backend: None,
                        managed: None,
                        error: None,
                    },
                );
            });
            self.prefs.managed_mode_enabled = false;
            self.save_prefs();
            return;
        }
        self.backend = None;
        self.health = Health::Disconnected;
        self.prefs.managed_mode_enabled = false;
        self.save_prefs();
        #[cfg(target_os = "android")]
        crate::android_vpn::request_vpn_stop();
    }

    fn attach_backend(&mut self, generation: u64, backend: Arc<dyn CoreBackend>) {
        if generation != self.generation {
            return;
        }
        let mut caps = backend.capabilities();
        // Apply engine-specific feature matrix: Concord unlocks its full API set, Mihomo
        // unlocks cache flush & rule disable, meow/clash-rs keep minimal compatible features.
        // Remote/external endpoints only unlock features that don't assume local privileges.
        // Engine hint for managed local cores comes from prefs, but real /version string
        // (arriving in snapshot) overrides it via apply_detected_engine_features.
        let hint = if caps.is_managed {
            self.prefs.core_engine.display_name()
        } else {
            ""
        };
        let vstr = self
            .version
            .as_ref()
            .map(|v| v.version.as_str())
            .unwrap_or("");
        let kind = rclash_core::capabilities::BackendCapabilities::detect_engine_kind(hint, vstr);
        apply_engine_features_for_host(&mut caps, kind);
        self.capabilities = caps;
        self.backend = Some(backend.clone());
        self.health = Health::Connected;
        self.ts_runtime_touched = false;
        self.selection_manually_touched.clear();
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if self.auto_restart_in_progress {
            self.auto_restart_in_progress = false;
        }
        self.starting_since = None;
        self.health_error = None;
        self.connections.clear();
        self.logs.clear();
        self.traffic.clear();
        self.total_up = 0;
        self.total_down = 0;
        self.exit_ip = None;
        self.exit_ip_failed = false;
        self.service_probes = ServiceProbeEntry::defaults();
        self.delays.clear();
        self.seed_cached_delays();
        if !self.lightweight {
            self.spawn_snapshot(generation, backend.clone());
            self.spawn_telemetry(generation, backend);
        }
        self.spawn_watchdog(generation);
        self.watch_exit(generation);
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if self.prefs.sysproxy_enabled && !std::env::args().any(|a| a == "--ui-preview") {
            let paths = self.paths.clone();
            let port = if self.config.mixed_port > 0 {
                self.config.mixed_port
            } else {
                self.prefs.managed_mixed_port
            };
            let bypass = self.prefs.sysproxy_bypass.clone();
            let tx = self.tx.clone();
            let waker = self.waker.clone();
            self.runtime_handle.spawn_blocking(move || {
                let proxy = rclash_backend::CrashSafeSystemProxy::new(
                    paths,
                    std::sync::Arc::new(rclash_backend::OsSystemProxyDriver),
                );
                let result = proxy.set_system_proxy("127.0.0.1", port, &bypass);
                emit(
                    &tx,
                    &waker,
                    Event::SysProxy {
                        enabled: result.is_ok(),
                        error: result.err().map(|e| e.to_string()),
                        silent: true,
                    },
                );
            });
        }
        self.watchdog_last_tick = Instant::now();
        self.applied_interface = current_bound_interface(&self.prefs);
        self.spawn_watchdog(generation);
        self.refresh_exit_ip();
        self.probe_service_statuses(None);
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn watch_exit(&mut self, generation: u64) {
        if let Some(task) = self.exit_task.take() {
            task.abort();
        }
        let Some(managed) = self.managed.clone() else {
            return;
        };
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.exit_task = Some(self.runtime_handle.spawn(async move {
            if let Some(mut rx) = managed.subscribe_exit().await {
                while rx.changed().await.is_ok() {
                    let msg = rx.borrow().clone();
                    if let Some(message) = msg {
                        emit(
                            &tx,
                            &waker,
                            Event::CoreExited {
                                generation,
                                message,
                            },
                        );
                        break;
                    }
                }
                return;
            }
            // Elevated TUN cores live in rclash_service: poll its status so an unexpected
            // core exit is visible to the UI (subscribe_exit returns None for them).
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if managed.service_core_alive().await == Some(false) {
                    emit(
                        &tx,
                        &waker,
                        Event::CoreExited {
                            generation,
                            message: "提权内核意外退出".into(),
                        },
                    );
                    break;
                }
            }
        }));
    }

    /// Recovers from an unexpected managed core exit: clears any system proxy left pointing at
    /// the dead mixed port, then restarts the core with exponential backoff (max 4 attempts).
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn schedule_core_restart(&mut self) {
        if let Some(task) = self.core_restart_task.take() {
            task.abort();
        }
        const WINDOW_SECS: u64 = 300;
        const BACKOFFS_MS: [u64; 3] = [1_000, 5_000, 15_000];
        let now = Instant::now();
        self.core_crash_times
            .retain(|t| now.duration_since(*t) < Duration::from_secs(WINDOW_SECS));
        let idx = self.core_crash_times.len();
        if idx >= BACKOFFS_MS.len() {
            self.auto_restart_in_progress = false;
            self.health_error =
                Some("内核多次异常退出，已停止自动重启，请检查日志后手动启动。".into());
            self.last_error = self.health_error.clone();
            let paths = self.paths.clone();
            self.runtime_handle.spawn_blocking(move || {
                let proxy = rclash_backend::CrashSafeSystemProxy::new(
                    paths,
                    std::sync::Arc::new(rclash_backend::OsSystemProxyDriver),
                );
                let _ = proxy.clear_system_proxy();
            });
            if self.prefs.sysproxy_enabled {
                self.prefs.sysproxy_enabled = false;
                self.save_prefs();
            }
            return;
        }
        self.core_crash_times.push(now);
        self.auto_restart_in_progress = true;
        let delay_ms = BACKOFFS_MS[idx];
        if !self.prefs.fail_closed && self.prefs.sysproxy_enabled {
            let paths = self.paths.clone();
            self.runtime_handle.spawn_blocking(move || {
                let proxy = rclash_backend::CrashSafeSystemProxy::new(
                    paths,
                    std::sync::Arc::new(rclash_backend::OsSystemProxyDriver),
                );
                let _ = proxy.clear_system_proxy();
            });
        }
        self.last_error = Some(format!(
            "内核异常中断，{} 秒后自动重启（第 {}/3 次）…",
            delay_ms / 1000,
            idx + 1
        ));
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.core_restart_task = Some(self.runtime_handle.spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            emit(&tx, &waker, Event::RestartCoreAfterExit);
        }));
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn on_controller_ping(&mut self, generation: u64, ok: bool) {
        self.controller_probe_busy = false;
        if generation != self.generation || !matches!(self.health, Health::Connected) {
            return;
        }
        if ok {
            self.controller_fail_streak = 0;
            if self.core_healthy_since.is_none() {
                self.core_healthy_since = Some(Instant::now());
            } else if self
                .core_healthy_since
                .is_some_and(|t| Instant::now().duration_since(t) >= Duration::from_secs(60))
            {
                self.core_crash_times.clear();
                self.core_restart_attempts = 0;
                self.auto_restart_in_progress = false;
            }
            return;
        }
        self.core_healthy_since = None;
        self.controller_fail_streak = self.controller_fail_streak.saturating_add(1);
        if self.controller_fail_streak == 5 {
            self.health_error = Some(
                "内核控制接口连续多次响应超时，内核可能繁忙或异常。请检查日志或手动重启内核。"
                    .into(),
            );
        }
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    fn watch_exit(&mut self, _generation: u64) {}

    fn spawn_snapshot(&self, generation: u64, backend: Arc<dyn CoreBackend>) {
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            let data = managed::fetch_all(backend).await.unwrap_or_default();
            emit(&tx, &waker, Event::Snapshot { generation, data });
        });
    }

    pub fn refresh(&mut self) {
        let (Some(backend), generation) = (self.backend.clone(), self.generation) else {
            return;
        };
        self.spawn_snapshot(generation, backend);
    }

    fn stop_telemetry(&mut self) {
        if let Some(task) = self.telemetry_task.take() {
            task.abort();
        }
        if let Some(task) = self.watchdog_task.take() {
            task.abort();
        }
        self.log_control_tx = None;
        if let Some(task) = self.log_task.take() {
            task.abort();
        }
        if let Some(task) = self.tailscale_task.take() {
            task.abort();
        }
    }

    fn spawn_telemetry(&mut self, generation: u64, backend: Arc<dyn CoreBackend>) {
        self.stop_telemetry();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let tel_backend = backend.clone();
        let coalescer = self.coalescer.clone();
        self.telemetry_task = Some(self.runtime_handle.spawn(async move {
            let backend = tel_backend;
            let mut traffic = backend.subscribe_traffic().fuse();
            let mut memory = backend.subscribe_memory().fuse();
            let mut connections = backend.subscribe_connections().fuse();
            let mut proxy_updates = backend.subscribe_proxy_updates().fuse();
            let (mut to, mut mo, mut co, mut po) = (true, true, true, true);
            loop {
                if !to && !mo && !co && !po {
                    break;
                }
                tokio::select! {
                    item = proxy_updates.next(), if po => match item {
                        Some(()) => {
                            let backend = backend.clone();
                            let tx = tx.clone();
                            let waker = waker.clone();
                            tokio::spawn(async move {
                                if let Ok(data) = managed::fetch_core(backend).await {
                                    emit(&tx, &waker, Event::Snapshot { generation, data });
                                }
                            });
                        }
                        None => po = false,
                    },
                    item = traffic.next(), if to => match item {
                        Some(Ok(sample)) => emit(&tx, &waker, Event::Traffic { generation, sample }),
                        Some(Err(_)) => {}
                        None => to = false,
                    },
                    item = memory.next(), if mo => match item {
                        Some(Ok(sample)) => {
                            if coalescer.push_memory(generation, sample) {
                                emit(&tx, &waker, Event::TelemetryCoalesced);
                            }
                        }
                        Some(Err(_)) => {}
                        None => mo = false,
                    },
                    item = connections.next(), if co => match item {
                        Some(Ok(snapshot)) => {
                            if coalescer.push_connections(generation, snapshot) {
                                emit(&tx, &waker, Event::TelemetryCoalesced);
                            }
                        }
                        Some(Err(_)) => {}
                        None => co = false,
                    },
                }
            }
        }));
        self.spawn_log_stream(generation, backend.clone());
        if self.capabilities.can_manage_tailscale
            && (self.prefs.tailscale.enable || self.pending_tailscale_login)
        {
            self.spawn_tailscale_watch(backend);
        } else {
            self.tailscale_status = None;
        }
        if self.pending_tailscale_login {
            self.pending_tailscale_login = false;
            if self.pending_ts_desired == Some(true) {
                self.pending_ts_desired = None;
            }
            self.tailscale_login();
        }
    }

    /// Owns the log WebSocket lifecycle independently from traffic/memory/connection streams.
    /// When paused or Silent (`level = None`), the stream is dropped immediately so Concord's
    /// LogGate closes the streaming gate and the core stops producing logs for UI streaming.
    fn spawn_log_stream(&mut self, generation: u64, backend: Arc<dyn CoreBackend>) {
        if let Some(t) = self.log_task.take() {
            t.abort();
        }
        let initial = if self.logs_paused || self.prefs.managed_log_level == LogLevel::Silent {
            None
        } else {
            Some(self.prefs.managed_log_level)
        };
        let (control_tx, mut control_rx) = tokio::sync::watch::channel(initial);
        self.log_control_tx = Some(control_tx);
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.log_task = Some(self.runtime_handle.spawn(async move {
            let mut current_stream =
                (*control_rx.borrow()).map(|lvl| backend.subscribe_logs(lvl).fuse());
            loop {
                if current_stream.is_none() {
                    if control_rx.changed().await.is_err() {
                        break;
                    }
                    let next = *control_rx.borrow();
                    current_stream = next.map(|lvl| backend.subscribe_logs(lvl).fuse());
                    continue;
                }
                tokio::select! {
                    changed = control_rx.changed() => {
                        if changed.is_err() { break; }
                        let next = *control_rx.borrow();
                        current_stream = next.map(|lvl| backend.subscribe_logs(lvl).fuse());
                    }
                    item = current_stream.as_mut().unwrap().next(), if current_stream.is_some() => {
                        match item {
                            Some(Ok(entry)) => emit(&tx, &waker, Event::Log { generation, entry }),
                            _ => {
                                // Stream ended; drop socket and wait for explicit control change.
                                current_stream = None;
                            }
                        }
                    }
                }
            }
        }));
    }

    pub fn enter_lightweight(&mut self) {
        if std::env::args().any(|a| a == "--ui-preview") {
            self.lightweight = true;
            return;
        }
        if self.lightweight {
            return;
        }
        self.lightweight = true;
        self.stop_telemetry();
        self.connections.clear();
        self.logs.clear();
        self.logs.shrink_to_fit();
        self.traffic.clear();
        self.traffic.shrink_to_fit();
        self.delays.clear();
        self.testing_groups.clear();
        self.testing_nodes.clear();
        self.preview = None;
        self.preview_open = false;
        self.rules = RuleSnapshot::default();
        self.rule_providers.clear();
        self.proxy_providers.clear();
        self.conn_search.clear();
        self.logs_search.clear();
        self.rules_search.clear();
        self.proxies_search.clear();
        self.conn_selected = None;
    }

    pub fn exit_lightweight(&mut self) {
        if !self.lightweight {
            return;
        }
        self.lightweight = false;
        if let Some(backend) = self.backend.clone() {
            let generation = self.generation;
            self.watchdog_last_tick = Instant::now();
            self.spawn_watchdog(generation);
            self.spawn_snapshot(generation, backend.clone());
            self.spawn_telemetry(generation, backend);
            self.refresh_exit_ip();
            self.probe_service_statuses(None);
        }
    }

    pub fn push_message(&mut self, kind: MsgKind, text: String) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        if self
            .messages
            .first()
            .is_some_and(|m| m.kind == kind && m.text == text)
        {
            return;
        }
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let tod =
            (secs as i64 + crate::platform::local_utc_offset_secs()).rem_euclid(86_400) as u64;
        let time = format!("{:02}:{:02}:{:02}", tod / 3600, (tod % 3600) / 60, tod % 60);
        let id = self.msg_next_id;
        self.msg_next_id += 1;
        self.pending_toasts.push((text.clone(), kind));
        self.messages.insert(
            0,
            MessageItem {
                id,
                time,
                kind,
                text,
            },
        );
        self.messages.truncate(100);
    }

    pub fn remove_message(&mut self, id: u64) {
        self.messages.retain(|m| m.id != id);
    }

    pub fn clear_messages(&mut self) {
        self.messages.clear();
        self.pending_toasts.clear();
    }

    fn harvest_messages(&mut self) {
        for w in rclash_backend::take_runtime_warnings() {
            self.push_message(crate::client::MsgKind::Error, w);
        }
        if let Some(n) = self.notice.take() {
            self.msg_last_notice = Some(n.clone());
            self.push_message(MsgKind::Success, n);
        }
        if let Some(e) = self.last_error.clone() {
            if self.msg_last_error_seen.as_deref() != Some(e.as_str()) {
                self.msg_last_error_seen = Some(e.clone());
                self.push_message(MsgKind::Error, e);
            }
        } else {
            self.msg_last_error_seen = None;
        }
    }

    pub fn drain_events(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Prefs(prefs) => {
                    self.prefs = *prefs;
                }
                #[cfg(target_os = "android")]
                Event::AndroidCoreReady { base_url, secret } => {
                    self.connect_android_local(base_url, secret);
                }
                #[cfg(target_os = "android")]
                Event::UiBackgrounded => {
                    self.enter_lightweight();
                }
                #[cfg(target_os = "android")]
                Event::UiForegrounded => {
                    self.exit_lightweight();
                }
                #[cfg(target_os = "android")]
                Event::AndroidCoreStopped => {
                    self.generation += 1;
                    self.stop_telemetry();
                    self.backend = None;
                    self.health = Health::Disconnected;
                    self.connections.clear();
                    self.logs.clear();
                    self.traffic.clear();
                    self.latest_traffic = TrafficSample::default();
                    self.latest_memory = MemorySample::default();
                    self.prefs.managed_mode_enabled = false;
                    self.prefs.tun_enabled = false;
                    self.save_prefs();
                    if self.android_restart_pending {
                        self.android_restart_pending = false;
                        // Give the VpnService a moment to release the old descriptor before the
                        // new profile asks it to establish one again.
                        let tx = self.tx.clone();
                        let waker = self.waker.clone();
                        self.runtime_handle.spawn(async move {
                            tokio::time::sleep(Duration::from_millis(500)).await;
                            emit(&tx, &waker, Event::AndroidRestartRequested);
                        });
                    }
                }
                #[cfg(target_os = "android")]
                Event::AndroidRestartRequested => {
                    self.start_managed();
                }
                Event::RefreshExitIpAfterSwitch => {
                    self.refresh_exit_ip();
                }
                Event::ExitIp { result } => {
                    self.exit_ip_loading = false;
                    self.exit_ip_failed = result.is_none();
                    self.exit_ip = result;
                }
                Event::ServiceProbe { id, status } => {
                    if let Some(entry) = self.service_probes.iter_mut().find(|p| p.id == id) {
                        entry.status = status;
                    }
                }
                Event::CoreExited {
                    generation,
                    message,
                } => {
                    if generation == self.generation && matches!(self.health, Health::Connected) {
                        self.generation += 1;
                        self.stop_telemetry();
                        self.backend = None;
                        #[cfg(not(any(target_os = "android", target_os = "ios")))]
                        {
                            if let Some(task) = self.exit_task.take() {
                                task.abort();
                            }
                            self.managed = None;
                        }
                        self.health = Health::Error;
                        self.health_error = Some(message.clone());
                        self.last_error = Some(format!("{message}；正在自动重启内核…"));
                        #[cfg(not(any(target_os = "android", target_os = "ios")))]
                        self.schedule_core_restart();
                    }
                }
                Event::AutoSubRetryNow => {
                    if self.auto_sub_retry_pending && !self.batch_refresh_running {
                        self.auto_sub_retry_pending = false;
                        self.refresh_all_subscriptions(false);
                    }
                }
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                Event::RestartCoreAfterExit => {
                    if matches!(self.health, Health::Error) {
                        self.start_managed_inner(true);
                    }
                }
                Event::TunRestart { error } => {
                    self.tun_busy = false;
                    self.health = Health::Disconnected;
                    match error {
                        Some(err) => self.last_error = Some(err),
                        None => self.start_managed(),
                    }
                }
                Event::ServiceStatus { running } => {
                    self.service_running = running;
                }
                Event::ServiceAction { error, running } => {
                    self.service_busy = false;
                    self.service_running = running;
                    match error {
                        Some(err) => self.last_error = Some(err),
                        None => {
                            self.last_error = None;
                            self.health_error = None;
                            self.notice = Some(if running {
                                "TUN service installed".into()
                            } else {
                                "TUN service removed".into()
                            });
                            #[cfg(not(any(target_os = "android", target_os = "ios")))]
                            if running
                                && self.prefs.tun_enabled
                                && self.prefs.managed_mode_enabled
                                && self.health != Health::Connected
                            {
                                self.start_managed();
                            }
                        }
                    }
                }
                Event::SubRefreshStatus {
                    id,
                    state,
                    error,
                    quiet,
                } => {
                    self.sub_refresh_states.insert(id.clone(), state);
                    if state == SubRefreshState::Success {
                        self.sub_refresh_updated_at.insert(
                            id,
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs() as i64)
                                .unwrap_or(0),
                        );
                        self.last_error = None;
                    } else if let Some(err) = error {
                        if quiet {
                            self.push_message(
                                crate::client::MsgKind::Error,
                                format!("订阅更新失败：{err}"),
                            );
                        } else {
                            self.last_error = Some(format!("订阅更新失败：{err}"));
                        }
                    }
                }
                Event::SubBatchRefreshDone {
                    updated,
                    failed,
                    index,
                } => {
                    self.batch_refresh_running = false;
                    if let Some(index) = index {
                        self.profile_index = index;
                    }
                    self.refresh();
                    self.refresh_exit_ip();
                    if failed == 0 {
                        self.auto_sub_retry_pending = false;
                        if !self.last_batch_silent || updated > 0 {
                            self.notice = Some(if updated > 0 {
                                format!("已更新 {updated} 个订阅")
                            } else {
                                "没有可刷新的订阅".into()
                            });
                        }
                    } else if self.last_batch_silent && !self.auto_sub_retry_pending {
                        self.auto_sub_retry_pending = true;
                        let tx = self.tx.clone();
                        let waker = self.waker.clone();
                        self.runtime_handle.spawn(async move {
                            tokio::time::sleep(Duration::from_secs(8)).await;
                            emit(&tx, &waker, Event::AutoSubRetryNow);
                        });
                    } else if !self.last_batch_silent && self.last_error.is_none() {
                        self.last_error =
                            Some(format!("{failed} 个订阅更新失败（详见列表红色标记）"));
                    }
                }
                Event::TailscaleStatus(st) => {
                    if st.state == "running"
                        || st.state == "stopped"
                        || st.login_url.is_some()
                        || st.login_state == "failed"
                    {
                        self.tailscale_busy = false;
                    }
                    if let Some(url) = &st.login_url {
                        if self.auto_opened_ts_url.as_deref() != Some(url.as_str())
                            && (url.starts_with("https://") || url.starts_with("http://"))
                        {
                            if crate::platform::open_url(url) {
                                self.notice = Some(
                                    "已获取登录链接并尝试在浏览器打开，请在网页完成授权".into(),
                                );
                            }
                            self.auto_opened_ts_url = Some(url.clone());
                        }
                    } else {
                        self.auto_opened_ts_url = None;
                    }
                    self.tailscale_status = Some(st);
                }
                Event::TailscaleRepairIpc { enable, op } => {
                    if op != self.tailscale_op_id {
                        continue;
                    }
                    self.tailscale_busy = true;
                    self.tailscale_disabling = !enable;
                    self.pending_ts_desired = Some(enable);
                    self.tailscale_status = None;
                    self.notice = Some("正在重新建立内核原生会话以应用 Tailscale…".into());
                    #[cfg(not(any(target_os = "android", target_os = "ios")))]
                    {
                        if let Some(task) = self.exit_task.take() {
                            task.abort();
                        }
                        self.stop_telemetry();
                        self.backend = None;
                        self.health = Health::Disconnected;
                        self.start_managed_inner(true);
                    }
                    #[cfg(any(target_os = "android", target_os = "ios"))]
                    self.start_managed();
                }
                Event::TailscaleApplyFailed {
                    enable: _,
                    message,
                    op,
                } => {
                    if op != self.tailscale_op_id {
                        continue;
                    }
                    self.tailscale_busy = false;
                    self.tailscale_disabling = false;
                    self.pending_ts_desired = None;
                    // Revert switch to the state before the failed operation so UI matches core.
                    self.prefs.tailscale.enable = self.tailscale_prev_enable;
                    self.save_prefs();
                    self.last_error = Some(message);
                }
                Event::TailscaleFetchFinished => {
                    self.tailscale_busy = false;
                }
                Event::TailscaleStatusFetchQuiet => {
                    self.spawn_tailscale_status_fetch();
                }
                Event::TailscalePingDone { addr, text } => {
                    self.tailscale_pings.insert(addr, text);
                }
                Event::TailscaleAction { ok, message } => {
                    self.tailscale_busy = false;
                    self.tailscale_disabling = false;
                    if ok {
                        self.notice = Some(message);
                        self.last_error = None;
                        if self.prefs.tailscale.enable {
                            if let Some(b) = self.backend.clone() {
                                if self.tailscale_task.as_ref().is_none_or(|t| t.is_finished()) {
                                    self.spawn_tailscale_watch(b);
                                }
                            }
                        }
                    } else {
                        self.last_error = Some(message);
                        self.notice = None;
                    }
                }
                Event::SysproxyRegistryChanged => {
                    self.sysproxy_dirty_now = true;
                }
                Event::ControllerPing { generation, ok } => {
                    #[cfg(not(any(target_os = "android", target_os = "ios")))]
                    self.on_controller_ping(generation, ok);
                    #[cfg(any(target_os = "android", target_os = "ios"))]
                    let _ = (generation, ok);
                }
                Event::WatchdogTick { generation } => {
                    if self.page == NavPage::Tailscale && self.prefs.tailscale.enable {
                        self.spawn_tailscale_status_fetch();
                    }
                    self.handle_watchdog_tick(generation);
                }
                Event::CapabilityResult {
                    cap,
                    unsupported,
                    message,
                    error,
                } => {
                    if unsupported {
                        match cap.as_str() {
                            "rules" => self.capabilities.can_disable_rules = false,
                            "cache" => self.capabilities.can_flush_caches = false,
                            "dns" => self.capabilities.can_query_dns = false,
                            "health" => self.capabilities.can_healthcheck_providers = false,
                            _ => {}
                        }
                    }
                    if let Some(msg) = message {
                        self.notice = Some(msg);
                        self.last_error = None;
                    }
                    if let Some(err) = error {
                        self.notice = Some(err);
                    } else if matches!(cap.as_str(), "rules" | "health") {
                        // Rule disable state and provider healthcheck results come from a snapshot.
                        self.refresh();
                    }
                }
                Event::InterfaceApplied { ok, message } => {
                    self.interface_busy = false;
                    if ok {
                        self.applied_interface = current_bound_interface(&self.prefs);
                        self.notice = Some(message);
                        self.last_error = None;
                        self.refresh();
                        self.refresh_exit_ip();
                    } else {
                        self.last_error = Some(message);
                    }
                }
                Event::LinkTestFinished { ok, message } => {
                    self.interface_busy = false;
                    if ok {
                        self.notice = Some(message);
                        self.last_error = None;
                        self.link_warning = None;
                    } else {
                        self.link_warning = Some(message);
                        self.notice = None;
                    }
                }
                Event::SysProxy {
                    enabled,
                    error,
                    silent,
                } => {
                    self.sysproxy_busy = false;
                    match error {
                        Some(err) => {
                            self.prefs.sysproxy_enabled = false;
                            self.save_prefs();
                            self.last_error = Some(format!("系统代理设置失败: {err}"));
                        }
                        None => {
                            self.prefs.sysproxy_enabled = enabled;
                            self.save_prefs();
                            self.last_error = None;
                            if !silent {
                                self.notice = Some(if enabled {
                                    "System proxy enabled".into()
                                } else {
                                    "System proxy disabled".into()
                                });
                            }
                        }
                    }
                }
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                Event::GeoDb { result, statuses } => {
                    self.geodb_busy = false;
                    self.geodb_statuses = statuses;
                    match result {
                        Ok(()) => {
                            self.notice = Some("GeoDB updated".into());
                            self.last_error = None;
                        }
                        Err(err) => self.last_error = Some(format!("GeoDB: {err}")),
                    }
                }
                Event::Connect {
                    generation,
                    #[cfg_attr(
                        any(target_os = "android", target_os = "ios"),
                        allow(unused_variables)
                    )]
                    effective_port,
                    backend,
                    #[cfg(not(any(target_os = "android", target_os = "ios")))]
                    managed,
                    error,
                } => {
                    // CRITICAL: ignore late results from superseded launches so self.managed and
                    // self.backend never point to different core instances.
                    if generation != self.generation {
                        // Drop the superseded wrapper without touching the shared elevated service session:
                        // its unprivileged child (if any) is owned by CoreSupervisor::Drop / Job Object.
                        #[cfg(not(any(target_os = "android", target_os = "ios")))]
                        drop(managed);
                        drop(backend);
                        continue;
                    }
                    if error.is_some() {
                        if generation == self.generation {
                            self.health = Health::Error;
                            self.health_error = error.clone();
                            self.last_error = error;
                            self.starting_since = None;
                            #[cfg(target_os = "windows")]
                            {
                                self.cleanup_dead_sysproxy();
                                if self.prefs.managed_mode_enabled
                                    && !self.core_crash_times.is_empty()
                                {
                                    self.schedule_core_restart();
                                }
                                if let Some(err) = &self.last_error {
                                    if err.contains("Administrator authorization was cancelled") {
                                        self.prefs.tun_enabled = false;
                                        self.save_prefs();
                                        self.last_error = Some("已取消管理员授权，无法安装/更新 TUN 系统服务，已为你回退到非 TUN 模式。如需开启请重新拨动「虚拟网卡」开关并在弹窗中点击「是」。".into());
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    if let Some(backend) = backend {
                        #[cfg(not(any(target_os = "android", target_os = "ios")))]
                        if let Some(ep) = effective_port {
                            if ep != self.prefs.managed_mixed_port {
                                // Runtime-only shift: keep user's preferred port for next start.
                                self.config.mixed_port = ep;
                                self.notice =
                                    Some(format!("默认端口被占用，已自动切换到端口 {ep}"));
                                if self.prefs.sysproxy_enabled {
                                    let paths = self.paths.clone();
                                    let bypass = self.prefs.sysproxy_bypass.clone();
                                    self.runtime_handle.spawn_blocking(move || {
                                        let proxy = rclash_backend::CrashSafeSystemProxy::new(
                                            paths,
                                            std::sync::Arc::new(
                                                rclash_backend::OsSystemProxyDriver,
                                            ),
                                        );
                                        let _ = proxy.set_system_proxy("127.0.0.1", ep, &bypass);
                                    });
                                }
                            }
                        }
                        #[cfg(not(any(target_os = "android", target_os = "ios")))]
                        if let Some(managed) = managed {
                            self.managed = Some(managed);
                        }
                        self.attach_backend(generation, backend);
                        if let Some(want) = self.pending_ts_desired.take() {
                            self.tailscale_busy = true;
                            self.tailscale_disabling = !want;
                            let mut next = self.prefs.tailscale.clone();
                            next.enable = want;
                            self.run_tailscale_apply(next, false);
                        }
                    } else if generation == self.generation && self.backend.is_none() {
                        self.health = Health::Disconnected;
                    }
                }
                Event::Snapshot { generation, data } => {
                    if generation == self.generation {
                        self.apply_snapshot(data);
                    }
                }
                Event::Action {
                    message,
                    error,
                    refresh,
                } => {
                    if let Some(msg) = message {
                        self.notice = Some(msg);
                    }
                    if let Some(err) = error {
                        self.last_error = Some(err);
                        self.notice = None;
                        #[cfg(target_os = "android")]
                        if self.health == Health::ManagedStarting {
                            self.health = Health::Disconnected;
                        }
                    }
                    if refresh && !self.lightweight {
                        self.refresh();
                    }
                }
                Event::GroupDelay {
                    group,
                    generation,
                    result,
                } => {
                    if self.group_gen.get(&group).copied() != Some(generation) {
                        continue;
                    }
                    self.testing_groups.remove(&group);
                    match result {
                        Ok(map) => {
                            for (name, delay) in &map {
                                self.delays.insert(name.clone(), Some(*delay));
                            }
                            if let Some(pid) = &self.profile_index.active_profile_id {
                                self.delay_cache.record(pid, &map);
                            }
                            for entry in &mut self.proxies.groups {
                                if entry.name == group {
                                    entry.delay = map.values().copied().min();
                                }
                            }
                        }
                        Err(err) => self.last_error = Some(err),
                    }
                }
                Event::NodeDelay {
                    name,
                    generation,
                    result,
                } => {
                    if self.node_gen.get(&name).copied() != Some(generation) {
                        continue;
                    }
                    self.testing_nodes.remove(&name);
                    match result {
                        Ok(delay) => {
                            self.delays.insert(name.clone(), Some(delay));
                            if let Some(pid) = &self.profile_index.active_profile_id {
                                let mut one = std::collections::BTreeMap::new();
                                one.insert(name.clone(), delay);
                                self.delay_cache.record(pid, &one);
                            }
                            if let Some(node) = self.proxies.nodes.get_mut(&name) {
                                node.delay = Some(delay);
                            }
                        }
                        Err(err) => self.last_error = Some(err),
                    }
                }
                Event::Traffic { generation, sample } => {
                    if generation == self.generation {
                        let dt = if sample.timestamp_secs > self.last_traffic_ts
                            && self.last_traffic_ts > 0
                        {
                            (sample.timestamp_secs - self.last_traffic_ts).min(5)
                        } else {
                            1
                        };
                        if sample.timestamp_secs > 0 {
                            self.last_traffic_ts = sample.timestamp_secs;
                        }
                        self.total_up = self.total_up.saturating_add(sample.up * dt);
                        self.total_down = self.total_down.saturating_add(sample.down * dt);
                        self.latest_traffic = sample;
                        self.traffic
                            .push_back((sample.up / 1024, sample.down / 1024));
                        while self.traffic.len() > TRAFFIC_HISTORY {
                            self.traffic.pop_front();
                        }
                    }
                }
                Event::TelemetryCoalesced => {
                    if let Some((gen, sample)) = self.coalescer.take_memory() {
                        if gen == self.generation {
                            self.latest_memory = sample;
                        }
                    }
                    if let Some((gen, snapshot)) = self.coalescer.take_connections() {
                        if gen == self.generation {
                            let now = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs())
                                .unwrap_or(0);
                            self.connections.ingest(snapshot, now);
                        }
                    }
                }
                Event::Memory { generation, sample } => {
                    if generation == self.generation {
                        self.latest_memory = sample;
                    }
                }
                Event::Connections {
                    generation,
                    snapshot,
                } => {
                    if generation == self.generation {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        self.connections.ingest(snapshot, now);
                    }
                }
                Event::Log { generation, entry } => {
                    if generation == self.generation
                        && !self.logs_paused
                        && (self.prefs.managed_log_level == LogLevel::Debug
                            || (self.prefs.managed_log_level == LogLevel::Info
                                && matches!(
                                    entry.level,
                                    LogLevel::Info | LogLevel::Warning | LogLevel::Error
                                ))
                            || (self.prefs.managed_log_level == LogLevel::Warning
                                && matches!(entry.level, LogLevel::Warning | LogLevel::Error))
                            || (self.prefs.managed_log_level == LogLevel::Error
                                && entry.level == LogLevel::Error))
                    {
                        self.logs.push_back(entry);
                        while self.logs.len() > MAX_LOGS {
                            self.logs.pop_front();
                        }
                    }
                }
                Event::Profiles { index, message } => {
                    if self.notice.as_deref().is_some_and(|n| {
                        n.starts_with("Downloading ") || n.starts_with("Refreshing ")
                    }) {
                        self.notice = None;
                    }
                    match index {
                        Ok(index) => {
                            self.profile_index = index;
                            self.selected_profile_id = self
                                .profile_index
                                .active_profile_or_first()
                                .map(|p| p.id.clone());
                        }
                        Err(err) => self.last_error = Some(err),
                    }
                    if let Some(msg) = message {
                        self.notice = Some(msg);
                    }
                }
                Event::Preview { result } => {
                    self.preview = Some(result);
                    self.preview_open = true;
                }
            }
            self.harvest_messages();
        }
    }

    fn apply_snapshot(&mut self, data: SnapshotData) {
        if let Some(version) = data.version {
            let hint = if self.prefs.managed_mode_enabled {
                self.prefs.core_engine.display_name()
            } else {
                ""
            };
            let kind = rclash_core::capabilities::BackendCapabilities::detect_engine_kind(
                hint,
                &version.version,
            );
            apply_engine_features_for_host(&mut self.capabilities, kind);
            self.version = Some(version);
        }
        if let Some(config) = data.config {
            self.config = config;
            self.prefs.routing_mode = self.config.mode;
        }
        if let Some(proxies) = data.proxies {
            self.proxies = proxies;
            self.restore_saved_selections_once();
            if self
                .proxies_group
                .as_deref()
                .is_none_or(|g| !self.proxies.groups.iter().any(|x| x.name == g))
            {
                self.proxies_group = self
                    .proxies
                    .groups
                    .iter()
                    .find(|g| !g.hidden && g.name != "GLOBAL")
                    .or_else(|| self.proxies.groups.first())
                    .map(|g| g.name.clone());
            }
        }
        self.proxy_providers = data.providers;
        if let Some(rules) = data.rules {
            self.rules = rules;
        }
        self.rule_providers = data.rule_providers;
        self.health_error = data.error;
    }

    pub fn saved_selections_for_current_profile(
        &self,
    ) -> std::collections::BTreeMap<String, String> {
        if let Some(pid) = self.profile_index.active_profile_id.as_ref() {
            if let Some(map) = self.prefs.profile_selected_proxies.get(pid) {
                if !map.is_empty() {
                    return map.clone();
                }
            }
        }
        self.prefs.selected_proxies.clone()
    }

    fn restore_saved_selections_once(&mut self) {
        if !self.prefs.managed_mode_enabled || self.health != Health::Connected {
            return;
        }
        let gen = self.generation;
        if self.selection_restored_for_gen == Some(gen) {
            return;
        }
        let saved = self.saved_selections_for_current_profile();
        let to_apply =
            plan_saved_selections(&self.proxies, &saved, &self.selection_manually_touched);
        self.selection_restored_for_gen = Some(gen);
        if to_apply.is_empty() {
            return;
        }
        let Some(backend) = self.backend.clone() else {
            return;
        };
        for (group, node) in to_apply {
            // Optimistic local echo so UI immediately shows the restored node.
            if let Some(entry) = self.proxies.groups.iter_mut().find(|g| g.name == group) {
                entry.now = node.clone();
            }
            let b = backend.clone();
            self.runtime_handle.spawn(async move {
                let _ = b.select_proxy(group, node).await;
            });
        }
        // Snapshot refresh is already triggered by core subscription; optimistic UI stays intact.
    }
}

impl Client {
    fn run_action<F>(&self, refresh: bool, fut: F)
    where
        F: std::future::Future<Output = Result<Option<String>, rclash_core::CoreError>>
            + Send
            + 'static,
    {
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            let (message, error) = match fut.await {
                Ok(message) => (message, None),
                Err(err) => (None, Some(err.to_string())),
            };
            emit(
                &tx,
                &waker,
                Event::Action {
                    message,
                    error,
                    refresh,
                },
            );
        });
    }

    fn run_cap_action<F>(&self, cap_kind: &'static str, fut: F)
    where
        F: std::future::Future<Output = Result<Option<String>, rclash_core::CoreError>>
            + Send
            + 'static,
    {
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            let (message, error, unsupported) = match fut.await {
                Ok(m) => (m, None, false),
                Err(err) => {
                    let txt = err.to_string();
                    let unsup = matches!(err, rclash_core::CoreError::Unsupported(_))
                        || txt.contains("404")
                        || txt.contains("501");
                    (
                        None,
                        Some(if unsup {
                            "当前内核不支持该功能（已自动禁用此按钮）".to_string()
                        } else {
                            txt
                        }),
                        unsup,
                    )
                }
            };
            emit(
                &tx,
                &waker,
                Event::CapabilityResult {
                    cap: cap_kind.to_owned(),
                    unsupported,
                    message,
                    error,
                },
            );
        });
    }

    pub fn select_proxy(&mut self, group: String, node: String) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.selection_manually_touched.insert(group.clone());
        self.prefs
            .selected_proxies
            .insert(group.clone(), node.clone());
        if let Some(pid) = self.profile_index.active_profile_id.clone() {
            self.prefs
                .profile_selected_proxies
                .entry(pid)
                .or_default()
                .insert(group.clone(), node.clone());
        }
        self.save_prefs();
        // Optimistic local echo; the snapshot refresh confirms it.
        if let Some(entry) = self.proxies.groups.iter_mut().find(|g| g.name == group) {
            entry.now = node.clone();
        }
        self.run_action(true, async move {
            backend.select_proxy(group, node).await?;
            Ok(None)
        });
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            tokio::time::sleep(Duration::from_millis(450)).await;
            emit(&tx, &waker, Event::RefreshExitIpAfterSwitch);
        });
    }

    pub fn test_group_delay(&mut self, group: String) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let generation = self.group_gen.get(&group).copied().unwrap_or(0) + 1;
        self.group_gen.insert(group.clone(), generation);
        self.testing_groups.insert(group.clone());
        let url = self.prefs.delay_test_url.clone();
        let timeout = self.prefs.delay_test_timeout_ms;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            let result = backend
                .test_group_delay(group.clone(), url, timeout)
                .await
                .map_err(|e| e.to_string());
            emit(
                &tx,
                &waker,
                Event::GroupDelay {
                    group,
                    generation,
                    result,
                },
            );
        });
    }

    pub fn test_node_delay(&mut self, name: String) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let generation = self.node_gen.get(&name).copied().unwrap_or(0) + 1;
        self.node_gen.insert(name.clone(), generation);
        self.testing_nodes.insert(name.clone());
        let url = self.prefs.delay_test_url.clone();
        let timeout = self.prefs.delay_test_timeout_ms;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            let result = backend
                .test_proxy_delay(name.clone(), url, timeout)
                .await
                .map_err(|e| e.to_string());
            emit(
                &tx,
                &waker,
                Event::NodeDelay {
                    name,
                    generation,
                    result,
                },
            );
        });
    }

    pub fn set_log_paused(&mut self, paused: bool) {
        self.logs_paused = paused;
        if paused {
            self.logs.clear();
        }
        if let Some(backend) = &self.backend {
            backend.set_log_stream_paused(paused);
        }
        if let Some(tx) = &self.log_control_tx {
            let next = if paused || self.prefs.managed_log_level == LogLevel::Silent {
                None
            } else {
                Some(self.prefs.managed_log_level)
            };
            let _ = tx.send(next);
        }
    }

    pub fn set_core_log_level(&mut self, level: LogLevel) {
        self.prefs.managed_log_level = level;
        self.config.log_level = level;
        if level == LogLevel::Silent {
            self.logs.clear();
        }
        self.save_prefs();
        self.logs_level = level;
        if let Some(backend) = &self.backend {
            backend.set_log_stream_paused(level == LogLevel::Silent || self.logs_paused);
        }
        if let Some(tx) = &self.log_control_tx {
            let next = if self.logs_paused || level == LogLevel::Silent {
                None
            } else {
                Some(level)
            };
            let _ = tx.send(next);
        }
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.run_action(false, async move {
            backend
                .patch_configs(CoreConfigPatch {
                    log_level: Some(level),
                    ..Default::default()
                })
                .await?;
            Ok(None)
        });
    }

    pub fn set_routing_mode(&mut self, mode: RoutingMode) {
        if !self.session_can_change_mode() {
            return;
        }
        self.prefs.routing_mode = mode;
        self.save_prefs();
        let Some(backend) = self.backend.clone() else {
            self.config.mode = mode;
            return;
        };
        self.config.mode = mode;
        self.retry_after = Some((Instant::now() + Duration::from_secs(8), mode));
        self.run_action(true, async move {
            backend
                .patch_configs(CoreConfigPatch {
                    mode: Some(mode),
                    ..Default::default()
                })
                .await?;
            Ok(None)
        });
    }

    pub fn session_can_change_mode(&self) -> bool {
        self.backend.is_some() && self.capabilities.allow_runtime_config_patch
    }

    pub fn close_connection(&mut self, id: String) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.run_action(false, async move {
            backend.close_connection(id).await?;
            Ok(None)
        });
    }

    pub fn set_rule_disabled(&mut self, index: usize, disabled: bool) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.run_cap_action("rules", async move {
            backend.set_rule_disabled(index, disabled).await?;
            Ok(Some(if disabled {
                "规则已临时禁用（重启或重载配置后恢复）".into()
            } else {
                "规则已重新启用".into()
            }))
        });
    }

    pub fn flush_dns_cache(&mut self) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.run_cap_action("cache", async move {
            backend.flush_dns_cache().await?;
            Ok(Some("DNS 缓存已清空".into()))
        });
    }

    pub fn flush_fake_ip_cache(&mut self) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.run_cap_action("cache", async move {
            backend.flush_fake_ip_cache().await?;
            Ok(Some("fake-ip 缓存已清空".into()))
        });
    }

    pub fn query_dns(&mut self, name: &str, qtype: &str) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let qname = name.trim().to_owned();
        if qname.is_empty() {
            return;
        }
        let qt = qtype.trim().to_owned();
        self.run_cap_action("dns", async move {
            let records = backend.query_dns(&qname, &qt).await?;
            if records.is_empty() {
                Ok(Some(format!("DNS {} → 未返回记录", qname)))
            } else {
                let list = records
                    .iter()
                    .take(6)
                    .map(|r| format!("{} (TTL {}s)", r.data, r.ttl))
                    .collect::<Vec<_>>()
                    .join(", ");
                Ok(Some(format!("DNS {} → {}", qname, list)))
            }
        });
    }

    pub fn healthcheck_provider(&mut self, name: String) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.run_cap_action("health", async move {
            backend.healthcheck_provider(name).await?;
            Ok(Some("提供者健康检查已触发".into()))
        });
    }

    pub fn close_all_connections(&mut self) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.run_action(false, async move {
            backend.close_all_connections().await?;
            Ok(Some("Closed all connections".into()))
        });
    }

    pub fn refresh_proxy_provider(&mut self, name: String) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.run_action(true, async move {
            backend.refresh_proxy_provider(name).await?;
            Ok(None)
        });
    }

    pub fn refresh_rule_provider(&mut self, name: String) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.run_action(true, async move {
            backend.refresh_rule_provider(name).await?;
            Ok(None)
        });
    }

    pub fn refresh_available(&self) -> bool {
        self.backend.is_some()
    }
}

impl Client {
    pub fn activate_profile(&mut self, id: &str) {
        let store = ProfileStore::new(self.paths.clone());
        if let Err(err) = self.profile_index.activate(id) {
            self.last_error = Some(err.to_string());
            return;
        }
        if let Err(err) = store.save_index(&self.profile_index) {
            self.last_error = Some(err.to_string());
            return;
        }
        self.selected_profile_id = Some(id.to_owned());
        self.delays.clear();
        self.seed_cached_delays();
        self.notice = Some("Profile activated".into());
        self.last_error = None;
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if self.managed.is_some() || (self.prefs.managed_mode_enabled && self.backend.is_some()) {
            self.start_managed();
        }
        #[cfg(target_os = "android")]
        if self.health == Health::Connected {
            self.android_restart_pending = true;
            self.stop_managed();
        }
    }

    pub fn delete_profile(&mut self, id: &str) {
        let store = ProfileStore::new(self.paths.clone());
        let Some(pos) = self.profile_index.profiles.iter().position(|p| p.id == id) else {
            return;
        };
        let removed = self.profile_index.profiles.remove(pos);
        self.profile_index.active_profile_id = self
            .profile_index
            .active_profile_or_first()
            .map(|p| p.id.clone());
        if let Err(err) = store.save_index(&self.profile_index) {
            self.last_error = Some(err.to_string());
            return;
        }
        if let Err(err) = store.remove_profile_files(&removed, &self.profile_index) {
            self.last_error = Some(err.to_string());
        }
        self.selected_profile_id = self
            .profile_index
            .active_profile_or_first()
            .map(|p| p.id.clone());
        if self.editor_profile_id.as_deref() == Some(id) {
            self.editor_profile_id = None;
            self.editor_content.clear();
            self.editor_dirty = false;
        }
        self.notice = Some(format!("Deleted {}", removed.name));
    }

    pub fn create_local_profile(&mut self) {
        let name = self.new_profile_name.trim().to_owned();
        let name = if name.is_empty() {
            "Local Profile".to_owned()
        } else {
            name
        };
        let template = "mixed-port: 7890\nmode: rule\nlog-level: info\nproxies: []\nproxy-groups: []\nrules:\n  - MATCH,DIRECT\n";
        let store = ProfileStore::new(self.paths.clone());
        match store.create_local_profile(&mut self.profile_index, &name, template) {
            Ok(profile) => {
                self.new_profile_name.clear();
                self.notice = Some(format!("Created {}", profile.name));
                self.selected_profile_id = Some(profile.id);
            }
            Err(err) => self.last_error = Some(err.to_string()),
        }
    }

    pub fn add_subscription(&mut self) {
        let name = self.sub_name.trim().to_owned();
        let url = self.sub_url.trim().to_owned();
        if url.is_empty() {
            self.last_error = Some("Subscription URL is required".into());
            return;
        }
        let request =
            SubscriptionRequest::add(name, &url, &self.prefs).with_proxy(self.local_proxy_addr());
        let store = ProfileStore::new(self.paths.clone());
        let secrets = self.secrets.clone();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.notice = Some("Downloading subscription...".into());
        self.runtime_handle.spawn(async move {
            let result = async {
                let download = request.download(Some(secrets)).await?;
                let mut index = store.try_load_index()?;
                let id = download.publish(&store, &mut index)?;
                let _ = id;
                Ok::<_, rclash_core::CoreError>(index)
            }
            .await;
            let event = match result {
                Ok(index) => Event::Profiles {
                    index: Ok(index),
                    message: Some("Subscription added".into()),
                },
                Err(err) => Event::Profiles {
                    index: Err(err.to_string()),
                    message: None,
                },
            };
            emit(&tx, &waker, event);
        });
        self.sub_name.clear();
        self.sub_url.clear();
    }

    pub fn refresh_subscription(&mut self, id: String) {
        let proxy = self.local_proxy_addr();
        let Some(request) =
            SubscriptionRequest::refresh(&self.profile_index, id.clone(), &self.prefs)
                .map(|r| r.with_proxy(proxy))
        else {
            self.last_error = Some("Profile is not a subscription".into());
            return;
        };
        self.sub_refresh_states
            .insert(id.clone(), SubRefreshState::Updating);
        let store = ProfileStore::new(self.paths.clone());
        let secrets = self.secrets.clone();
        let index = self.profile_index.clone();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.notice = Some("正在刷新订阅…".into());
        self.runtime_handle.spawn(async move {
            let result = async {
                let download = request.download(Some(secrets)).await?;
                let mut index = index;
                download.publish(&store, &mut index)?;
                Ok::<_, rclash_core::CoreError>(index)
            }
            .await;
            match result {
                Ok(index) => {
                    emit(
                        &tx,
                        &waker,
                        Event::SubRefreshStatus {
                            id: id.clone(),
                            state: SubRefreshState::Success,
                            error: None,
                            quiet: false,
                        },
                    );
                    emit(
                        &tx,
                        &waker,
                        Event::SubBatchRefreshDone {
                            updated: 1,
                            failed: 0,
                            index: Some(index),
                        },
                    );
                }
                Err(err) => {
                    let err_str = err.to_string();
                    emit(
                        &tx,
                        &waker,
                        Event::SubRefreshStatus {
                            id: id.clone(),
                            state: SubRefreshState::Failed,
                            error: Some(err_str),
                            quiet: false,
                        },
                    );
                    emit(
                        &tx,
                        &waker,
                        Event::SubBatchRefreshDone {
                            updated: 0,
                            failed: 1,
                            index: None,
                        },
                    );
                }
            }
        });
    }

    pub fn open_editor(&mut self, profile_id: String) {
        let Some(profile) = self
            .profile_index
            .profiles
            .iter()
            .find(|p| p.id == profile_id)
        else {
            return;
        };
        let store = ProfileStore::new(self.paths.clone());
        match store.read_profile_yaml(profile) {
            Ok(yaml) => {
                self.editor_profile_id = Some(profile.id.clone());
                self.editor_name = profile.name.clone();
                self.editor_content = yaml;
                self.editor_dirty = false;
                self.profiles_tab = ProfilesTab::Editor;
            }
            Err(err) => self.last_error = Some(err.to_string()),
        }
    }

    pub fn save_editor(&mut self) {
        let Some(id) = self.editor_profile_id.clone() else {
            return;
        };
        let Some(profile) = self
            .profile_index
            .profiles
            .iter()
            .find(|p| p.id == id)
            .cloned()
        else {
            return;
        };
        let store = ProfileStore::new(self.paths.clone());
        match store.write_profile_yaml(&profile, &self.editor_content) {
            Ok(()) => {
                self.editor_dirty = false;
                self.notice = Some("Profile saved".into());
                self.last_error = None;
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                if self.managed.is_some() {
                    self.start_managed();
                }
                #[cfg(target_os = "android")]
                if self.health == Health::Connected {
                    self.android_restart_pending = true;
                    self.stop_managed();
                }
            }
            Err(err) => self.last_error = Some(err.to_string()),
        }
    }

    fn spawn_tailscale_watch(&mut self, backend: Arc<dyn CoreBackend>) {
        if let Some(task) = self.tailscale_task.take() {
            task.abort();
        }
        if !self.prefs.tailscale.enable && !self.pending_tailscale_login {
            return;
        }
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.tailscale_task = Some(self.runtime_handle.spawn(async move {
            let mut stream = backend.tailscale_watch();
            while let Some(st) = stream.next().await {
                emit(&tx, &waker, Event::TailscaleStatus(st));
            }
        }));
    }

    fn has_concord_ipc_backend(&self) -> bool {
        #[cfg(target_os = "android")]
        {
            self.backend.is_some()
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            self.managed
                .as_ref()
                .is_some_and(|m| m.concord_ipc_client().is_some())
        }
    }

    /// Cleanly restarts the local Concord core into native embedded IPC mode so `mesh.*` works.
    /// Used only when the running core is an old `concord run` HTTP process without an IPC session.
    fn ensure_native_core_for_tailscale(&mut self, auto_login: bool) {
        #[cfg(target_os = "android")]
        {
            let _ = auto_login;
            self.prefs.tailscale.enable = true;
            self.save_prefs();
            self.start_managed();
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            self.prefs.tailscale.enable = true;
            self.save_prefs();
            self.pending_tailscale_login = auto_login;
            if matches!(self.health, Health::ManagedStarting) {
                self.tailscale_busy = true;
                if auto_login {
                    self.pending_tailscale_login = true;
                } else {
                    self.pending_ts_desired = Some(true);
                }
                self.notice = Some("内核正在启动中，就绪后将自动完成 Tailscale 配置…".into());
                return;
            }
            self.start_managed();
        }
    }

    pub fn apply_tailscale(&mut self, next: rclash_core::config::TailscalePreferences) {
        if let Err(msg) = next.validate() {
            self.last_error = Some(msg);
            return;
        }
        let enable = next.enable;
        self.tailscale_prev_enable = !enable;
        self.tailscale_op_id = self.tailscale_op_id.wrapping_add(1);
        self.pending_tailscale_login = false;
        self.prefs.tailscale = next.clone();
        self.save_prefs();
        self.last_error = None;
        if !enable {
            self.tailscale_status = None;
            if let Some(task) = self.tailscale_task.take() {
                task.abort();
            }
            self.pending_tailscale_login = false;
        }
        let core_ready = matches!(self.health, Health::Connected) && self.backend.is_some();
        if !core_ready {
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if self.prefs.core_engine == rclash_core::config::CoreEngine::Concord {
                self.pending_ts_desired = Some(enable);
                self.tailscale_busy = true;
                self.tailscale_disabling = !enable;
                if !matches!(
                    self.health,
                    Health::ManagedStarting | Health::ManagedStopping
                ) {
                    self.start_managed();
                }
                self.notice = Some(if enable {
                    "正在启动内核并应用 Tailscale…".into()
                } else {
                    "正在应用关闭 Tailscale…".into()
                });
                return;
            }
            self.pending_ts_desired = None;
            self.tailscale_busy = false;
            self.tailscale_disabling = false;
            self.notice = Some("Tailscale 设置已保存，启动内核后生效".into());
            return;
        }
        self.tailscale_busy = true;
        self.tailscale_disabling = !enable;
        if enable {
            self.ts_runtime_touched = true;
        }
        self.run_tailscale_apply(next, true);
    }

    fn run_tailscale_apply(
        &mut self,
        next: rclash_core::config::TailscalePreferences,
        allow_ipc_repair: bool,
    ) {
        let op = self.tailscale_op_id;
        let Some(backend) = self.backend.clone() else {
            self.tailscale_busy = false;
            self.tailscale_disabling = false;
            return;
        };
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let zh = matches!(
            self.prefs.effective_locale(),
            rclash_core::config::SupportedLocale::ZhCn
        );
        self.runtime_handle.spawn(async move {
            match backend.tailscale_apply_prefs(next.clone()).await {
                Ok(()) => {
                    let msg = if next.enable {
                        if zh {
                            "Tailscale 已开启".into()
                        } else {
                            "Tailscale enabled".into()
                        }
                    } else {
                        if zh {
                            "Tailscale 已关闭".into()
                        } else {
                            "Tailscale disabled".into()
                        }
                    };
                    if next.enable {
                        if let Ok(st) = backend.tailscale_status().await {
                            emit(&tx, &waker, Event::TailscaleStatus(st));
                        }
                    }
                    emit(
                        &tx,
                        &waker,
                        Event::TailscaleAction {
                            ok: true,
                            message: msg,
                        },
                    );
                }
                Err(e) => {
                    let msg_str = e.to_string();
                    let ipc_lost = msg_str.contains("IPC") || msg_str.contains("disconnected");
                    if allow_ipc_repair && ipc_lost {
                        emit(
                            &tx,
                            &waker,
                            Event::TailscaleRepairIpc {
                                enable: next.enable,
                                op,
                            },
                        );
                    } else {
                        emit(
                            &tx,
                            &waker,
                            Event::TailscaleApplyFailed {
                                enable: next.enable,
                                message: format!("Tailscale 应用失败: {msg_str}"),
                                op,
                            },
                        );
                    }
                }
            }
        });
    }

    /// Restarts the local core with Tailscale disabled so the tsnet DLL runtime base is
    /// completely unloaded from memory. Explicit user action only (never automatic).
    pub fn unload_tailscale_runtime(&mut self) {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            let mut next = self.prefs.tailscale.clone();
            next.enable = false;
            self.apply_tailscale(next);
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            if !self.prefs.managed_mode_enabled
                || matches!(
                    self.health,
                    Health::ManagedStarting | Health::ManagedStopping
                )
            {
                self.prefs.tailscale.enable = false;
                self.save_prefs();
                self.ts_runtime_touched = false;
                self.tailscale_status = None;
                self.notice = Some("Tailscale 已保持关闭，内核重启后完全释放组网内存".into());
                return;
            }
            self.prefs.tailscale.enable = false;
            self.save_prefs();
            self.tailscale_status = None;
            self.pending_ts_desired = None;
            self.pending_tailscale_login = false;
            self.tailscale_busy = false;
            self.tailscale_disabling = false;
            self.notice =
                Some("正在重启内核以完全卸载组网组件并释放内存（几秒后自动恢复）…".into());
            // Clean restart so concord_tsnet.dll is never loaded in the new core process.
            self.start_managed();
            // Once restarted cleanly, ts_runtime_touched resets in attach_backend.
        }
    }

    pub fn set_tailscale_enabled(&mut self, enable: bool) {
        let mut next = self.prefs.tailscale.clone();
        next.enable = enable;
        self.apply_tailscale(next);
    }

    pub fn refresh_tailscale_status(&mut self) {
        self.spawn_tailscale_status_fetch();
    }

    fn spawn_tailscale_status_fetch(&mut self) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            if let Ok(st) = backend.tailscale_status().await {
                emit(&tx, &waker, Event::TailscaleStatus(st));
            }
        });
    }

    pub fn tailscale_login(&mut self) {
        self.ts_runtime_touched = true;
        self.last_error = None;
        self.prefs.tailscale.enable = true;
        let next = self.prefs.tailscale.clone();
        self.save_prefs();

        #[cfg(not(target_os = "android"))]
        let has_ipc = self.has_concord_ipc_backend();
        #[cfg(target_os = "android")]
        let has_ipc = self.backend.is_some();

        if !has_ipc || self.backend.is_none() {
            self.tailscale_busy = true;
            self.tailscale_status = Some(rclash_core::config::TailscaleStatus {
                state: "starting".into(),
                login_state: "fetching".into(),
                ..Default::default()
            });
            self.pending_ts_desired = Some(true);
            // If a core is already starting, do NOT interrupt it — just let it finish and auto-login.
            if matches!(
                self.health,
                crate::client::Health::ManagedStarting | crate::client::Health::ManagedStopping
            ) {
                self.pending_tailscale_login = true;
                self.notice = Some("内核正在启动中，就绪后将自动获取 Tailscale 登录链接…".into());
                return;
            }
            self.notice = Some("正在以原生组网模式启动内核，随后自动获取登录链接…".into());
            self.ensure_native_core_for_tailscale(true);
            return;
        }

        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.tailscale_busy = true;
        self.tailscale_status = Some(rclash_core::config::TailscaleStatus {
            state: "starting".into(),
            login_state: "fetching".into(),
            ..Default::default()
        });
        self.notice = Some("正在请求 Tailscale 登录链接…".into());
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            if let Err(e) = backend.tailscale_apply_prefs(next).await {
                emit(
                    &tx,
                    &waker,
                    Event::TailscaleAction {
                        ok: false,
                        message: format!("启用 Tailscale 失败: {e}"),
                    },
                );
                return;
            }
            for _ in 0..20 {
                if let Ok(st) = backend.tailscale_status().await {
                    if st.state == "running" {
                        emit(&tx, &waker, Event::TailscaleStatus(st));
                        emit(&tx, &waker, Event::TailscaleFetchFinished);
                        return;
                    }
                    if st.state == "needsLogin" || st.login_state == "fetching" {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            let login_res = backend.tailscale_login().await;
            if let Err(e) = login_res {
                if let Ok(st) = backend.tailscale_status().await {
                    if st.state != "running"
                        && st.login_url.is_none()
                        && st.login_state != "fetching"
                    {
                        emit(
                            &tx,
                            &waker,
                            Event::TailscaleAction {
                                ok: false,
                                message: format!("登录请求失败: {e}"),
                            },
                        );
                        return;
                    }
                }
            }
            for _ in 0..35 {
                tokio::time::sleep(Duration::from_millis(1000)).await;
                match backend.tailscale_status().await {
                    Ok(st) => {
                        let done = st.login_url.is_some()
                            || st.state == "running"
                            || st.login_state == "failed";
                        let clone_st = st.clone();
                        emit(&tx, &waker, Event::TailscaleStatus(st));
                        if done {
                            if clone_st.login_state == "failed" {
                                let msg = clone_st
                                    .login_error
                                    .unwrap_or_else(|| "登录链接获取失败".into());
                                emit(
                                    &tx,
                                    &waker,
                                    Event::TailscaleAction {
                                        ok: false,
                                        message: msg,
                                    },
                                );
                            }
                            emit(&tx, &waker, Event::TailscaleFetchFinished);
                            return;
                        }
                    }
                    Err(_) => {
                        emit(&tx, &waker, Event::TailscaleFetchFinished);
                        return;
                    }
                }
            }
            emit(&tx, &waker, Event::TailscaleFetchFinished);
        });
    }

    pub fn tailscale_logout(&mut self) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.tailscale_busy = true;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            match backend.tailscale_logout().await {
                Ok(()) => {
                    if let Ok(st) = backend.tailscale_status().await {
                        emit(&tx, &waker, Event::TailscaleStatus(st));
                    }
                    emit(
                        &tx,
                        &waker,
                        Event::TailscaleAction {
                            ok: true,
                            message: "已退出 Tailscale 登录".into(),
                        },
                    );
                }
                Err(e) => emit(
                    &tx,
                    &waker,
                    Event::TailscaleAction {
                        ok: false,
                        message: format!("登出失败: {e}"),
                    },
                ),
            }
        });
    }

    pub fn tailscale_ping(&mut self, addr: String) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        if !self.has_concord_ipc_backend() {
            #[cfg(target_os = "android")]
            let ok = true;
            #[cfg(not(target_os = "android"))]
            let ok = false;
            if !ok {
                self.notice = Some("实时 Ping 需要原生组网通道，正在重启到原生模式…".into());
                self.ensure_native_core_for_tailscale(false);
                return;
            }
        }
        self.tailscale_pings.insert(addr.clone(), "…".into());
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            match backend.tailscale_ping(addr.clone()).await {
                Ok((ms, path, via)) => {
                    let text = if via.is_empty() {
                        format!("{ms} ms · {path}")
                    } else {
                        format!("{ms} ms · {path} ({via})")
                    };
                    emit(&tx, &waker, Event::TailscalePingDone { addr, text });
                }
                Err(_) => emit(
                    &tx,
                    &waker,
                    Event::TailscalePingDone {
                        addr,
                        text: "超时 / 不可达".into(),
                    },
                ),
            }
        });
    }

    pub fn run_preview(&mut self) {
        let Some(id) = self.editor_profile_id.clone().or_else(|| {
            self.profile_index
                .active_profile_or_first()
                .map(|p| p.id.clone())
        }) else {
            self.last_error = Some("No profile selected".into());
            return;
        };
        let Some(profile) = self
            .profile_index
            .profiles
            .iter()
            .find(|p| p.id == id)
            .cloned()
        else {
            return;
        };
        let paths = self.paths.clone();
        let index = self.profile_index.clone();
        let prefs = self.prefs.clone();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        // On Android the embedded engine validates the YAML directly; when the editor holds
        // this profile validate the text on screen (saved or not), matching what the user sees.
        #[cfg(target_os = "android")]
        let editor_text = if self.editor_profile_id.as_deref() == Some(id.as_str()) {
            Some(self.editor_content.clone())
        } else {
            None
        };
        self.runtime_handle.spawn(async move {
            #[cfg(target_os = "android")]
            let result = match editor_text {
                Some(text) => crate::android_vpn::preview_yaml(&text),
                None => managed::preview(&paths, &index, &profile, &prefs).await,
            };
            #[cfg(not(target_os = "android"))]
            let result = managed::preview(&paths, &index, &profile, &prefs).await;
            emit(&tx, &waker, Event::Preview { result });
        });
    }
}

impl Client {
    pub fn add_endpoint(&mut self) {
        let url = self.endpoint_url.trim().trim_end_matches('/').to_owned();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            self.last_error = Some("Endpoint URL must start with http:// or https://".into());
            return;
        }
        let name = self.endpoint_name.trim();
        let name = if name.is_empty() {
            url.clone()
        } else {
            name.to_owned()
        };
        let secret = self.endpoint_secret.trim().to_owned();
        let mut hash = 0xcbf29ce484222325u64;
        for byte in url.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        let id = format!("custom-{hash:016x}");
        let stored_secret = if secret.is_empty() {
            None
        } else {
            match store_secret_reference(self.secrets.as_ref(), &secret) {
                Ok(reference) => Some(reference),
                Err(err) => {
                    self.last_error = Some(err.to_string());
                    return;
                }
            }
        };
        let endpoint = CoreEndpoint {
            id: id.clone(),
            name,
            transport: rclash_core::models::EndpointTransport::Http {
                base_url: url,
                tls_mode: rclash_core::models::TlsMode::SystemRoots,
            },
            secret: stored_secret,
            is_auto_discovered: false,
            is_verge_managed: false,
            allow_runtime_config_patch: Some(true),
        };
        if let Some(existing) = self.prefs.endpoints.iter_mut().find(|e| e.id == id) {
            *existing = endpoint;
        } else {
            self.prefs.endpoints.push(endpoint);
        }
        self.prefs.active_endpoint_id = Some(id.clone());
        self.save_prefs();
        self.endpoint_name.clear();
        self.endpoint_url.clear();
        self.endpoint_secret.clear();
        self.connect_endpoint(&id);
    }

    pub fn remove_endpoint(&mut self, id: &str) {
        if self.prefs.active_endpoint_id.as_deref() == Some(id) {
            self.last_error = Some("Switch to another endpoint before removing this one.".into());
            return;
        }
        let Some(pos) = self.prefs.endpoints.iter().position(|e| e.id == id) else {
            return;
        };
        let removed = self.prefs.endpoints.remove(pos);
        if let Some(reference) = removed.secret.as_deref() {
            if !self
                .prefs
                .endpoints
                .iter()
                .any(|e| e.secret.as_deref() == Some(reference))
            {
                let _ = remove_secret_reference(self.secrets.as_ref(), reference);
            }
        }
        self.save_prefs();
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn import_verge(&mut self) {
        let Some(src) = self.import_source.clone() else {
            self.last_error = Some("Clash Verge directory not found.".into());
            return;
        };
        self.import_from_source(src, "Clash Verge");
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn import_flclash(&mut self) {
        let Some(src) = self.flclash_source.clone() else {
            self.last_error = Some("FlClash directory not found.".into());
            return;
        };
        self.import_from_source(src, "FlClash");
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn import_from_source(&mut self, src: PathBuf, label: &'static str) {
        let paths = self.paths.clone();
        let prefs = self.prefs.clone();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.last_error = None;
        self.notice = Some(format!("Importing from {label}..."));
        self.runtime_handle.spawn_blocking(move || {
            use rclash_backend::{import_profiles, ProfileStore};
            let store = ProfileStore::new(paths.clone());
            let had_profiles = !store.load_index().profiles.is_empty();
            match import_profiles(&src, &paths) {
                Ok((report, index)) => {
                    let mut prefs = prefs;
                    report.imported_settings.apply_to(&mut prefs, had_profiles);
                    prefs.managed_mode_enabled = true;
                    prefs.tun_enabled = true;
                    prefs.sysproxy_enabled = true;
                    if let Err(err) = prefs.save_atomic(&paths.preferences_file()) {
                        emit(
                            &tx,
                            &waker,
                            Event::Action {
                                message: None,
                                error: Some(err.to_string()),
                                refresh: false,
                            },
                        );
                        return;
                    }
                    emit(&tx, &waker, Event::Prefs(Box::new(prefs)));
                    let msg = if report.imported_profiles.is_empty() {
                        format!(
                            "No new profiles imported ({} skipped)",
                            report.warnings.len()
                        )
                    } else {
                        format!(
                            "Imported {} profiles, {} overrides, {} GeoDB",
                            report.imported_profiles.len(),
                            report.imported_overrides.len(),
                            report.imported_geodb.len()
                        )
                    };
                    emit(
                        &tx,
                        &waker,
                        Event::Profiles {
                            index: Ok(index),
                            message: Some(msg),
                        },
                    );
                }
                Err(err) => emit(
                    &tx,
                    &waker,
                    Event::Action {
                        message: None,
                        error: Some(err.to_string()),
                        refresh: false,
                    },
                ),
            }
        });
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn update_geodb(&mut self) {
        if self.geodb_busy {
            return;
        }
        let manager = GeoDbManager::new(self.paths.clone());
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let proxy = if self.health == Health::Connected {
            Some(format!("127.0.0.1:{}", self.prefs.managed_mixed_port))
        } else {
            None
        };
        self.geodb_busy = true;
        self.notice = Some("Updating GeoDB...".into());
        self.runtime_handle.spawn(async move {
            let result = manager
                .update_all_default(
                    proxy.as_deref(),
                    rclash_core::config::SubscriptionProxyMode::AutoFallback,
                )
                .await
                .map(|_| ())
                .map_err(|err| err.to_string());
            let statuses = manager.statuses();
            emit(&tx, &waker, Event::GeoDb { result, statuses });
        });
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    pub fn import_verge(&mut self) {
        self.last_error = Some("Clash Verge import is only available on desktop.".into());
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    pub fn import_flclash(&mut self) {
        self.last_error = Some("FlClash import is only available on desktop.".into());
    }

    pub fn local_proxy_addr(&self) -> Option<String> {
        let port = if self.config.mixed_port > 0 {
            self.config.mixed_port
        } else {
            self.prefs.managed_mixed_port
        };
        if port == 0 {
            return None;
        }
        // Return local mixed port when core is connected OR already bound/listening on loopback,
        // so subscription AutoFallback can hand traffic to the core even during warm-up.
        let core_ready =
            self.backend.is_some() && matches!(self.health, Health::Connected | Health::Connecting);
        let listening = std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            std::time::Duration::from_millis(120),
        )
        .is_ok();
        if core_ready || listening {
            Some(format!("127.0.0.1:{port}"))
        } else {
            None
        }
    }

    fn primary_outbound_name(&self) -> String {
        if let Some(group) = self.proxies.groups.iter().find(|g| g.name == "GLOBAL") {
            return group.now.clone();
        }
        self.proxies
            .groups
            .iter()
            .find(|g| g.is_selector() && !g.hidden)
            .map(|g| g.now.clone())
            .unwrap_or_else(|| "DIRECT".into())
    }

    pub fn refresh_exit_ip(&mut self) {
        if std::env::args().any(|a| a == "--ui-preview") {
            self.exit_ip = Some(ExitIpInfo {
                ip: "203.0.113.42".into(),
                country_code: "JP".into(),
                org: "Example Network · 东京".into(),
            });
            self.exit_ip_loading = false;
            self.exit_ip_failed = false;
            return;
        }
        if self.health != Health::Connected || self.exit_ip_loading {
            return;
        }
        self.exit_ip_loading = true;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let proxy = self.local_proxy_addr();
        self.runtime_handle.spawn(async move {
            let mode = if proxy.is_some() {
                rclash_core::config::SubscriptionProxyMode::ViaProxy
            } else {
                rclash_core::config::SubscriptionProxyMode::Direct
            };
            let mut result = None;
            for url in [
                "http://ip-api.com/json/?fields=status,countryCode,isp,org,hosting,query",
                "https://api.ip.sb/geoip",
            ] {
                let request =
                    rclash_backend::fetch_url(url, "Rclash-CPUI/1.0", mode, proxy.as_deref());
                let Ok(Ok(resp)) = tokio::time::timeout(Duration::from_secs(4), request).await
                else {
                    continue;
                };
                if resp.status == 200 {
                    if let Some(info) = parse_exit_ip(&resp.body) {
                        result = Some(info);
                        break;
                    }
                }
            }
            emit(&tx, &waker, Event::ExitIp { result });
        });
    }
    /// Home manual refresh: exit IP + active subscription info + snapshot, with 10s anti-spam cooldown.
    pub fn refresh_home_info(&mut self) {
        let now = Instant::now();
        if let Some(last) = self.last_home_refresh_at {
            if now.duration_since(last) < Duration::from_secs(10) {
                let left = 10 - now.duration_since(last).as_secs().min(9);
                self.notice = Some(format!("刚刚已刷新过，请 {left} 秒后再试"));
                return;
            }
        }
        self.last_home_refresh_at = Some(now);
        self.refresh_exit_ip();
        self.refresh();
        self.probe_service_statuses(None);
        if let Some(id) = self.profile_index.active_profile_id.clone() {
            if matches!(
                self.profile_index
                    .profiles
                    .iter()
                    .find(|p| p.id == id)
                    .map(|p| &p.kind),
                Some(rclash_core::models::ProfileKind::Subscription { .. })
            ) {
                self.refresh_subscription(id);
            }
        }
    }

    pub fn set_find_process_mode(&mut self, mode: String) {
        if !matches!(mode.as_str(), "off" | "strict" | "always") {
            return;
        }
        self.prefs.find_process_mode = mode.clone();
        self.save_prefs();
        if let Some(backend) = self.backend.clone() {
            self.runtime_handle.spawn(async move {
                let _ = backend
                    .patch_configs(rclash_core::models::CoreConfigPatch {
                        find_process_mode: Some(mode),
                        ..Default::default()
                    })
                    .await;
            });
        }
    }

    pub fn set_subscription_auto_update_hours(&mut self, hours: u32) {
        self.prefs.subscription_auto_update_hours = hours;
        self.save_prefs();
    }

    pub fn refresh_all_subscriptions(&mut self, silent: bool) {
        if self.batch_refresh_running {
            if !silent {
                self.notice = Some("正在刷新订阅，请稍候…".into());
            }
            return;
        }
        let ids: Vec<String> = self
            .profile_index
            .profiles
            .iter()
            .filter(|p| {
                matches!(
                    p.kind,
                    rclash_core::models::ProfileKind::Subscription { .. }
                )
            })
            .map(|p| p.id.clone())
            .collect();
        if ids.is_empty() {
            if !silent {
                self.notice = Some("当前没有可刷新的订阅".into());
            }
            return;
        }
        self.batch_refresh_running = true;
        self.last_batch_silent = silent;
        self.last_auto_sub_update_at = Some(Instant::now());
        for id in &ids {
            self.sub_refresh_states
                .insert(id.clone(), SubRefreshState::Updating);
        }
        if !silent {
            self.notice = Some(format!("正在刷新 {} 个订阅…", ids.len()));
        }
        let proxy = self.local_proxy_addr();
        let requests: Vec<(String, SubscriptionRequest)> = ids
            .iter()
            .filter_map(|id| {
                SubscriptionRequest::refresh(&self.profile_index, id.clone(), &self.prefs)
                    .map(|r| (id.clone(), r.with_proxy(proxy.clone())))
            })
            .collect();
        let quiet_status = silent;
        let store = ProfileStore::new(self.paths.clone());
        let secrets = self.secrets.clone();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            let mut downloaded = Vec::new();
            let mut iter = requests.into_iter();
            loop {
                let batch: Vec<_> = iter.by_ref().take(4).collect();
                if batch.is_empty() {
                    break;
                }
                let mut futs = Vec::new();
                for (id, req) in batch {
                    let sec = secrets.clone();
                    futs.push(async move {
                        (id, req.download(Some(sec)).await.map_err(|e| e.to_string()))
                    });
                }
                downloaded.extend(futures::future::join_all(futs).await);
            }
            let mut latest_index = store.try_load_index().unwrap_or_default();
            let mut updated = 0usize;
            let mut failed = 0usize;
            for (id, res) in downloaded {
                match res {
                    Ok(dl) => match dl.publish(&store, &mut latest_index) {
                        Ok(_) => {
                            updated += 1;
                            emit(
                                &tx,
                                &waker,
                                Event::SubRefreshStatus {
                                    id,
                                    state: SubRefreshState::Success,
                                    error: None,
                                    quiet: quiet_status,
                                },
                            );
                        }
                        Err(e) => {
                            failed += 1;
                            emit(
                                &tx,
                                &waker,
                                Event::SubRefreshStatus {
                                    id,
                                    state: SubRefreshState::Failed,
                                    error: Some(e.to_string()),
                                    quiet: quiet_status,
                                },
                            );
                        }
                    },
                    Err(e) => {
                        failed += 1;
                        emit(
                            &tx,
                            &waker,
                            Event::SubRefreshStatus {
                                id,
                                state: SubRefreshState::Failed,
                                error: Some(e),
                                quiet: quiet_status,
                            },
                        );
                    }
                }
            }
            emit(
                &tx,
                &waker,
                Event::SubBatchRefreshDone {
                    updated,
                    failed,
                    index: Some(latest_index),
                },
            );
        });
    }

    fn check_auto_subscription_update(&mut self) {
        let hours = self.prefs.subscription_auto_update_hours;
        if hours == 0 || self.batch_refresh_running || self.auto_sub_retry_pending {
            return;
        }
        if self.prefs.managed_mode_enabled
            && matches!(
                self.health,
                Health::ManagedStarting | Health::ManagedStopping
            )
            && self.local_proxy_addr().is_none()
        {
            return;
        }
        let interval = Duration::from_secs(hours as u64 * 3600);
        if let Some(t) = self.last_auto_sub_update_at {
            if t.elapsed() < interval {
                return;
            }
        } else {
            let now_unix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let latest_sub_ts = self
                .profile_index
                .profiles
                .iter()
                .filter_map(|p| p.updated_at.as_deref()?.trim().parse::<i64>().ok())
                .max()
                .unwrap_or(0);
            if now_unix.saturating_sub(latest_sub_ts) < interval.as_secs() as i64 {
                return;
            }
        }
        self.refresh_all_subscriptions(true);
    }

    pub fn probe_service_statuses(&mut self, only: Option<&'static str>) {
        if std::env::args().any(|a| a == "--ui-preview") {
            let demo = [38u32, 64, 112, 45, 158];
            let mut idx = 0usize;
            for probe in &mut self.service_probes {
                if only.is_none_or(|id| probe.id == id) {
                    probe.status = ServiceProbeStatus::Ok(demo[idx % demo.len()]);
                    idx += 1;
                }
            }
            return;
        }
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let mut targets = Vec::new();
        for probe in &mut self.service_probes {
            if only.is_none_or(|id| probe.id == id) && probe.status != ServiceProbeStatus::Probing {
                probe.status = ServiceProbeStatus::Probing;
                targets.push((probe.id, probe.url));
            }
        }
        if targets.is_empty() {
            return;
        }
        let proxy = self.local_proxy_addr();
        let node = self.primary_outbound_name();
        let timeout = self.prefs.delay_test_timeout_ms.clamp(1000, 8000);
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        for (id, url) in targets {
            let tx = tx.clone();
            let waker = waker.clone();
            let backend = backend.clone();
            let proxy = proxy.clone();
            let node = node.clone();
            self.runtime_handle.spawn(async move {
                let status = if let Some(addr) = proxy.as_deref() {
                    match rclash_backend::probe_url_via_proxy(url, addr, timeout).await {
                        rclash_backend::ProxyProbeOutcome::Ok(ms) => ServiceProbeStatus::Ok(ms),
                        rclash_backend::ProxyProbeOutcome::Failed => ServiceProbeStatus::Failed,
                        rclash_backend::ProxyProbeOutcome::ProxyUnreachable => {
                            match backend
                                .test_proxy_delay(node, url.to_string(), timeout)
                                .await
                            {
                                Ok(ms) if ms > 0 => ServiceProbeStatus::Ok(ms),
                                _ => ServiceProbeStatus::Failed,
                            }
                        }
                    }
                } else {
                    match backend
                        .test_proxy_delay(node, url.to_string(), timeout)
                        .await
                    {
                        Ok(ms) if ms > 0 => ServiceProbeStatus::Ok(ms),
                        _ => ServiceProbeStatus::Failed,
                    }
                };
                emit(&tx, &waker, Event::ServiceProbe { id, status });
            });
        }
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn toggle_system_proxy(&mut self) {
        if std::env::args().any(|a| a == "--ui-preview") {
            self.prefs.sysproxy_enabled = !self.prefs.sysproxy_enabled;
            return;
        }
        let turning_on = !self.prefs.sysproxy_enabled;
        if self.sysproxy_busy
            || self.tun_busy
            || (turning_on && (!self.capabilities.can_control_sysproxy || self.backend.is_none()))
        {
            return;
        }
        let enabled = !self.prefs.sysproxy_enabled;
        let proxy = rclash_backend::CrashSafeSystemProxy::new(
            self.paths.clone(),
            std::sync::Arc::new(rclash_backend::OsSystemProxyDriver),
        );
        let port = if self.config.mixed_port > 0 {
            self.config.mixed_port
        } else {
            self.prefs.managed_mixed_port
        };
        let bypass = self.prefs.sysproxy_bypass.clone();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.sysproxy_busy = true;
        self.runtime_handle.spawn_blocking(move || {
            let result = if enabled {
                proxy.set_system_proxy("127.0.0.1", port, &bypass)
            } else {
                proxy.clear_system_proxy()
            };
            emit(
                &tx,
                &waker,
                Event::SysProxy {
                    enabled,
                    error: result.err().map(|err| err.to_string()),
                    silent: false,
                },
            );
        });
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    pub fn toggle_system_proxy(&mut self) {
        self.last_error = Some("System proxy is desktop-only.".into());
    }

    pub fn toggle_tun(&mut self) {
        #[cfg(target_os = "android")]
        {
            if self.backend.is_some() {
                self.stop_managed();
            } else {
                self.start_managed();
            }
        }
        #[cfg(not(target_os = "android"))]
        self.toggle_tun_desktop_body();
    }

    #[cfg(not(target_os = "android"))]
    fn toggle_tun_desktop_body(&mut self) {
        if self.tun_busy || self.sysproxy_busy {
            return;
        }
        if std::env::args().any(|a| a == "--ui-preview") {
            self.prefs.tun_enabled = !self.prefs.tun_enabled;
            return;
        }
        let enabled = !self.prefs.tun_enabled;
        self.prefs.tun_enabled = enabled;
        if enabled {
            // Allow switching into TUN to bring up local managed mode if currently disconnected.
            self.prefs.managed_mode_enabled = true;
        }
        self.save_prefs();
        self.notice = Some(if enabled {
            "正在开启 TUN 虚拟网卡（若系统服务未安装或版本过旧，将弹出一次管理员授权自动安装）…"
                .into()
        } else {
            "正在关闭 TUN 虚拟网卡并切换回系统代理模式…".into()
        });

        if matches!(self.health, Health::ManagedStarting) {
            self.notice = Some("内核正在启动中，已记录 TUN 偏好，完成后生效".into());
            return;
        }
        if matches!(self.health, Health::ManagedStopping) {
            self.last_error = Some("内核正在停止中，请稍候一秒再切换 TUN".into());
            return;
        }
        // Clean managed restart: start_managed_inner runs ensure_service_ready_preflight when TUN is on,
        // which installs/upgrades the service via a single UAC prompt before launching the elevated core.
        self.tun_busy = true;
        self.start_managed_inner(false);
        self.tun_busy = false;
    }
    #[cfg(target_os = "windows")]
    fn cleanup_dead_sysproxy(&mut self) {
        if self.prefs.fail_closed
            && self
                .core_restart_task
                .as_ref()
                .is_some_and(|t| !t.is_finished())
        {
            return;
        }
        let proxy = rclash_backend::CrashSafeSystemProxy::new(
            self.paths.clone(),
            std::sync::Arc::new(rclash_backend::OsSystemProxyDriver),
        );
        if proxy.clear_if_stale_loopback(self.prefs.managed_mixed_port) {
            self.prefs.sysproxy_enabled = false;
            self.save_prefs();
        }
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn refresh_service_status(&mut self) {
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            let ready = rclash_backend::service_readiness().await
                == rclash_backend::ServiceReadiness::Ready;
            emit(&tx, &waker, Event::ServiceStatus { running: ready });
        });
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn install_service(&mut self) {
        if self.service_busy {
            return;
        }
        let Some(service_bin) = std::env::current_exe().ok().and_then(|exe| {
            exe.parent().map(|dir| {
                dir.join(if cfg!(windows) {
                    "rclash_service.exe"
                } else {
                    "rclash_service"
                })
            })
        }) else {
            self.last_error = Some("Cannot locate rclash_service binary".into());
            return;
        };
        if !service_bin.is_file() {
            self.last_error = Some(format!(
                "Service binary not found: {}",
                service_bin.display()
            ));
            return;
        }
        let core_bin = rclash_backend::resolve_core_binary_for_engine(
            &self.paths,
            self.prefs.core_engine,
            self.prefs.core_channel,
            self.prefs.custom_core_path.as_deref(),
        )
        .map(|resolved| resolved.path);
        let args = rclash_backend::service_install_command_for_engine(
            &service_bin,
            self.prefs.core_engine,
            core_bin.as_deref(),
        );
        self.service_busy = true;
        self.notice = Some("Installing TUN service...".into());
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            let error = tokio::task::spawn_blocking(move || {
                crate::platform::run_elevated_command(&args).err()
            })
            .await
            .unwrap_or_else(|err| Some(err.to_string()));
            let running = rclash_backend::DualTrackTunManager::default()
                .detect_available_track()
                .await
                .service_reachable;
            emit(&tx, &waker, Event::ServiceAction { error, running });
        });
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn uninstall_service(&mut self) {
        if self.service_busy {
            return;
        }
        let args = rclash_backend::service_uninstall_command();
        self.service_busy = true;
        self.notice = Some("Removing TUN service...".into());
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            let error = tokio::task::spawn_blocking(move || {
                crate::platform::run_elevated_command(&args).err()
            })
            .await
            .unwrap_or_else(|err| Some(err.to_string()));
            let running = rclash_backend::DualTrackTunManager::default()
                .detect_available_track()
                .await
                .service_reachable;
            emit(&tx, &waker, Event::ServiceAction { error, running });
        });
    }

    pub fn save_prefs_with_notice(&mut self, message: &str) {
        self.save_prefs();
        self.notice = Some(message.to_owned());
    }

    pub fn shutdown(&mut self) {
        self.generation += 1;
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if let Some(task) = self.core_restart_task.take() {
            task.abort();
        }
        self.stop_telemetry();
        self.save_prefs();
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if let Some(managed) = self.managed.take() {
            let _ = self.runtime_handle.block_on(async move {
                tokio::time::timeout(Duration::from_secs(6), managed.stop_managed()).await
            });
        }
    }
}

#[cfg(target_os = "android")]
pub fn init_android_bridge(
    tx: async_channel::Sender<Event>,
    waker: std::sync::Arc<Mutex<Option<Waker>>>,
    app_data: std::path::PathBuf,
) {
    crate::android_vpn::set_bridge(tx, waker, app_data);
}

impl Client {
    /// Spawns a lightweight 10s tick task. When idle/lightweight/disconnected the tick
    /// handler exits without doing any network I/O.
    fn spawn_watchdog(&mut self, generation: u64) {
        if std::env::args().any(|a| a == "--ui-preview") {
            return;
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            let tx_watch = self.tx.clone();
            let waker_watch = self.waker.clone();
            self.sysproxy_watch = rclash_backend::sysproxy_watch::spawn(move || {
                emit(&tx_watch, &waker_watch, Event::SysproxyRegistryChanged);
            });
        }
        if let Some(task) = self.watchdog_task.take() {
            task.abort();
        }
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.watchdog_task = Some(self.runtime_handle.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(10));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                emit(&tx, &waker, Event::WatchdogTick { generation });
            }
        }));
    }
    fn handle_watchdog_tick(&mut self, generation: u64) {
        if generation != self.generation {
            return;
        }
        let now = Instant::now();
        let gap = now.duration_since(self.watchdog_last_tick);
        self.watchdog_last_tick = now;
        self.check_auto_subscription_update();
        if self.lightweight || self.screen_sleep || self.health != Health::Connected {
            return;
        }
        if self.tun_busy || self.sysproxy_busy || self.interface_busy {
            return;
        }
        // On resume after sleep (>25s tick gap), only refresh status — never reload core blindly.
        if gap > Duration::from_secs(25) {
            self.refresh_exit_ip();
            self.probe_service_statuses(None);
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if gap > Duration::from_secs(25) {
            self.refresh_service_status();
        }

        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            self.spawn_controller_ping(generation);
            self.check_iface_change(generation);
            self.repair_sysproxy_drift(now);
            if self.sysproxy_dirty_now {
                self.sysproxy_dirty_now = false;
                self.sysproxy_repair_last = None;
                self.repair_sysproxy_drift(now);
            }
        }
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn spawn_controller_ping(&mut self, generation: u64) {
        if self.controller_probe_busy {
            return;
        }
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.controller_probe_busy = true;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            let res = tokio::time::timeout(Duration::from_secs(5), backend.get_version()).await;
            emit(
                &tx,
                &waker,
                Event::ControllerPing {
                    generation,
                    ok: matches!(res, Ok(Ok(_))),
                },
            );
        });
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn repair_sysproxy_drift(&mut self, now: Instant) {
        let due = self
            .sysproxy_repair_last
            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(60));
        if !due {
            return;
        }
        self.sysproxy_repair_last = Some(now);
        if !self.prefs.managed_mode_enabled {
            if self.prefs.sysproxy_enabled {
                self.prefs.sysproxy_enabled = false;
                self.save_prefs();
            }
            let paths = self.paths.clone();
            self.runtime_handle.spawn_blocking(move || {
                let proxy = rclash_backend::CrashSafeSystemProxy::new(
                    paths,
                    std::sync::Arc::new(rclash_backend::OsSystemProxyDriver),
                );
                if proxy.is_dirty() {
                    let _ = proxy.clear_system_proxy();
                }
            });
            return;
        }
        let port = if self.config.mixed_port > 0 {
            self.config.mixed_port
        } else {
            self.prefs.managed_mixed_port
        };
        let paths = self.paths.clone();
        let enabled_pref = self.prefs.sysproxy_enabled;
        let bypass = self.prefs.sysproxy_bypass.clone();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn_blocking(move || {
            let proxy = rclash_backend::CrashSafeSystemProxy::new(
                paths,
                std::sync::Arc::new(rclash_backend::OsSystemProxyDriver),
            );
            let ours_at_right_port = matches!(
                proxy.assess_ownership(),
                rclash_backend::ProxyOwnership::Ours { port: op, .. } if op == port
            );
            match (proxy.assess_ownership(), ours_at_right_port) {
                (rclash_backend::ProxyOwnership::Ours { .. }, true) => {
                    // Already ours and matching active port: never rewrite registry.
                    let _ = (&bypass, port);
                }
                (rclash_backend::ProxyOwnership::Ours { .. }, false) => {
                    // Still owned by us (loopback), but port drifted from active core port -> update.
                    if enabled_pref {
                        let _ = proxy.set_system_proxy("127.0.0.1", port, &bypass);
                    }
                }
                (rclash_backend::ProxyOwnership::Unmanaged, _) => {
                    if enabled_pref {
                        let cur = proxy.current_server().ok().flatten();
                        let other_live = cur.as_ref().is_some_and(|(h, p)| {
                            *p != port || !(h == "127.0.0.1" || h == "localhost")
                        });
                        if !other_live {
                            let _ = proxy.set_system_proxy("127.0.0.1", port, &bypass);
                        }
                    }
                }
                (rclash_backend::ProxyOwnership::External { .. }, _) => {
                    // Another proxy client or a manual user edit owns the OS proxy now:
                    // drop our claim silently instead of fighting to overwrite it.
                    proxy.drop_ownership_files();
                    emit(
                        &tx,
                        &waker,
                        Event::SysProxy {
                            enabled: false,
                            error: None,
                            silent: true,
                        },
                    );
                }
            }
        });
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn check_iface_change(&mut self, generation: u64) {
        // Auto mode only: strictly locked out when the user manually picked an interface.
        let is_manual = self
            .prefs
            .outbound_interface
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if is_manual || !self.prefs.managed_mode_enabled {
            return;
        }
        let Some(best) = rclash_backend::best_egress_interface_name() else {
            return;
        };
        let current = self
            .applied_interface
            .clone()
            .unwrap_or_else(|| best.clone());
        if current == best {
            return;
        }
        if self
            .watchdog_cooldown_until
            .is_some_and(|until| Instant::now() < until)
        {
            return;
        }
        self.watchdog_cooldown_until = Some(Instant::now() + Duration::from_secs(180));
        self.interface_busy = true;
        self.spawn_interface_reload(generation, Some(best), true, false);
    }
}

impl Client {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn spawn_interface_reload(
        &self,
        generation: u64,
        iface: Option<String>,
        auto_mode: bool,
        with_test: bool,
    ) {
        let Some(managed) = self.managed.clone() else {
            let tx = self.tx.clone();
            let waker = self.waker.clone();
            emit(
                &tx,
                &waker,
                Event::InterfaceApplied {
                    ok: true,
                    message: if auto_mode {
                        "已设为自动选择出口网卡（启动内核后自动绑定最佳物理网卡）".into()
                    } else {
                        format!(
                            "已保存出口网卡：{}（启动内核后生效）",
                            iface.as_deref().unwrap_or("")
                        )
                    },
                },
            );
            return;
        };
        let base_yaml_path = self.paths.runtime_config_file();
        let old_bound = self.applied_interface.clone();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let proxy_addr = self.local_proxy_addr();
        let test_url = self.prefs.delay_test_url.clone();
        let timeout_ms = self.prefs.delay_test_timeout_ms.clamp(1500, 8000);
        let _ = generation;

        self.runtime_handle.spawn(async move {
            let target_iface = if auto_mode {
                rclash_backend::best_egress_interface_name()
            } else {
                iface.clone()
            };
            let label = target_iface
                .clone()
                .unwrap_or_else(|| "系统默认路由".into());

            // Base on the actual live runtime config on disk so external-controller / secret /
            // current routing mode and provider chains are never disturbed.
            let base_raw = match std::fs::read_to_string(&base_yaml_path) {
                Ok(raw) => raw,
                Err(e) => {
                    emit(
                        &tx,
                        &waker,
                        Event::InterfaceApplied {
                            ok: false,
                            message: format!("读取当前运行配置失败：{e}"),
                        },
                    );
                    return;
                }
            };
            let yaml = match rclash_backend::rewrite_interface_in_yaml(
                &base_raw,
                target_iface.as_deref(),
                Some(managed.client().endpoint()),
            ) {
                Ok(s) => s,
                Err(e) => {
                    emit(
                        &tx,
                        &waker,
                        Event::InterfaceApplied {
                            ok: false,
                            message: format!("生成网卡配置失败：{e}"),
                        },
                    );
                    return;
                }
            };
            if let Err(err) = managed.reload_runtime(&yaml).await {
                emit(
                    &tx,
                    &waker,
                    Event::InterfaceApplied {
                        ok: false,
                        message: format!("应用网卡配置失败：{err}"),
                    },
                );
                return;
            }

            if auto_mode {
                let msg = match &old_bound {
                    Some(old) if old != &label => format!("出口网卡已自动切换：{old} → {label}"),
                    _ => format!("已确认出口网卡：{label}"),
                };
                if with_test {
                    emit(
                        &tx,
                        &waker,
                        Event::LinkTestFinished {
                            ok: true,
                            message: msg,
                        },
                    );
                } else {
                    emit(
                        &tx,
                        &waker,
                        Event::InterfaceApplied {
                            ok: true,
                            message: msg,
                        },
                    );
                }
            } else if with_test {
                tokio::time::sleep(Duration::from_millis(800)).await;
                let mut probe_ok = true;
                let mut detail = format!("已绑定 {label}");
                match &proxy_addr {
                    Some(addr) => {
                        match rclash_backend::probe_url_via_proxy(&test_url, addr, timeout_ms).await
                        {
                            rclash_backend::ProxyProbeOutcome::Ok(ms) => {
                                detail = format!("已绑定 {label}，链路测试通过（{ms} ms）");
                            }
                            _ => {
                                probe_ok = false;
                                detail = format!(
                                    "已绑定 {label}，但链路探测超时——这张网卡可能无法访问互联网。"
                                );
                            }
                        }
                    }
                    None => {
                        probe_ok = false;
                        detail = format!("已绑定 {label}，但内核未在本地端口监听，链路未验证。");
                    }
                }
                if probe_ok {
                    emit(
                        &tx,
                        &waker,
                        Event::InterfaceApplied {
                            ok: true,
                            message: detail,
                        },
                    );
                } else {
                    emit(
                        &tx,
                        &waker,
                        Event::LinkTestFinished {
                            ok: false,
                            message: detail,
                        },
                    );
                }
            } else {
                emit(
                    &tx,
                    &waker,
                    Event::InterfaceApplied {
                        ok: true,
                        message: format!("已绑定出口网卡：{label}"),
                    },
                );
            }
        });
    }

    pub fn apply_outbound_interface(&mut self, selected: Option<String>, test_after: bool) {
        let normalized = selected
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        self.prefs.outbound_interface = normalized.clone();
        self.save_prefs();

        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            let _ = test_after;
            self.notice = Some(if let Some(ref name) = normalized {
                format!("已保存出口网卡偏好 {name}；移动端由系统 VPN 保护出站，不绑定具体网卡")
            } else {
                "已设为自动选择（由系统 VPN 保护出站）".into()
            });
        }

        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            if self.interface_busy
                || matches!(
                    self.health,
                    Health::ManagedStarting | Health::ManagedStopping
                )
            {
                self.notice = Some("出口网卡设置已保存，将在内核就绪后生效".into());
                return;
            }
            self.interface_busy = true;
            let auto_mode = normalized.is_none();
            let generation = self.generation;
            self.spawn_interface_reload(generation, normalized, auto_mode, test_after);
        }
    }

    pub fn applied_iface_display(&self) -> Option<String> {
        self.applied_interface.clone()
    }

    pub fn test_link_now(&mut self) {
        let Some(addr) = self.local_proxy_addr() else {
            self.notice = Some("代理未在本地端口连接，无法测试链路".into());
            return;
        };
        let url = self.prefs.delay_test_url.clone();
        let timeout_ms = self.prefs.delay_test_timeout_ms.clamp(1500, 10000);
        self.interface_busy = true;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            match rclash_backend::probe_url_via_proxy(&url, &addr, timeout_ms).await {
                rclash_backend::ProxyProbeOutcome::Ok(ms) => {
                    emit(
                        &tx,
                        &waker,
                        Event::LinkTestFinished {
                            ok: true,
                            message: format!("当前链路正常，延迟 {ms} ms"),
                        },
                    );
                }
                _ => {
                    emit(
                        &tx,
                        &waker,
                        Event::LinkTestFinished {
                            ok: false,
                            message: "链路探测超时：当前节点响应过慢或不可达，建议切换节点".into(),
                        },
                    );
                }
            }
        });
    }
}

fn current_bound_interface(prefs: &Preferences) -> Option<String> {
    prefs
        .outbound_interface
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(rclash_backend::best_egress_interface_name)
}

#[cfg(target_os = "android")]
fn inject_tailscale_into_yaml(
    raw: Result<String, String>,
    ts: &rclash_core::config::TailscalePreferences,
) -> Result<String, String> {
    let yaml = raw?;
    if !ts.enable {
        return Ok(yaml);
    }
    let mut doc: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(&yaml).map_err(|e| e.to_string())?;
    let Some(map) = doc.as_mapping_mut() else {
        return Ok(yaml.to_owned());
    };
    use serde_yaml_ng::{Mapping, Value};
    let mut ts_map = Mapping::new();
    let ins = |m: &mut Mapping, k: &str, v: Value| {
        m.insert(Value::String(k.into()), v);
    };
    ins(&mut ts_map, "enable", Value::Bool(true));
    for (k, v) in [
        ("hostname", &ts.hostname),
        ("auth-key", &ts.auth_key),
        ("control-url", &ts.control_url),
        ("exit-node", &ts.exit_node),
        ("dialer-proxy", &ts.dialer_proxy),
    ] {
        if !v.trim().is_empty() {
            ins(&mut ts_map, k, Value::String(v.trim().into()));
        }
    }
    ins(&mut ts_map, "ephemeral", Value::Bool(ts.ephemeral));
    ins(&mut ts_map, "accept-routes", Value::Bool(ts.accept_routes));
    ins(
        &mut ts_map,
        "exit-node-allow-lan-access",
        Value::Bool(ts.exit_node_allow_lan_access),
    );
    let seq = |ports: &[u16]| {
        Value::Sequence(
            ports
                .iter()
                .map(|p| Value::Number(u64::from(*p).into()))
                .collect(),
        )
    };
    let mut inb = Mapping::new();
    ins(&mut inb, "tcp", seq(&ts.inbound_tcp));
    ins(&mut inb, "udp", seq(&ts.inbound_udp));
    ins(&mut ts_map, "inbound", Value::Mapping(inb));
    let mut mesh = Mapping::new();
    ins(&mut mesh, "tailscale", Value::Mapping(ts_map));
    ins(map, "mesh", Value::Mapping(mesh));
    serde_yaml_ng::to_string(&doc).map_err(|e| e.to_string())
}

/// Returns (group, node) pairs that should be restored from saved selections.
/// Only touches `Selector` groups, verifies the node is still offered by the group,
/// and skips groups the user already changed manually in this connection.
pub fn plan_saved_selections(
    proxies: &rclash_core::models::ProxiesSnapshot,
    saved: &std::collections::BTreeMap<String, String>,
    manually_touched: &std::collections::BTreeSet<String>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (gname, nname) in saved {
        if manually_touched.contains(gname.as_str()) {
            continue;
        }
        let Some(group) = proxies.groups.iter().find(|g| g.name == *gname) else {
            continue;
        };
        if !group.is_selector() {
            continue;
        }
        if group.now == *nname {
            continue;
        }
        if !group.all.iter().any(|c| c == nname) {
            continue;
        }
        out.push((gname.clone(), nname.clone()));
    }
    out
}

#[cfg(test)]
mod saved_selection_tests {
    use super::*;

    #[test]
    fn restores_only_valid_untouched_selector_groups() {
        let mut proxies = rclash_core::models::ProxiesSnapshot::default();
        proxies.groups.push(rclash_core::models::ProxyGroup {
            name: "G1".into(),
            group_type: "Selector".into(),
            now: "A".into(),
            all: vec!["A".into(), "B".into()],
            ..Default::default()
        });
        proxies.groups.push(rclash_core::models::ProxyGroup {
            name: "Auto".into(),
            group_type: "URLTest".into(),
            now: "A".into(),
            all: vec!["A".into(), "B".into()],
            ..Default::default()
        });
        let mut saved = std::collections::BTreeMap::new();
        saved.insert("G1".to_string(), "B".to_string());
        saved.insert("Auto".to_string(), "B".to_string());
        saved.insert("Gone".to_string(), "C".to_string());

        let touched = std::collections::BTreeSet::new();
        let plan = plan_saved_selections(&proxies, &saved, &touched);
        assert_eq!(plan, vec![("G1".to_string(), "B".to_string())]);

        // Already matching -> no-op
        let mut saved_match = saved.clone();
        saved_match.insert("G1".into(), "A".into());
        assert!(plan_saved_selections(&proxies, &saved_match, &touched).is_empty());

        // Manual touch prevents override
        let mut t2 = std::collections::BTreeSet::new();
        t2.insert("G1".to_string());
        assert!(plan_saved_selections(&proxies, &saved, &t2).is_empty());
    }
}

#[cfg(test)]
mod coalescer_tests {
    use super::*;

    #[test]
    fn coalescer_keeps_only_latest_snapshot_and_bounds_memory() {
        let c = SnapshotCoalescer::default();
        for i in 0..10_000u32 {
            let snap = ConnectionSnapshot {
                upload_total: i as u64,
                download_total: i as u64,
                connections: Vec::new(),
            };
            let notify = c.push_connections(1, snap);
            if i == 0 {
                assert!(notify, "first push should notify UI");
            } else {
                assert!(
                    !notify,
                    "subsequent pushes before drain should NOT spam queue"
                );
            }
        }
        let (gen, latest) = c.take_connections().expect("one pending snapshot");
        assert_eq!(gen, 1);
        assert_eq!(latest.upload_total, 9_999);
        assert!(c.take_connections().is_none());
        // Next push notifies again
        assert!(c.push_connections(1, ConnectionSnapshot::default()));
    }
}

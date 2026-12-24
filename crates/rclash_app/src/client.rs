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
    ConnectionKey, ConnectionRow, ConnectionSnapshot, ConnectionStatusFilter, CoreConfig,
    CoreConfigPatch, CoreEndpoint, CoreVersion, LogEntry, LogLevel, MemorySample, ProxiesSnapshot,
    ProxyProvider, RoutingMode, RuleProvider, TrafficSample,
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

pub const TRAFFIC_HISTORY: usize = 90;
pub const MAX_LOGS: usize = 2000;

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
    Prefs(Box<Preferences>),
    #[cfg(target_os = "android")]
    AndroidCoreReady {
        base_url: String,
        secret: String,
    },
    #[cfg(target_os = "android")]
    AndroidCoreStopped,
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

pub struct Client {
    pub runtime_handle: tokio::runtime::Handle,
    _runtime: Arc<Runtime>,
    tx: Sender<Event>,
    pub rx: Receiver<Event>,
    pub waker: Option<Waker>,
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
    pub connection_rows: Vec<Arc<ConnectionRow>>,
    pub logs: VecDeque<LogEntry>,
    pub traffic: VecDeque<(u64, u64)>,
    pub latest_traffic: TrafficSample,
    pub latest_memory: MemorySample,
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
    pub tun_busy: bool,
    pub service_running: bool,
    pub service_busy: bool,
    pub started_at: Instant,
    pub total_up: u64,
    pub total_down: u64,
    pub lightweight: bool,
    telemetry_task: Option<tokio::task::JoinHandle<()>>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    exit_task: Option<tokio::task::JoinHandle<()>>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    core_restart_task: Option<tokio::task::JoinHandle<()>>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    core_restart_attempts: u32,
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
        let store = ProfileStore::new(paths.clone());
        let index = rclash_backend::profile_sync::open_library(&store)
            .or_else(|_| store.try_load_index())
            .unwrap_or_default();
        let selected = index.active_profile_or_first().map(|p| p.id.clone());
        let mut config = CoreConfig::default();
        config.mode = prefs.routing_mode;
        config.mixed_port = prefs.managed_mixed_port;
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
            connection_rows: Vec::new(),
            logs: VecDeque::new(),
            traffic: VecDeque::new(),
            latest_traffic: TrafficSample::default(),
            latest_memory: MemorySample::default(),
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
            tun_busy: false,
            service_running: false,
            service_busy: false,
            started_at: Instant::now(),
            total_up: 0,
            total_down: 0,
            lightweight: false,
            telemetry_task: None,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            exit_task: None,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            core_restart_task: None,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            core_restart_attempts: 0,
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

    pub fn save_prefs(&self) {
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
            return self.waker_shared.clone();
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

    pub fn startup(&mut self) {
        if self.start_requested {
            return;
        }
        self.start_requested = true;
        if self.silent_autostart {
            // Autostart keeps running in the tray without showing the window.
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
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
                    backend,
                    #[cfg(not(any(target_os = "android", target_os = "ios")))]
                    managed: None,
                    error,
                },
            );
        });
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn start_managed(&mut self) {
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
        self.core_restart_task.take().map(|t| t.abort());
        self.core_restart_attempts = 0;
        let generation = self.generation;
        let previous_managed = self.managed.take();
        self.health = Health::ManagedStarting;
        self.health_error = None;
        self.last_error = None;
        self.capabilities = BackendCapabilities::managed();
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
                Ok(managed) => {
                    let backend = Arc::clone(&managed) as Arc<dyn CoreBackend>;
                    emit(
                        &tx,
                        &waker,
                        Event::Connect {
                            generation,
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
        let Some(profile) = self.profile_index.active_profile_or_first().cloned() else {
            self.last_error = Some("请先添加订阅或本地配置，再启动本地 VPN。".into());
            return;
        };
        let store = ProfileStore::new(self.paths.clone());
        let yaml = match store.read_profile_yaml(&profile) {
            Ok(yaml) => yaml,
            Err(err) => {
                self.last_error = Some(format!("读取配置失败: {err}"));
                return;
            }
        };
        self.health = Health::ManagedStarting;
        self.health_error = None;
        self.last_error = None;
        self.notice = Some("正在请求系统 VPN 权限并启动本地内核...".into());
        let log_level = match self.prefs.managed_log_level {
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warning => "warning",
            LogLevel::Error => "error",
            LogLevel::Silent => "silent",
        };
        crate::android_vpn::request_vpn_start(yaml, 9000, log_level);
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
        self.generation += 1;
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            if let Some(task) = self.core_restart_task.take() {
                task.abort();
            }
            self.core_restart_attempts = 0;
        }
        self.stop_telemetry();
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
        self.capabilities = backend.capabilities();
        self.backend = Some(backend.clone());
        self.health = Health::Connected;
        self.health_error = None;
        self.connections.clear();
        self.connection_rows.clear();
        self.logs.clear();
        self.traffic.clear();
        self.total_up = 0;
        self.total_down = 0;
        self.exit_ip = None;
        self.exit_ip_failed = false;
        self.service_probes = ServiceProbeEntry::defaults();
        self.spawn_snapshot(generation, backend.clone());
        self.spawn_telemetry(generation, backend);
        self.watch_exit(generation);
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if self.prefs.sysproxy_enabled {
            let paths = self.paths.clone();
            let port = self.prefs.managed_mixed_port;
            let bypass = self.prefs.sysproxy_bypass.clone();
            self.runtime_handle.spawn_blocking(move || {
                let proxy = rclash_backend::CrashSafeSystemProxy::new(
                    paths,
                    std::sync::Arc::new(rclash_backend::OsSystemProxyDriver),
                );
                let _ = proxy.set_system_proxy("127.0.0.1", port, &bypass);
            });
        }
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
        const MAX_ATTEMPTS: u32 = 4;
        if self.core_restart_attempts >= MAX_ATTEMPTS {
            self.health_error = Some("内核多次意外退出，已停止自动重启，请检查日志或网络。".into());
            return;
        }
        let attempt = self.core_restart_attempts;
        self.core_restart_attempts += 1;
        let delay = Duration::from_millis(500 << attempt.min(3));
        let paths = self.paths.clone();
        let was_sysproxy_enabled = self.prefs.sysproxy_enabled;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.core_restart_task = Some(self.runtime_handle.spawn(async move {
            tokio::time::sleep(delay).await;
            if was_sysproxy_enabled {
                let proxy = rclash_backend::CrashSafeSystemProxy::new(
                    paths,
                    std::sync::Arc::new(rclash_backend::OsSystemProxyDriver),
                );
                let _ = proxy.clear_system_proxy();
            }
            emit(&tx, &waker, Event::RestartCoreAfterExit);
        }));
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
    }

    fn spawn_telemetry(&mut self, generation: u64, backend: Arc<dyn CoreBackend>) {
        self.stop_telemetry();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let initial_log_level = self.prefs.managed_log_level;
        self.telemetry_task = Some(self.runtime_handle.spawn(async move {
            let mut traffic = backend.subscribe_traffic().fuse();
            let mut memory = backend.subscribe_memory().fuse();
            let mut connections = backend.subscribe_connections().fuse();
            let mut logs = backend.subscribe_logs(initial_log_level).fuse();
            let mut proxy_updates = backend.subscribe_proxy_updates().fuse();
            let (mut to, mut mo, mut co, mut lo, mut po) = (true, true, true, true, true);
            loop {
                if !to && !mo && !co && !lo && !po {
                    break;
                }
                tokio::select! {
                    item = proxy_updates.next(), if po => match item {
                        Some(()) => {
                            // Fetch on a separate task so a slow RPC cannot stall the other
                            // telemetry streams (which would let their unbounded queues grow).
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
                        Some(Ok(sample)) => emit(&tx, &waker, Event::Memory { generation, sample }),
                        Some(Err(_)) => {}
                        None => mo = false,
                    },
                    item = connections.next(), if co => match item {
                        Some(Ok(snapshot)) => emit(&tx, &waker, Event::Connections { generation, snapshot }),
                        Some(Err(_)) => {}
                        None => co = false,
                    },
                    item = logs.next(), if lo => match item {
                        Some(Ok(entry)) => emit(&tx, &waker, Event::Log { generation, entry }),
                        Some(Err(_)) => {}
                        None => lo = false,
                    },
                }
            }
        }));
    }

    pub fn enter_lightweight(&mut self) {
        if self.lightweight {
            return;
        }
        self.lightweight = true;
        self.stop_telemetry();
        self.connections.clear();
        self.connection_rows.clear();
        self.connection_rows.shrink_to_fit();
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
        while self.rx.try_recv().is_ok() {}
        if let Some(backend) = self.backend.clone() {
            let generation = self.generation;
            self.spawn_snapshot(generation, backend.clone());
            self.spawn_telemetry(generation, backend);
            self.refresh_exit_ip();
            self.probe_service_statuses(None);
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
                    self.connection_rows.clear();
                    self.logs.clear();
                    self.traffic.clear();
                    self.latest_traffic = TrafficSample::default();
                    self.latest_memory = MemorySample::default();
                    self.prefs.managed_mode_enabled = false;
                    self.prefs.tun_enabled = false;
                    self.save_prefs();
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
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                Event::RestartCoreAfterExit => {
                    if matches!(self.health, Health::Error) {
                        self.start_managed();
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
                            self.notice = Some(if running {
                                "TUN service installed".into()
                            } else {
                                "TUN service removed".into()
                            });
                        }
                    }
                }
                Event::SysProxy { enabled, error } => {
                    self.sysproxy_busy = false;
                    match error {
                        Some(err) => self.last_error = Some(err),
                        None => {
                            self.prefs.sysproxy_enabled = enabled;
                            self.save_prefs();
                            self.last_error = None;
                            self.notice = Some(if enabled {
                                "System proxy enabled".into()
                            } else {
                                "System proxy disabled".into()
                            });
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
                    backend,
                    #[cfg(not(any(target_os = "android", target_os = "ios")))]
                    managed,
                    error,
                } => {
                    if error.is_some() {
                        if generation == self.generation {
                            self.health = Health::Error;
                            self.health_error = error.clone();
                            self.last_error = error;
                            if self.prefs.tun_enabled {
                                self.prefs.tun_enabled = false;
                                self.save_prefs();
                            }
                        }
                        continue;
                    }
                    if let Some(backend) = backend {
                        #[cfg(not(any(target_os = "android", target_os = "ios")))]
                        if let Some(managed) = managed {
                            self.managed = Some(managed);
                        }
                        self.attach_backend(generation, backend);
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
                        self.recompute_connections();
                    }
                }
                Event::Log { generation, entry } => {
                    if generation == self.generation && !self.logs_paused {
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
        }
    }

    fn apply_snapshot(&mut self, data: SnapshotData) {
        if let Some(version) = data.version {
            self.version = Some(version);
        }
        if let Some(config) = data.config {
            self.config = config;
            self.prefs.routing_mode = self.config.mode;
        }
        if let Some(proxies) = data.proxies {
            self.proxies = proxies;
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

    pub fn recompute_connections(&mut self) {
        let rows = self
            .connections
            .filter_and_sort(self.conn_status, &self.conn_search, &[]);
        self.connection_rows = rows;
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

    pub fn select_proxy(&mut self, group: String, node: String) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.prefs
            .selected_proxies
            .insert(group.clone(), node.clone());
        self.save_prefs();
        // Optimistic local echo; the snapshot refresh confirms it.
        if let Some(entry) = self.proxies.groups.iter_mut().find(|g| g.name == group) {
            entry.now = node.clone();
        }
        self.run_action(true, async move {
            backend.select_proxy(group, node).await?;
            Ok(None)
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
    }

    pub fn set_core_log_level(&mut self, level: LogLevel) {
        self.prefs.managed_log_level = level;
        self.config.log_level = level;
        self.save_prefs();
        self.logs_level = if level == LogLevel::Silent {
            LogLevel::Info
        } else {
            level
        };
        if let Some(backend) = &self.backend {
            backend.set_log_stream_paused(level == LogLevel::Silent || self.logs_paused);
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
        self.notice = Some("Profile activated".into());
        self.last_error = None;
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if self.managed.is_some() || (self.prefs.managed_mode_enabled && self.backend.is_some()) {
            self.start_managed();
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
        let request = SubscriptionRequest::add(name, &url, &self.prefs);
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
        let Some(request) = SubscriptionRequest::refresh(&self.profile_index, id, &self.prefs)
        else {
            self.last_error = Some("Profile is not a subscription".into());
            return;
        };
        let store = ProfileStore::new(self.paths.clone());
        let secrets = self.secrets.clone();
        let index = self.profile_index.clone();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.notice = Some("Refreshing subscription...".into());
        self.runtime_handle.spawn(async move {
            let result = async {
                let download = request.download(Some(secrets)).await?;
                let mut index = index;
                download.publish(&store, &mut index)?;
                Ok::<_, rclash_core::CoreError>(index)
            }
            .await;
            let event = match result {
                Ok(index) => Event::Profiles {
                    index: Ok(index),
                    message: Some("Subscription refreshed".into()),
                },
                Err(err) => Event::Profiles {
                    index: Err(err.to_string()),
                    message: None,
                },
            };
            emit(&tx, &waker, event);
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
            }
            Err(err) => self.last_error = Some(err.to_string()),
        }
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
        self.runtime_handle.spawn(async move {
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
        if self.backend.is_some() && self.health == Health::Connected {
            let port = if self.config.mixed_port > 0 {
                self.config.mixed_port
            } else {
                self.prefs.managed_mixed_port
            };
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

    pub fn probe_service_statuses(&mut self, only: Option<&'static str>) {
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
        if self.sysproxy_busy
            || self.tun_busy
            || !self.capabilities.can_control_sysproxy
            || self.backend.is_none()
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
            return;
        }
        #[cfg(not(target_os = "android"))]
        self.toggle_tun_desktop_body();
    }

    #[cfg(not(target_os = "android"))]
    fn toggle_tun_desktop_body(&mut self) {
        if self.tun_busy
            || self.sysproxy_busy
            || !self.capabilities.can_control_tun
            || self.backend.is_none()
        {
            return;
        }
        let enabled = !self.prefs.tun_enabled;
        if enabled && !self.service_running {
            self.last_error = Some(
                "TUN service is not installed. Install it in Settings → TUN service first.".into(),
            );
            return;
        }
        self.prefs.tun_enabled = enabled;
        self.save_prefs();
        self.notice = Some(if enabled {
            "TUN enabled; restarting core...".into()
        } else {
            "TUN disabled; restarting core...".into()
        });
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            if matches!(self.health, Health::ManagedStarting) {
                self.prefs.tun_enabled = !enabled;
                self.save_prefs();
                self.last_error = Some("Core is still starting; try again once connected.".into());
                return;
            }
            if let Some(managed) = self.managed.take() {
                self.health = Health::ManagedStopping;
                self.generation += 1;
                self.backend = None;
                self.tun_busy = true;
                let tx = self.tx.clone();
                let waker = self.waker.clone();
                self.runtime_handle.spawn(async move {
                    managed::stop(&managed).await;
                    emit(&tx, &waker, Event::TunRestart { error: None });
                });
            } else {
                self.prefs.tun_enabled = !enabled;
                self.save_prefs();
                self.last_error =
                    Some("TUN requires the managed core. Start the managed core first.".into());
            }
        }
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn refresh_service_status(&mut self) {
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.runtime_handle.spawn(async move {
            let status = rclash_backend::DualTrackTunManager::default()
                .detect_available_track()
                .await;
            emit(
                &tx,
                &waker,
                Event::ServiceStatus {
                    running: status.service_reachable,
                },
            );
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

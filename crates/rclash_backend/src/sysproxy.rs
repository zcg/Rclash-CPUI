use rclash_core::config::{ensure_secure_dir, write_atomic_secure, AppPaths};
use rclash_core::CoreError;
use serde::{Deserialize, Serialize};
use std::fs;
use std::sync::Arc;

#[cfg(any(target_os = "windows", test))]
mod windows_bypass;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NicProxySnapshot {
    pub interface_name: String,
    pub http_enabled: bool,
    pub http_server: String,
    pub http_port: u16,
    pub https_enabled: bool,
    pub https_server: String,
    pub https_port: u16,
    pub socks_enabled: bool,
    pub socks_server: String,
    pub socks_port: u16,
    pub bypass_domains: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemProxyBackup {
    pub schema_version: u32,
    pub captured_at_secs: u64,
    pub interfaces: Vec<NicProxySnapshot>,
    #[serde(default)]
    pub raw_proxy_server: Option<String>,
    #[serde(default)]
    pub auto_config_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirtyLockRecord {
    pub pid: u32,
    pub host: String,
    pub port: u16,
    pub created_at_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryOutcome {
    Clean,
    RestoredFromCrash { interfaces_restored: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyOwnership {
    Ours { host: String, port: u16 },
    External { reason: &'static str },
    Unmanaged,
}

pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    h == "localhost" || h == "::1" || h == "127.0.0.1" || h.starts_with("127.")
}

pub fn decide_proxy_ownership(
    lock_owner: Option<(&str, u16)>,
    live_enabled: bool,
    live_server: Option<&str>,
    live_pac: Option<&str>,
) -> ProxyOwnership {
    let Some((owner_host, owner_port)) = lock_owner else {
        return ProxyOwnership::Unmanaged;
    };
    if !live_enabled {
        return ProxyOwnership::External { reason: "disabled externally" };
    }
    if live_pac.map(str::trim).is_some_and(|s| !s.is_empty()) {
        return ProxyOwnership::External { reason: "PAC script configured externally" };
    }
    let Some(server) = live_server.map(str::trim).filter(|s| !s.is_empty()) else {
        return ProxyOwnership::External { reason: "proxy server missing" };
    };
    let (cur_host, cur_port) = match server.rsplit_once(':') {
        Some((h, p)) => (
            h.trim().trim_start_matches('[').trim_end_matches(']'),
            p.trim().parse::<u16>().unwrap_or(0),
        ),
        None => (server, 0),
    };
    let same_host = cur_host.eq_ignore_ascii_case(owner_host)
        || (is_loopback_host(cur_host) && is_loopback_host(owner_host));
    if same_host && cur_port == owner_port {
        return ProxyOwnership::Ours { host: cur_host.to_string(), port: cur_port };
    }
    ProxyOwnership::External { reason: "proxy points to a different endpoint" }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxDesktopProxyKind {
    Gnome,
    Kde,
    TilingWmFallback,
}

/// Abstract OS-level proxy manipulation driver (mockable in tests).
pub trait SystemProxyDriver: Send + Sync {
    fn capture_snapshot(&self) -> Result<Vec<NicProxySnapshot>, CoreError>;
    fn apply_proxy(&self, host: &str, port: u16, bypass: &[String]) -> Result<(), CoreError>;
    fn restore_snapshot(&self, snapshot: &[NicProxySnapshot]) -> Result<(), CoreError>;
    fn is_enabled(&self) -> Result<bool, CoreError>;
    fn current_server(&self) -> Result<Option<(String, u16)>, CoreError> {
        Ok(None)
    }
    fn capture_raw_windows(&self) -> (Option<String>, Option<String>) {
        (None, None)
    }
    fn restore_raw_windows(&self, _raw_server: Option<&str>, _pac_url: Option<&str>) {}
    fn current_pac_url(&self) -> Option<String> {
        None
    }
    fn needs_shell_export_fallback(&self) -> bool {
        false
    }
}

/// Generates `export HTTP_PROXY=...` snippet for Linux tiling WMs without a proxy daemon.
pub fn shell_proxy_export_snippet(host: &str, port: u16, bypass: &[String]) -> String {
    let proxy_url = format!("http://{host}:{port}");
    let socks_url = format!("socks5://{host}:{port}");
    let no_proxy = if bypass.is_empty() {
        "localhost,127.0.0.1,::1".to_string()
    } else {
        bypass.join(",")
    };
    format!(
        "export HTTP_PROXY=\"{proxy_url}\" HTTPS_PROXY=\"{proxy_url}\" ALL_PROXY=\"{socks_url}\" NO_PROXY=\"{no_proxy}\""
    )
}

const PROXY_ENV_KEYS: [&str; 6] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyEnvSource {
    ProcessEnv,
    MacosLaunchctl,
}

impl ProxyEnvSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProcessEnv => "env",
            Self::MacosLaunchctl => "launchctl",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyEnvConflict {
    pub var_name: String,
    pub value: String,
    pub source: ProxyEnvSource,
    pub target_port: u16,
}

fn parse_loopback_proxy_port(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let authority = without_scheme.split('/').next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority)
        .trim();

    let (host, port_str) = if let Some(rest) = host_port.strip_prefix('[') {
        let (h, p) = rest.split_once("]:")?;
        (h, p)
    } else {
        host_port.rsplit_once(':')?
    };

    let is_loopback =
        host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost") || host == "::1";
    if !is_loopback {
        return None;
    }
    let port = port_str.trim().parse::<u16>().ok()?;
    (port > 0).then_some(port)
}

/// Filters `(var_name, value, source)` entries for loopback proxy vars that conflict with
/// `active_mixed_port` or TUN routing.
pub fn collect_proxy_env_conflicts<I>(
    entries: I,
    active_mixed_port: u16,
    tun_enabled: bool,
) -> Vec<ProxyEnvConflict>
where
    I: IntoIterator<Item = (String, String, ProxyEnvSource)>,
{
    if active_mixed_port == 0 && !tun_enabled {
        return Vec::new();
    }

    let mut conflicts = Vec::new();
    for (var_name, value, source) in entries {
        let Some(target_port) = parse_loopback_proxy_port(&value) else {
            continue;
        };
        let is_mismatch = if active_mixed_port > 0 {
            target_port != active_mixed_port
        } else {
            tun_enabled
        };
        if is_mismatch {
            conflicts.push(ProxyEnvConflict {
                var_name,
                value: value.trim().to_string(),
                source,
                target_port,
            });
        }
    }
    conflicts
}

/// Inspects process environment variables and (on macOS) `launchctl getenv` for stale or
/// mismatched loopback proxy variables that can cause CLI tools to bypass TUN / System Proxy.
pub fn detect_proxy_env_conflicts(
    active_mixed_port: u16,
    tun_enabled: bool,
) -> Vec<ProxyEnvConflict> {
    if active_mixed_port == 0 && !tun_enabled {
        return Vec::new();
    }

    let mut entries = Vec::new();
    for key in PROXY_ENV_KEYS {
        if let Ok(val) = std::env::var(key) {
            if !val.trim().is_empty() {
                entries.push((key.to_string(), val, ProxyEnvSource::ProcessEnv));
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        for key in PROXY_ENV_KEYS {
            if let Ok(out) = std::process::Command::new("/bin/launchctl")
                .args(["getenv", key])
                .output()
            {
                if out.status.success() {
                    let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !val.is_empty() {
                        entries.push((key.to_string(), val, ProxyEnvSource::MacosLaunchctl));
                    }
                }
            }
        }
    }

    collect_proxy_env_conflicts(entries, active_mixed_port, tun_enabled)
}

/// Formats a concise one-line diagnostic summary for proxy environment conflicts.
pub fn format_proxy_env_conflict_summary(
    conflicts: &[ProxyEnvConflict],
    active_mixed_port: u16,
    tun_enabled: bool,
) -> Option<String> {
    if conflicts.is_empty() {
        return None;
    }

    const MAX_ITEMS: usize = 3;
    let items: Vec<String> = conflicts
        .iter()
        .take(MAX_ITEMS)
        .map(|c| format!("{}={} ({})", c.var_name, c.value, c.source.as_str()))
        .collect();
    let extra = conflicts.len().saturating_sub(MAX_ITEMS);
    let suffix = if extra > 0 {
        format!(" (+{extra} more)")
    } else {
        String::new()
    };

    if active_mixed_port > 0 {
        Some(format!(
            "CLI proxy env mismatch (active port {active_mixed_port}): {}{suffix}; CLI tools may bypass TUN/sysproxy until unset or aligned.",
            items.join(", ")
        ))
    } else if tun_enabled {
        Some(format!(
            "CLI proxy env active alongside TUN: {}{suffix}; unset proxy env vars so CLI traffic enters TUN.",
            items.join(", ")
        ))
    } else {
        None
    }
}

/// Crash-safe System Proxy wrapper persisting `sysproxy_backup.json` + `sysproxy_dirty.lock`.
pub struct CrashSafeSystemProxy<D: SystemProxyDriver> {
    paths: AppPaths,
    driver: Arc<D>,
}

impl<D: SystemProxyDriver> CrashSafeSystemProxy<D> {
    pub fn new(paths: AppPaths, driver: Arc<D>) -> Self {
        Self { paths, driver }
    }

    pub fn driver(&self) -> &Arc<D> {
        &self.driver
    }

    pub fn is_dirty(&self) -> bool {
        self.paths.sysproxy_dirty_lock_file().exists()
    }

    pub fn current_backup_json(&self) -> Option<String> {
        fs::read_to_string(self.paths.sysproxy_backup_file()).ok()
    }

    /// Checks for `sysproxy_dirty.lock` on startup and restores `sysproxy_backup.json` if found.
    pub fn owned_endpoint(&self) -> Option<(String, u16)> {
        let raw = fs::read_to_string(self.paths.sysproxy_dirty_lock_file()).ok()?;
        let rec: DirtyLockRecord = serde_json::from_str(&raw).ok()?;
        Some((rec.host, rec.port))
    }

    pub fn drop_ownership_files(&self) {
        let _ = fs::remove_file(self.paths.sysproxy_dirty_lock_file());
        let _ = fs::remove_file(self.paths.sysproxy_backup_file());
    }

    pub fn assess_ownership(&self) -> ProxyOwnership {
        let owner = self.owned_endpoint();
        let enabled = self.driver.is_enabled().unwrap_or(false);
        let server = self
            .driver
            .current_server()
            .ok()
            .flatten()
            .map(|(h, p)| format!("{h}:{p}"));
        let pac = self.driver.current_pac_url();
        decide_proxy_ownership(
            owner.as_ref().map(|(h, p)| (h.as_str(), *p)),
            enabled,
            server.as_deref(),
            pac.as_deref(),
        )
    }

    pub fn recover_if_dirty(&self) -> Result<RecoveryOutcome, CoreError> {
        let lock_path = self.paths.sysproxy_dirty_lock_file();
        if !lock_path.exists() {
            return Ok(RecoveryOutcome::Clean);
        }
        if !matches!(self.assess_ownership(), ProxyOwnership::Ours { .. }) {
            self.drop_ownership_files();
            return Ok(RecoveryOutcome::Clean);
        }

        let backup_path = self.paths.sysproxy_backup_file();
        let interfaces_restored = if let Ok(raw) = fs::read_to_string(&backup_path) {
            let backup: SystemProxyBackup = serde_json::from_str(&raw)
                .map_err(|e| CoreError::Serialization(format!("invalid sysproxy backup: {e}")))?;
            self.driver.restore_snapshot(&backup.interfaces)?;
            backup.interfaces.len()
        } else {
            self.driver.restore_snapshot(&[])?;
            0
        };

        let _ = fs::remove_file(&lock_path);
        let _ = fs::remove_file(&backup_path);
        Ok(RecoveryOutcome::RestoredFromCrash {
            interfaces_restored,
        })
    }

    fn now_secs() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
}

impl<D: SystemProxyDriver> CrashSafeSystemProxy<D> {
    pub fn set_system_proxy(
        &self,
        host: &str,
        port: u16,
        bypass: &[String],
    ) -> Result<(), CoreError> {
        ensure_secure_dir(&self.paths.runtime_dir())?;
        let lock_path = self.paths.sysproxy_dirty_lock_file();
        let backup_path = self.paths.sysproxy_backup_file();

        // Capture original NIC state only when transitioning from clean -> dirty.
        let initial_backup = if !lock_path.exists() {
            let interfaces = self.driver.capture_snapshot()?;
            let (raw_proxy_server, auto_config_url) = self.driver.capture_raw_windows();
            let backup = SystemProxyBackup {
                schema_version: 1,
                captured_at_secs: Self::now_secs(),
                interfaces,
                raw_proxy_server,
                auto_config_url,
            };
            let backup_bytes = serde_json::to_vec_pretty(&backup)
                .map_err(|e| CoreError::Serialization(e.to_string()))?;
            write_atomic_secure(&backup_path, &backup_bytes)?;
            Some(backup)
        } else {
            None
        };

        // Always merge against the pre-takeover snapshot, not the live registry:
        // it already contains our previous rules on port or preference changes.
        #[cfg(target_os = "windows")]
        let effective_bypass = {
            let saved;
            let backup = match &initial_backup {
                Some(backup) => backup,
                None => {
                    saved = serde_json::from_slice::<SystemProxyBackup>(&fs::read(&backup_path)?)
                        .map_err(|e| {
                        CoreError::Serialization(format!("invalid sysproxy backup: {e}"))
                    })?;
                    &saved
                }
            };
            let original = backup
                .interfaces
                .first()
                .map(|nic| nic.bypass_domains.as_slice())
                .unwrap_or_default();
            windows_bypass::merge(bypass, original)
        };
        #[cfg(target_os = "windows")]
        let bypass = effective_bypass.as_slice();

        let lock = DirtyLockRecord {
            pid: std::process::id(),
            host: host.to_string(),
            port,
            created_at_secs: Self::now_secs(),
        };
        let lock_bytes = serde_json::to_vec_pretty(&lock)
            .map_err(|e| CoreError::Serialization(e.to_string()))?;
        write_atomic_secure(&lock_path, &lock_bytes)?;

        if let Err(err) = self.driver.apply_proxy(host, port, bypass) {
            if let Some(backup) = initial_backup {
                // Leave the dirty lock and original snapshot for recovery if rollback fails.
                self.driver
                    .restore_snapshot(&backup.interfaces)
                    .map_err(|rollback| {
                        CoreError::Transport(format!(
                            "{err}; system proxy rollback failed: {rollback}"
                        ))
                    })?;
                let _ = fs::remove_file(&lock_path);
                let _ = fs::remove_file(&backup_path);
            }
            return Err(err);
        }
        Ok(())
    }

    pub fn clear_system_proxy(&self) -> Result<(), CoreError> {
        let lock_path = self.paths.sysproxy_dirty_lock_file();
        if lock_path.exists() && matches!(self.assess_ownership(), ProxyOwnership::External { .. }) {
            self.drop_ownership_files();
            return Ok(());
        }
        let backup_path = self.paths.sysproxy_backup_file();

        if let Ok(raw) = fs::read_to_string(&backup_path) {
            let backup: SystemProxyBackup = serde_json::from_str(&raw)
                .map_err(|e| CoreError::Serialization(format!("invalid sysproxy backup: {e}")))?;
            self.driver.restore_snapshot(&backup.interfaces)?;
            self.driver.restore_raw_windows(
                backup.raw_proxy_server.as_deref(),
                backup.auto_config_url.as_deref(),
            );
        } else {
            self.driver.restore_snapshot(&[])?;
        }

        let _ = fs::remove_file(&lock_path);
        let _ = fs::remove_file(&backup_path);
        Ok(())
    }

    pub fn is_system_proxy_enabled(&self) -> Result<bool, CoreError> {
        self.driver.is_enabled()
    }

    pub fn current_server(&self) -> Result<Option<(String, u16)>, CoreError> {
        self.driver.current_server()
    }

    /// If OS system proxy is enabled and points to loopback port `port`, but no process is
    /// listening on that loopback port, force-disable system proxy to prevent internet blackout.
    pub fn clear_if_stale_loopback(&self, port: u16) -> bool {
        let Ok(Some((host, cur_port))) = self.driver.current_server() else {
            return false;
        };
        if cur_port != port || !(host == "127.0.0.1" || host == "localhost" || host == "::1") {
            return false;
        }
        let alive = std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            std::time::Duration::from_millis(300),
        )
        .is_ok();
        if alive {
            return false;
        }
        let ok = self.driver.restore_snapshot(&[]).is_ok();
        if ok {
            let _ = fs::remove_file(self.paths.sysproxy_dirty_lock_file());
            let _ = fs::remove_file(self.paths.sysproxy_backup_file());
        }
        ok
    }
}

/// Real OS-backed system proxy driver (macOS `networksetup`, Windows Registry, Linux gsettings/KDE).
#[derive(Debug, Clone, Default)]
pub struct OsSystemProxyDriver;

impl OsSystemProxyDriver {
    pub fn detect_linux_desktop() -> LinuxDesktopProxyKind {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if desktop.contains("kde") || desktop.contains("plasma") {
            LinuxDesktopProxyKind::Kde
        } else if desktop.contains("gnome")
            || desktop.contains("ubuntu")
            || desktop.contains("cinnamon")
            || desktop.contains("mate")
        {
            LinuxDesktopProxyKind::Gnome
        } else {
            LinuxDesktopProxyKind::TilingWmFallback
        }
    }
}

#[cfg(target_os = "macos")]
mod os_impl {
    use super::*;
    use std::process::Command;

    const NETWORKSETUP: &str = "/usr/sbin/networksetup";

    fn run_ns(args: &[&str]) -> Result<String, CoreError> {
        let out = Command::new(NETWORKSETUP).args(args).output()?;
        if !out.status.success() {
            return Err(CoreError::Transport(format!(
                "networksetup {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    fn list_active_services() -> Result<Vec<String>, CoreError> {
        let out = run_ns(&["-listallnetworkservices"])?;
        Ok(out
            .lines()
            .skip(1)
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('*'))
            .map(ToOwned::to_owned)
            .collect())
    }

    fn parse_kv_proxy(raw: &str) -> (bool, String, u16) {
        let mut enabled = false;
        let mut server = String::new();
        let mut port = 0u16;
        for line in raw.lines() {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim();
                match key.as_str() {
                    "enabled" => enabled = val.eq_ignore_ascii_case("yes"),
                    "server" => server = val.to_string(),
                    "port" => port = val.parse::<u16>().unwrap_or(0),
                    _ => {}
                }
            }
        }
        (enabled, server, port)
    }

    impl SystemProxyDriver for OsSystemProxyDriver {
        fn capture_snapshot(&self) -> Result<Vec<NicProxySnapshot>, CoreError> {
            let services = list_active_services()?;
            let mut snapshots = Vec::new();
            for svc in services {
                let (http_enabled, http_server, http_port) = run_ns(&["-getwebproxy", &svc])
                    .map(|s| parse_kv_proxy(&s))
                    .unwrap_or((false, String::new(), 0));
                let (https_enabled, https_server, https_port) =
                    run_ns(&["-getsecurewebproxy", &svc])
                        .map(|s| parse_kv_proxy(&s))
                        .unwrap_or((false, String::new(), 0));
                let (socks_enabled, socks_server, socks_port) =
                    run_ns(&["-getsocksfirewallproxy", &svc])
                        .map(|s| parse_kv_proxy(&s))
                        .unwrap_or((false, String::new(), 0));
                let bypass_domains = run_ns(&["-getproxybypassdomains", &svc])
                    .map(|s| {
                        s.lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty() && !l.contains("There aren't any"))
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                snapshots.push(NicProxySnapshot {
                    interface_name: svc,
                    http_enabled,
                    http_server,
                    http_port,
                    https_enabled,
                    https_server,
                    https_port,
                    socks_enabled,
                    socks_server,
                    socks_port,
                    bypass_domains,
                });
            }
            Ok(snapshots)
        }

        fn apply_proxy(&self, host: &str, port: u16, bypass: &[String]) -> Result<(), CoreError> {
            let services = list_active_services()?;
            if services.is_empty() {
                return Err(CoreError::Transport(
                    "no active macOS network services found".into(),
                ));
            }
            let port_str = port.to_string();
            let mut succeeded = 0usize;
            let mut failures = Vec::new();
            for svc in &services {
                let res = (|| -> Result<(), CoreError> {
                    run_ns(&["-setwebproxy", svc, host, &port_str])?;
                    run_ns(&["-setsecurewebproxy", svc, host, &port_str])?;
                    run_ns(&["-setsocksfirewallproxy", svc, host, &port_str])?;
                    run_ns(&["-setwebproxystate", svc, "on"])?;
                    run_ns(&["-setsecurewebproxystate", svc, "on"])?;
                    run_ns(&["-setsocksfirewallproxystate", svc, "on"])?;
                    if bypass.is_empty() {
                        let _ = run_ns(&["-setproxybypassdomains", svc, "Empty"]);
                    } else {
                        let mut args = vec!["-setproxybypassdomains", svc.as_str()];
                        for b in bypass {
                            args.push(b.as_str());
                        }
                        let _ = run_ns(&args);
                    }
                    Ok(())
                })();
                match res {
                    Ok(()) => succeeded += 1,
                    Err(e) => failures.push(format!("{svc}: {e}")),
                }
            }
            if succeeded == 0 {
                return Err(CoreError::Transport(format!(
                    "failed to apply macOS system proxy on all interfaces: {}",
                    failures.join("; ")
                )));
            }
            Ok(())
        }

        fn restore_snapshot(&self, snapshot: &[NicProxySnapshot]) -> Result<(), CoreError> {
            if snapshot.is_empty() {
                let services = list_active_services()?;
                if services.is_empty() {
                    return Ok(());
                }
                let mut succeeded = 0usize;
                for svc in &services {
                    let r1 = run_ns(&["-setwebproxystate", svc, "off"]);
                    let r2 = run_ns(&["-setsecurewebproxystate", svc, "off"]);
                    let r3 = run_ns(&["-setsocksfirewallproxystate", svc, "off"]);
                    if r1.is_ok() || r2.is_ok() || r3.is_ok() {
                        succeeded += 1;
                    }
                }
                if succeeded == 0 {
                    return Err(CoreError::Transport(
                        "failed to clear macOS system proxy on any network service".into(),
                    ));
                }
                return Ok(());
            }

            let mut succeeded = 0usize;
            for nic in snapshot {
                let svc = &nic.interface_name;
                let mut any_ok = false;
                if nic.http_enabled && !nic.http_server.is_empty() && nic.http_port > 0 {
                    let p = nic.http_port.to_string();
                    if run_ns(&["-setwebproxy", svc, &nic.http_server, &p]).is_ok()
                        && run_ns(&["-setwebproxystate", svc, "on"]).is_ok()
                    {
                        any_ok = true;
                    }
                } else if run_ns(&["-setwebproxystate", svc, "off"]).is_ok() {
                    any_ok = true;
                }
                if nic.https_enabled && !nic.https_server.is_empty() && nic.https_port > 0 {
                    let p = nic.https_port.to_string();
                    if run_ns(&["-setsecurewebproxy", svc, &nic.https_server, &p]).is_ok()
                        && run_ns(&["-setsecurewebproxystate", svc, "on"]).is_ok()
                    {
                        any_ok = true;
                    }
                } else if run_ns(&["-setsecurewebproxystate", svc, "off"]).is_ok() {
                    any_ok = true;
                }
                if nic.socks_enabled && !nic.socks_server.is_empty() && nic.socks_port > 0 {
                    let p = nic.socks_port.to_string();
                    if run_ns(&["-setsocksfirewallproxy", svc, &nic.socks_server, &p]).is_ok()
                        && run_ns(&["-setsocksfirewallproxystate", svc, "on"]).is_ok()
                    {
                        any_ok = true;
                    }
                } else if run_ns(&["-setsocksfirewallproxystate", svc, "off"]).is_ok() {
                    any_ok = true;
                }
                if nic.bypass_domains.is_empty() {
                    let _ = run_ns(&["-setproxybypassdomains", svc, "Empty"]);
                } else {
                    let mut args = vec!["-setproxybypassdomains", svc.as_str()];
                    for b in &nic.bypass_domains {
                        args.push(b.as_str());
                    }
                    let _ = run_ns(&args);
                }
                if any_ok {
                    succeeded += 1;
                }
            }
            if succeeded == 0 {
                return Err(CoreError::Transport(
                    "failed to restore macOS system proxy on all interfaces".into(),
                ));
            }
            Ok(())
        }

        fn is_enabled(&self) -> Result<bool, CoreError> {
            for svc in list_active_services()? {
                if let Ok(raw) = run_ns(&["-getwebproxy", &svc]) {
                    let (en, _, _) = parse_kv_proxy(&raw);
                    if en {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        }
    }
}

#[cfg(target_os = "windows")]
mod os_impl {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows_sys::Win32::Networking::WinInet::{
        InternetSetOptionW, INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED,
    };
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_READ, KEY_WRITE, REG_DWORD, REG_SZ,
    };

    const SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn read_dword(hkey: HKEY, name: &str) -> u32 {
        let wname = to_wide(name);
        let mut val = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut kind = 0u32;
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                wname.as_ptr(),
                std::ptr::null_mut(),
                &mut kind,
                (&mut val as *mut u32).cast(),
                &mut size,
            )
        };
        if rc == ERROR_SUCCESS && kind == REG_DWORD {
            val
        } else {
            0
        }
    }

    fn read_sz(hkey: HKEY, name: &str) -> Result<String, CoreError> {
        let wname = to_wide(name);
        let mut buf = vec![0u16; 1024];
        loop {
            let mut size = (buf.len() * 2) as u32;
            let mut kind = 0u32;
            let rc = unsafe {
                RegQueryValueExW(
                    hkey,
                    wname.as_ptr(),
                    std::ptr::null_mut(),
                    &mut kind,
                    buf.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            match rc {
                ERROR_FILE_NOT_FOUND => return Ok(String::new()),
                ERROR_MORE_DATA => buf.resize((size as usize).div_ceil(2), 0),
                ERROR_SUCCESS if kind == REG_SZ && size.is_multiple_of(2) => {
                    let value = &buf[..size as usize / 2];
                    return String::from_utf16(value.strip_suffix(&[0]).unwrap_or(value))
                        .map_err(|e| CoreError::Serialization(format!("Invalid {name}: {e}")));
                }
                _ => {
                    return Err(CoreError::Transport(format!(
                        "Cannot back up {name} (registry error {rc}, type {kind})"
                    )))
                }
            }
        }
    }

    fn write_dword(hkey: HKEY, name: &str, val: u32) -> Result<(), CoreError> {
        let wname = to_wide(name);
        let rc = unsafe {
            RegSetValueExW(
                hkey,
                wname.as_ptr(),
                0,
                REG_DWORD,
                (&val as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(CoreError::Transport(format!(
                "RegSetValueExW({name}) failed with {rc}"
            )));
        }
        Ok(())
    }

    fn notify_wininet_proxy_changed() {
        unsafe {
            let _ = InternetSetOptionW(
                std::ptr::null(),
                INTERNET_OPTION_SETTINGS_CHANGED,
                std::ptr::null(),
                0,
            );
            let _ = InternetSetOptionW(
                std::ptr::null(),
                INTERNET_OPTION_REFRESH,
                std::ptr::null(),
                0,
            );
        }
    }

    fn write_sz(hkey: HKEY, name: &str, val: &str) -> Result<(), CoreError> {
        let wname = to_wide(name);
        let wval = to_wide(val);
        let rc = unsafe {
            RegSetValueExW(
                hkey,
                wname.as_ptr(),
                0,
                REG_SZ,
                wval.as_ptr().cast(),
                (wval.len() * 2) as u32,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(CoreError::Transport(format!(
                "RegSetValueExW({name}) failed with {rc}"
            )));
        }
        Ok(())
    }

    impl SystemProxyDriver for OsSystemProxyDriver {
        fn capture_snapshot(&self) -> Result<Vec<NicProxySnapshot>, CoreError> {
            let wsub = to_wide(SUBKEY);
            let mut hkey: HKEY = std::ptr::null_mut();
            let rc =
                unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wsub.as_ptr(), 0, KEY_READ, &mut hkey) };
            if rc != ERROR_SUCCESS {
                return Err(CoreError::Transport(format!("RegOpenKeyExW failed: {rc}")));
            }
            let enabled = read_dword(hkey, "ProxyEnable") != 0;
            let server = read_sz(hkey, "ProxyServer");
            let bypass_raw = read_sz(hkey, "ProxyOverride");
            unsafe { RegCloseKey(hkey) };

            let server = server?;
            let (host, port) = server
                .rsplit_once(':')
                .map(|(h, p)| (h.to_string(), p.parse::<u16>().unwrap_or(0)))
                .unwrap_or((server, 0));
            // Keep whitespace and empty fields for exact restoration via join(";").
            let bypass_domains = bypass_raw?.split(';').map(str::to_owned).collect();

            Ok(vec![NicProxySnapshot {
                interface_name: "HKCU-InternetSettings".into(),
                http_enabled: enabled,
                http_server: host,
                http_port: port,
                https_enabled: false,
                https_server: String::new(),
                https_port: 0,
                socks_enabled: false,
                socks_server: String::new(),
                socks_port: 0,
                bypass_domains,
            }])
        }

        fn apply_proxy(&self, host: &str, port: u16, bypass: &[String]) -> Result<(), CoreError> {
            crate::sysproxy_watch::note_self_write();
            let wsub = to_wide(SUBKEY);
            let mut hkey: HKEY = std::ptr::null_mut();
            let rc =
                unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wsub.as_ptr(), 0, KEY_WRITE, &mut hkey) };
            if rc != ERROR_SUCCESS {
                return Err(CoreError::Transport(format!("RegOpenKeyExW failed: {rc}")));
            }
            let server = format!("{host}:{port}");
            let override_str = bypass.join(";");
            let res = (|| {
                // A leftover PAC URL from another client overrides static ProxyServer in Chromium.
                write_sz(hkey, "AutoConfigURL", "")?;
                write_dword(hkey, "AutoDetect", 0)?;
                write_sz(hkey, "ProxyServer", &server)?;
                write_sz(hkey, "ProxyOverride", &override_str)?;
                write_dword(hkey, "ProxyEnable", 1)
            })();
            unsafe { RegCloseKey(hkey) };
            if res.is_ok() {
                notify_wininet_proxy_changed();
            }
            res
        }

        fn restore_snapshot(&self, snapshot: &[NicProxySnapshot]) -> Result<(), CoreError> {
            crate::sysproxy_watch::note_self_write();
            let wsub = to_wide(SUBKEY);
            let mut hkey: HKEY = std::ptr::null_mut();
            let rc =
                unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wsub.as_ptr(), 0, KEY_WRITE, &mut hkey) };
            if rc != ERROR_SUCCESS {
                return Err(CoreError::Transport(format!("RegOpenKeyExW failed: {rc}")));
            }
            let res = (|| {
                let Some(nic) = snapshot.first() else {
                    return write_dword(hkey, "ProxyEnable", 0);
                };
                write_dword(hkey, "ProxyEnable", u32::from(nic.http_enabled))?;
                let server = if !nic.http_server.is_empty() && nic.http_port > 0 {
                    format!("{}:{}", nic.http_server, nic.http_port)
                } else {
                    String::new()
                };
                write_sz(hkey, "ProxyServer", &server)?;
                write_sz(hkey, "ProxyOverride", &nic.bypass_domains.join(";"))
            })();
            unsafe { RegCloseKey(hkey) };
            if res.is_ok() {
                notify_wininet_proxy_changed();
            }
            res
        }

        fn is_enabled(&self) -> Result<bool, CoreError> {
            let snap = self.capture_snapshot()?;
            Ok(snap.first().is_some_and(|n| n.http_enabled))
        }

        fn current_server(&self) -> Result<Option<(String, u16)>, CoreError> {
            let wsub = to_wide(SUBKEY);
            let mut hkey: HKEY = std::ptr::null_mut();
            let rc =
                unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wsub.as_ptr(), 0, KEY_READ, &mut hkey) };
            if rc != ERROR_SUCCESS {
                return Err(CoreError::Transport(format!("RegOpenKeyExW failed: {rc}")));
            }
            let enabled = read_dword(hkey, "ProxyEnable") != 0;
            let raw = read_sz(hkey, "ProxyServer");
            unsafe { RegCloseKey(hkey) };
            if !enabled {
                return Ok(None);
            }
            let raw = raw?;
            // Handle both "127.0.0.1:7890" and "http=...;https=..." forms.
            let target = if raw.contains("http=") || raw.contains("socks=") {
                let pick = raw
                    .split(';')
                    .find(|seg| seg.starts_with("https="))
                    .or_else(|| raw.split(';').next());
                pick.and_then(|seg| seg.split_once('=').map(|(_, v)| v))
                    .unwrap_or("")
                    .to_string()
            } else {
                raw.trim().to_string()
            };
            let (h, p) = target.rsplit_once(':').unwrap_or(("", "0"));
            let h = h.trim_start_matches('[').trim_end_matches(']');
            Ok(Some((h.to_owned(), p.parse::<u16>().unwrap_or(0))))
        }

        fn current_pac_url(&self) -> Option<String> {
            self.capture_raw_windows().1
        }

        fn capture_raw_windows(&self) -> (Option<String>, Option<String>) {
            let wsub = to_wide(SUBKEY);
            let mut hkey: HKEY = std::ptr::null_mut();
            if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wsub.as_ptr(), 0, KEY_READ, &mut hkey) }
                != ERROR_SUCCESS
            {
                return (None, None);
            }
            let srv = read_sz(hkey, "ProxyServer").ok().filter(|s| !s.is_empty());
            let pac = read_sz(hkey, "AutoConfigURL")
                .ok()
                .filter(|s| !s.is_empty());
            unsafe { RegCloseKey(hkey) };
            (srv, pac)
        }

        fn restore_raw_windows(&self, raw_server: Option<&str>, pac_url: Option<&str>) {
            crate::sysproxy_watch::note_self_write();
            let wsub = to_wide(SUBKEY);
            let mut hkey: HKEY = std::ptr::null_mut();
            if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wsub.as_ptr(), 0, KEY_WRITE, &mut hkey) }
                != ERROR_SUCCESS
            {
                return;
            }
            if let Some(srv) = raw_server {
                let _ = write_sz(hkey, "ProxyServer", srv);
            }
            if let Some(pac) = pac_url.filter(|s| !s.is_empty()) {
                let _ = write_sz(hkey, "AutoConfigURL", pac);
            }
            unsafe { RegCloseKey(hkey) };
            notify_wininet_proxy_changed();
        }
    }
}

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
mod os_impl {
    use super::*;
    use std::process::Command;

    impl SystemProxyDriver for OsSystemProxyDriver {
        fn needs_shell_export_fallback(&self) -> bool {
            matches!(
                OsSystemProxyDriver::detect_linux_desktop(),
                LinuxDesktopProxyKind::TilingWmFallback
            )
        }

        fn capture_snapshot(&self) -> Result<Vec<NicProxySnapshot>, CoreError> {
            match OsSystemProxyDriver::detect_linux_desktop() {
                LinuxDesktopProxyKind::Gnome => {
                    let mode = Command::new("gsettings")
                        .args(["get", "org.gnome.system.proxy", "mode"])
                        .output()
                        .ok()
                        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                        .unwrap_or_default();
                    let enabled = mode.contains("manual");
                    Ok(vec![NicProxySnapshot {
                        interface_name: "gnome-proxy".into(),
                        http_enabled: enabled,
                        http_server: String::new(),
                        http_port: 0,
                        https_enabled: enabled,
                        https_server: String::new(),
                        https_port: 0,
                        socks_enabled: enabled,
                        socks_server: String::new(),
                        socks_port: 0,
                        bypass_domains: Vec::new(),
                    }])
                }
                LinuxDesktopProxyKind::Kde => Ok(vec![NicProxySnapshot {
                    interface_name: "kde-kioslaverc".into(),
                    http_enabled: false,
                    http_server: String::new(),
                    http_port: 0,
                    https_enabled: false,
                    https_server: String::new(),
                    https_port: 0,
                    socks_enabled: false,
                    socks_server: String::new(),
                    socks_port: 0,
                    bypass_domains: Vec::new(),
                }]),
                LinuxDesktopProxyKind::TilingWmFallback => Ok(Vec::new()),
            }
        }

        fn apply_proxy(&self, host: &str, port: u16, bypass: &[String]) -> Result<(), CoreError> {
            match OsSystemProxyDriver::detect_linux_desktop() {
                LinuxDesktopProxyKind::Gnome => {
                    let port_str = port.to_string();
                    let _ = Command::new("gsettings")
                        .args(["set", "org.gnome.system.proxy", "mode", "manual"])
                        .status();
                    let _ = Command::new("gsettings")
                        .args(["set", "org.gnome.system.proxy.http", "host", host])
                        .status();
                    let _ = Command::new("gsettings")
                        .args(["set", "org.gnome.system.proxy.http", "port", &port_str])
                        .status();
                    let _ = Command::new("gsettings")
                        .args(["set", "org.gnome.system.proxy.https", "host", host])
                        .status();
                    let _ = Command::new("gsettings")
                        .args(["set", "org.gnome.system.proxy.https", "port", &port_str])
                        .status();
                    let _ = Command::new("gsettings")
                        .args(["set", "org.gnome.system.proxy.socks", "host", host])
                        .status();
                    let _ = Command::new("gsettings")
                        .args(["set", "org.gnome.system.proxy.socks", "port", &port_str])
                        .status();
                    if !bypass.is_empty() {
                        let list = format!(
                            "[{}]",
                            bypass
                                .iter()
                                .map(|b| format!("'{b}'"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                        let _ = Command::new("gsettings")
                            .args(["set", "org.gnome.system.proxy", "ignore-hosts", &list])
                            .status();
                    }
                    Ok(())
                }
                LinuxDesktopProxyKind::Kde => {
                    let tool = if Command::new("kwriteconfig6")
                        .arg("--version")
                        .output()
                        .is_ok()
                    {
                        "kwriteconfig6"
                    } else {
                        "kwriteconfig5"
                    };
                    let url = format!("http://{host}:{port}");
                    let _ = Command::new(tool)
                        .args([
                            "--file",
                            "kioslaverc",
                            "--group",
                            "Proxy Settings",
                            "--key",
                            "ProxyType",
                            "1",
                        ])
                        .status();
                    let _ = Command::new(tool)
                        .args([
                            "--file",
                            "kioslaverc",
                            "--group",
                            "Proxy Settings",
                            "--key",
                            "httpProxy",
                            &url,
                        ])
                        .status();
                    let _ = Command::new(tool)
                        .args([
                            "--file",
                            "kioslaverc",
                            "--group",
                            "Proxy Settings",
                            "--key",
                            "httpsProxy",
                            &url,
                        ])
                        .status();
                    Ok(())
                }
                LinuxDesktopProxyKind::TilingWmFallback => Ok(()),
            }
        }

        fn restore_snapshot(&self, snapshot: &[NicProxySnapshot]) -> Result<(), CoreError> {
            match OsSystemProxyDriver::detect_linux_desktop() {
                LinuxDesktopProxyKind::Gnome => {
                    let mode = if snapshot.first().is_some_and(|n| n.http_enabled) {
                        "manual"
                    } else {
                        "none"
                    };
                    let _ = Command::new("gsettings")
                        .args(["set", "org.gnome.system.proxy", "mode", mode])
                        .status();
                    Ok(())
                }
                LinuxDesktopProxyKind::Kde => {
                    let tool = if Command::new("kwriteconfig6")
                        .arg("--version")
                        .output()
                        .is_ok()
                    {
                        "kwriteconfig6"
                    } else {
                        "kwriteconfig5"
                    };
                    let _ = Command::new(tool)
                        .args([
                            "--file",
                            "kioslaverc",
                            "--group",
                            "Proxy Settings",
                            "--key",
                            "ProxyType",
                            "0",
                        ])
                        .status();
                    Ok(())
                }
                LinuxDesktopProxyKind::TilingWmFallback => Ok(()),
            }
        }

        fn is_enabled(&self) -> Result<bool, CoreError> {
            Ok(self
                .capture_snapshot()?
                .first()
                .is_some_and(|n| n.http_enabled))
        }
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;

    #[test]
    fn ownership_keeps_only_matching_loopback_owner() {
        assert_eq!(
            decide_proxy_ownership(Some(("127.0.0.1", 7890)), true, Some("127.0.0.1:7890"), None),
            ProxyOwnership::Ours { host: "127.0.0.1".into(), port: 7890 }
        );
        assert!(matches!(
            decide_proxy_ownership(Some(("127.0.0.1", 7890)), true, Some("127.0.0.1:7897"), None),
            ProxyOwnership::External { .. }
        ));
        assert!(matches!(
            decide_proxy_ownership(Some(("127.0.0.1", 7890)), true, Some("192.168.1.5:8080"), None),
            ProxyOwnership::External { .. }
        ));
        assert!(matches!(
            decide_proxy_ownership(Some(("127.0.0.1", 7890)), false, Some("127.0.0.1:7890"), None),
            ProxyOwnership::External { .. }
        ));
        assert_eq!(
            decide_proxy_ownership(None, true, Some("127.0.0.1:7890"), None),
            ProxyOwnership::Unmanaged
        );
    }
}


#[cfg(test)]
mod clear_safety_tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    #[allow(clippy::type_complexity)]
    struct MockDriver {
        state: Mutex<(bool, Option<(String, u16)>, usize)>,
    }

    impl SystemProxyDriver for MockDriver {
        fn capture_snapshot(&self) -> Result<Vec<NicProxySnapshot>, CoreError> {
            Ok(Vec::new())
        }
        fn apply_proxy(&self, host: &str, port: u16, _bypass: &[String]) -> Result<(), CoreError> {
            self.state.lock().unwrap().0 = true;
            self.state.lock().unwrap().1 = Some((host.to_string(), port));
            Ok(())
        }
        fn restore_snapshot(&self, _snapshot: &[NicProxySnapshot]) -> Result<(), CoreError> {
            let mut g = self.state.lock().unwrap();
            g.0 = false;
            g.1 = None;
            g.2 += 1;
            Ok(())
        }
        fn is_enabled(&self) -> Result<bool, CoreError> {
            Ok(self.state.lock().unwrap().0)
        }
        fn current_server(&self) -> Result<Option<(String, u16)>, CoreError> {
            Ok(self.state.lock().unwrap().1.clone())
        }
    }

    #[test]
    fn clear_does_not_overwrite_external_proxy_takeover() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths::portable(tmp.path().to_path_buf());
        let driver = Arc::new(MockDriver::default());
        let proxy = CrashSafeSystemProxy::new(paths.clone(), driver.clone());
        proxy.set_system_proxy("127.0.0.1", 7890, &[]).unwrap();

        // Simulate another proxy app switching OS proxy to 127.0.0.1:7897.
        driver.apply_proxy("127.0.0.1", 7897, &[]).unwrap();
        proxy.clear_system_proxy().unwrap();

        // Must have kept the other app's proxy (7897) and only removed our dirty files.
        assert_eq!(driver.current_server().unwrap(), Some(("127.0.0.1".into(), 7897)));
        assert!(driver.is_enabled().unwrap());
        assert!(!proxy.is_dirty());
        assert_eq!(driver.state.lock().unwrap().2, 0);

        // And we can take over again afterwards.
        proxy.set_system_proxy("127.0.0.1", 7890, &[]).unwrap();
        proxy.clear_system_proxy().unwrap();
        assert!(!driver.is_enabled().unwrap());
    }
}

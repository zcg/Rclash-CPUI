use crate::capabilities::BackendCapabilities;
use crate::error::CoreError;
use crate::models::{
    ConnectionSnapshot, CoreConfig, CoreConfigPatch, CoreEndpoint, CoreVersion, LogEntry, LogLevel,
    MemorySample, ProxiesSnapshot, ProxyProvider, RuleEntry, RuleProvider, TrafficSample,
};
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use std::collections::BTreeMap;

/// Unified async backend trait implemented by Phase 1 `ExternalCoreBackend` and Phase 2 `ManagedCoreBackend`.
pub trait CoreBackend: Send + Sync {
    fn capabilities(&self) -> BackendCapabilities;
    fn endpoint(&self) -> Option<&CoreEndpoint>;

    fn get_version(&self) -> BoxFuture<'_, Result<CoreVersion, CoreError>>;
    fn get_configs(&self) -> BoxFuture<'_, Result<CoreConfig, CoreError>>;
    fn patch_configs(&self, patch: CoreConfigPatch) -> BoxFuture<'_, Result<(), CoreError>>;

    fn get_proxies(&self) -> BoxFuture<'_, Result<ProxiesSnapshot, CoreError>>;
    fn select_proxy(&self, group: String, node: String) -> BoxFuture<'_, Result<(), CoreError>>;
    fn test_group_delay(
        &self,
        group: String,
        url: String,
        timeout_ms: u32,
    ) -> BoxFuture<'_, Result<BTreeMap<String, u32>, CoreError>>;
    fn test_proxy_delay(
        &self,
        name: String,
        url: String,
        timeout_ms: u32,
    ) -> BoxFuture<'_, Result<u32, CoreError>>;

    fn get_proxy_providers(&self) -> BoxFuture<'_, Result<Vec<ProxyProvider>, CoreError>>;
    fn refresh_proxy_provider(&self, name: String) -> BoxFuture<'_, Result<(), CoreError>>;

    fn get_connections(&self) -> BoxFuture<'_, Result<ConnectionSnapshot, CoreError>>;
    fn close_connection(&self, id: String) -> BoxFuture<'_, Result<(), CoreError>>;
    fn close_all_connections(&self) -> BoxFuture<'_, Result<(), CoreError>>;

    fn get_rules(&self) -> BoxFuture<'_, Result<Vec<RuleEntry>, CoreError>>;
    fn get_rule_providers(&self) -> BoxFuture<'_, Result<Vec<RuleProvider>, CoreError>>;
    fn refresh_rule_provider(&self, name: String) -> BoxFuture<'_, Result<(), CoreError>>;

    fn subscribe_traffic(&self) -> BoxStream<'static, Result<TrafficSample, CoreError>>;
    fn subscribe_memory(&self) -> BoxStream<'static, Result<MemorySample, CoreError>>;
    fn subscribe_connections(&self) -> BoxStream<'static, Result<ConnectionSnapshot, CoreError>>;
    fn subscribe_logs(&self, level: LogLevel) -> BoxStream<'static, Result<LogEntry, CoreError>>;

    /// Optional push notification when proxy groups / node states change (used by in-process hosts).
    /// Optional: pause/resume the backend's log push stream (so pausing logs in UI actually stops IPC).
    fn set_log_stream_paused(&self, _paused: bool) {}

    fn subscribe_proxy_updates(&self) -> BoxStream<'static, ()> {
        Box::pin(futures::stream::pending())
    }

    /// Enable/disable a rule by index (Concord & Mihomo). Default: unsupported.
    fn set_rule_disabled(
        &self,
        _index: usize,
        _disabled: bool,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async {
            Err(CoreError::Unsupported(
                "rule disable not supported by this backend".into(),
            ))
        })
    }

    /// Flush DNS cache. Default: unsupported.
    fn flush_dns_cache(&self) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async {
            Err(CoreError::Unsupported(
                "DNS cache flush not supported by this backend".into(),
            ))
        })
    }

    /// Flush fake-IP cache. Default: unsupported.
    fn flush_fake_ip_cache(&self) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async {
            Err(CoreError::Unsupported(
                "fake-ip cache flush not supported by this backend".into(),
            ))
        })
    }

    /// Run a DNS query through the core's resolver (Concord). Default: unsupported.
    fn query_dns(
        &self,
        _name: &str,
        _qtype: &str,
    ) -> BoxFuture<'_, Result<Vec<crate::models::DnsRecord>, CoreError>> {
        Box::pin(async {
            Err(CoreError::Unsupported(
                "DNS query diagnostics not supported by this backend".into(),
            ))
        })
    }

    /// Trigger provider health check (Concord & Mihomo). Default: unsupported.
    fn healthcheck_provider(&self, _name: String) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async {
            Err(CoreError::Unsupported(
                "provider health check not supported by this backend".into(),
            ))
        })
    }

    /// Current Tailscale node status (Concord `mesh.status`).
    fn tailscale_status(&self) -> BoxFuture<'_, Result<crate::config::TailscaleStatus, CoreError>> {
        Box::pin(async {
            Err(CoreError::Unsupported(
                "tailscale status not supported".into(),
            ))
        })
    }

    /// Stream of Tailscale node status snapshots (Concord `mesh.watch`).
    fn tailscale_watch(&self) -> BoxStream<'static, crate::config::TailscaleStatus> {
        Box::pin(futures::stream::empty())
    }

    /// Re-apply login (ask for a fresh login URL when interactive login is needed).
    fn tailscale_login(&self) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async {
            Err(CoreError::Unsupported(
                "tailscale login not supported".into(),
            ))
        })
    }

    /// Logout from the tailnet and forget saved login state.
    fn tailscale_logout(&self) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async {
            Err(CoreError::Unsupported(
                "tailscale logout not supported".into(),
            ))
        })
    }

    /// Ping a tailnet peer address, returning `(latency_ms, path_label, via)`.
    fn tailscale_ping(
        &self,
        _addr: String,
    ) -> BoxFuture<'_, Result<(u64, String, String), CoreError>> {
        Box::pin(async {
            Err(CoreError::Unsupported(
                "tailscale ping not supported".into(),
            ))
        })
    }

    /// Apply updated Tailscale settings to the running kernel without restarting it.
    /// On failure the caller is notified with an error.
    fn tailscale_apply_prefs(
        &self,
        _prefs: crate::config::TailscalePreferences,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async {
            Err(CoreError::Unsupported(
                "tailscale apply not supported".into(),
            ))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptExecutionOutput {
    pub config_json: String,
    pub console_logs: Vec<String>,
}

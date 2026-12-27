use crate::client::MihomoClient;
use rclash_core::models::CoreEndpoint;
use rclash_core::{BackendCapabilities, CoreError};
use std::sync::Arc;

/// Phase 1 `CoreBackend` implementation backed by an external Mihomo controller.
pub struct ExternalCoreBackend {
    client: Arc<MihomoClient>,
    capabilities: BackendCapabilities,
}

impl ExternalCoreBackend {
    pub fn new(endpoint: CoreEndpoint) -> Result<Self, CoreError> {
        let capabilities = BackendCapabilities::for_external_endpoint(&endpoint);
        let client = Arc::new(MihomoClient::new(endpoint)?);
        Ok(Self {
            client,
            capabilities,
        })
    }

    pub fn client(&self) -> &Arc<MihomoClient> {
        &self.client
    }
}

/// Both backends forward every call to their `MihomoClient`; only capabilities differ.
macro_rules! forward_core_backend {
    ($backend:ty $(, $tail_mod:ident)?) => {
        const _: () = {
            use futures::future::BoxFuture;
            use futures::stream::BoxStream;
            use rclash_core::models::{
                ConnectionSnapshot, CoreConfig, CoreConfigPatch, CoreEndpoint, CoreVersion,
                LogEntry, LogLevel, MemorySample, ProxiesSnapshot, ProxyProvider, RuleEntry,
                RuleProvider, TrafficSample,
            };
            use rclash_core::traits::CoreBackend;
            use rclash_core::{BackendCapabilities, CoreError};
            use std::collections::BTreeMap;

            impl CoreBackend for $backend {
                fn capabilities(&self) -> BackendCapabilities {
                    self.capabilities
                }

                fn endpoint(&self) -> Option<&CoreEndpoint> {
                    Some(self.client.endpoint())
                }

                fn get_version(&self) -> BoxFuture<'_, Result<CoreVersion, CoreError>> {
                    Box::pin(self.client.get_version())
                }

                fn get_configs(&self) -> BoxFuture<'_, Result<CoreConfig, CoreError>> {
                    Box::pin(self.client.get_configs())
                }

                fn patch_configs(
                    &self,
                    patch: CoreConfigPatch,
                ) -> BoxFuture<'_, Result<(), CoreError>> {
                    Box::pin(async move { self.client.patch_configs(&patch).await })
                }

                fn get_proxies(&self) -> BoxFuture<'_, Result<ProxiesSnapshot, CoreError>> {
                    Box::pin(self.client.get_proxies())
                }

                fn select_proxy(
                    &self,
                    group: String,
                    node: String,
                ) -> BoxFuture<'_, Result<(), CoreError>> {
                    Box::pin(async move { self.client.select_proxy(&group, &node).await })
                }

                fn test_group_delay(
                    &self,
                    group: String,
                    url: String,
                    timeout_ms: u32,
                ) -> BoxFuture<'_, Result<BTreeMap<String, u32>, CoreError>> {
                    Box::pin(
                        async move { self.client.test_group_delay(&group, &url, timeout_ms).await },
                    )
                }

                fn test_proxy_delay(
                    &self,
                    name: String,
                    url: String,
                    timeout_ms: u32,
                ) -> BoxFuture<'_, Result<u32, CoreError>> {
                    Box::pin(
                        async move { self.client.test_proxy_delay(&name, &url, timeout_ms).await },
                    )
                }

                fn get_proxy_providers(
                    &self,
                ) -> BoxFuture<'_, Result<Vec<ProxyProvider>, CoreError>> {
                    Box::pin(self.client.get_proxy_providers())
                }

                fn refresh_proxy_provider(
                    &self,
                    name: String,
                ) -> BoxFuture<'_, Result<(), CoreError>> {
                    Box::pin(async move { self.client.refresh_proxy_provider(&name).await })
                }

                fn get_connections(&self) -> BoxFuture<'_, Result<ConnectionSnapshot, CoreError>> {
                    Box::pin(self.client.get_connections())
                }

                fn close_connection(&self, id: String) -> BoxFuture<'_, Result<(), CoreError>> {
                    Box::pin(async move { self.client.close_connection(&id).await })
                }

                fn close_all_connections(&self) -> BoxFuture<'_, Result<(), CoreError>> {
                    Box::pin(self.client.close_all_connections())
                }

                fn get_rules(&self) -> BoxFuture<'_, Result<Vec<RuleEntry>, CoreError>> {
                    Box::pin(self.client.get_rules())
                }

                fn get_rule_providers(
                    &self,
                ) -> BoxFuture<'_, Result<Vec<RuleProvider>, CoreError>> {
                    Box::pin(self.client.get_rule_providers())
                }

                fn refresh_rule_provider(
                    &self,
                    name: String,
                ) -> BoxFuture<'_, Result<(), CoreError>> {
                    Box::pin(async move { self.client.refresh_rule_provider(&name).await })
                }

                fn subscribe_traffic(
                    &self,
                ) -> BoxStream<'static, Result<TrafficSample, CoreError>> {
                    self.client.subscribe_traffic()
                }

                fn subscribe_memory(&self) -> BoxStream<'static, Result<MemorySample, CoreError>> {
                    self.client.subscribe_memory()
                }

                fn subscribe_connections(
                    &self,
                ) -> BoxStream<'static, Result<ConnectionSnapshot, CoreError>> {
                    self.client.subscribe_connections()
                }

                fn set_rule_disabled(
                    &self,
                    index: usize,
                    disabled: bool,
                ) -> BoxFuture<'_, Result<(), CoreError>> {
                    Box::pin(async move { self.client.set_rule_disabled(index, disabled).await })
                }

                fn flush_dns_cache(&self) -> BoxFuture<'_, Result<(), CoreError>> {
                    Box::pin(async move { self.client.flush_dns_cache().await })
                }

                fn flush_fake_ip_cache(&self) -> BoxFuture<'_, Result<(), CoreError>> {
                    Box::pin(async move { self.client.flush_fake_ip_cache().await })
                }

                fn query_dns(
                    &self,
                    name: &str,
                    qtype: &str,
                ) -> BoxFuture<'_, Result<Vec<rclash_core::models::DnsRecord>, CoreError>> {
                    let n = name.to_owned();
                    let q = qtype.to_owned();
                    Box::pin(async move { self.client.query_dns(&n, &q).await })
                }

                fn healthcheck_provider(
                    &self,
                    name: String,
                ) -> BoxFuture<'_, Result<(), CoreError>> {
                    Box::pin(async move { self.client.healthcheck_provider(&name).await })
                }

                fn subscribe_logs(
                    &self,
                    level: LogLevel,
                ) -> BoxStream<'static, Result<LogEntry, CoreError>> {
                    self.client.subscribe_logs(level)
                }

                ts_methods!{self $(, $tail_mod)?}
            }
        };
    };
}
#[allow(unused_imports)]
pub(crate) use forward_core_backend;

forward_core_backend!(ExternalCoreBackend);

/// Active application view state governing the 4-state WebSocket & polling matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamViewMode {
    WindowClosed { keep_traffic_for_menubar: bool },
    HomeActive,
    ProxiesActive,
    ConnectionsActive,
    LogsActive,
    OtherActive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StreamPlan {
    pub traffic_ws: bool,
    pub memory_ws: bool,
    pub home_connections_poll_3s: bool,
    pub connections_ws: bool,
    pub logs_ws: bool,
}

impl StreamViewMode {
    pub fn for_page(page: rclash_core::navigation::NavPage) -> Self {
        use rclash_core::navigation::NavPage;
        match page {
            NavPage::Home => Self::HomeActive,
            NavPage::Proxies => Self::ProxiesActive,
            NavPage::Connections => Self::ConnectionsActive,
            NavPage::Logs => Self::LogsActive,
            _ => Self::OtherActive,
        }
    }
}

impl StreamPlan {
    pub fn for_mode(mode: StreamViewMode) -> Self {
        match mode {
            StreamViewMode::WindowClosed {
                keep_traffic_for_menubar,
            } => Self {
                traffic_ws: keep_traffic_for_menubar,
                memory_ws: false,
                home_connections_poll_3s: false,
                connections_ws: false,
                logs_ws: false,
            },
            StreamViewMode::HomeActive => Self {
                traffic_ws: true,
                memory_ws: true,
                home_connections_poll_3s: true,
                connections_ws: false,
                logs_ws: false,
            },
            StreamViewMode::ProxiesActive | StreamViewMode::OtherActive => Self {
                traffic_ws: true,
                memory_ws: false,
                home_connections_poll_3s: false,
                connections_ws: false,
                logs_ws: false,
            },
            StreamViewMode::ConnectionsActive => Self {
                traffic_ws: true,
                memory_ws: false,
                home_connections_poll_3s: false,
                connections_ws: true,
                logs_ws: false,
            },
            StreamViewMode::LogsActive => Self {
                traffic_ws: true,
                memory_ws: false,
                home_connections_poll_3s: false,
                connections_ws: false,
                logs_ws: true,
            },
        }
    }

    pub fn active_ws_count(&self) -> usize {
        [
            self.traffic_ws,
            self.memory_ws,
            self.connections_ws,
            self.logs_ws,
        ]
        .into_iter()
        .filter(|&on| on)
        .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_plan_suspends_all_ws_when_window_closed_without_menubar_speed() {
        let plan = StreamPlan::for_mode(StreamViewMode::WindowClosed {
            keep_traffic_for_menubar: false,
        });
        assert_eq!(plan.active_ws_count(), 0);
        assert!(!plan.home_connections_poll_3s);

        let menubar_plan = StreamPlan::for_mode(StreamViewMode::WindowClosed {
            keep_traffic_for_menubar: true,
        });
        assert_eq!(menubar_plan.active_ws_count(), 1);
        assert!(menubar_plan.traffic_ws);

        let home_plan = StreamPlan::for_mode(StreamViewMode::HomeActive);
        assert!(home_plan.traffic_ws && home_plan.memory_ws && home_plan.home_connections_poll_3s);
        assert!(!home_plan.connections_ws && !home_plan.logs_ws);
    }
}

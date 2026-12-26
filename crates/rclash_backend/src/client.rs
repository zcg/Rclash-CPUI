use crate::streams::throttle_frames;
use crate::transport::MihomoTransport;
use bytes::Bytes;
use futures::stream::{self, BoxStream, StreamExt};
use hyper::Method;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use rclash_core::models::{
    ConnectionSnapshot, CoreConfig, CoreConfigPatch, CoreEndpoint, CoreVersion, LogEntry, LogLevel,
    MemorySample, ProxiesSnapshot, ProxyItem, ProxyProvider, RuleEntry, RuleProvider,
    TrafficSample,
};
use rclash_core::url_encode::encode_path_segment;
use rclash_core::CoreError;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Deserialize)]
struct ProxiesResponse {
    #[serde(default)]
    proxies: BTreeMap<String, ProxyItem>,
}

#[derive(Deserialize)]
struct ProxyProvidersResponse {
    #[serde(default)]
    providers: BTreeMap<String, ProxyProvider>,
}

#[derive(Deserialize)]
struct RulesResponse {
    #[serde(default)]
    rules: Vec<RuleEntry>,
}

#[derive(Deserialize)]
struct RuleProvidersResponse {
    #[serde(default)]
    providers: BTreeMap<String, RuleProvider>,
}

#[derive(Deserialize)]
struct DelayResponse {
    delay: u32,
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// High-level Mihomo REST + WebSocket client built on `MihomoTransport`.
pub struct MihomoClient {
    transport: Arc<MihomoTransport>,
}

impl MihomoClient {
    pub fn new(endpoint: CoreEndpoint) -> Result<Self, CoreError> {
        Ok(Self {
            transport: Arc::new(MihomoTransport::new(endpoint)?),
        })
    }

    pub fn endpoint(&self) -> &CoreEndpoint {
        self.transport.endpoint()
    }

    pub fn transport(&self) -> &MihomoTransport {
        &self.transport
    }

    pub async fn get_version(&self) -> Result<CoreVersion, CoreError> {
        let bytes = self
            .transport
            .request(Method::GET, "/version", None)
            .await?;
        serde_json::from_slice(&bytes).map_err(|e| CoreError::Serialization(e.to_string()))
    }

    pub async fn get_configs(&self) -> Result<CoreConfig, CoreError> {
        let bytes = self
            .transport
            .request(Method::GET, "/configs", None)
            .await?;
        serde_json::from_slice(&bytes).map_err(|e| CoreError::Serialization(e.to_string()))
    }

    pub async fn patch_configs(&self, patch: &CoreConfigPatch) -> Result<(), CoreError> {
        let body =
            serde_json::to_vec(patch).map_err(|e| CoreError::Serialization(e.to_string()))?;
        self.transport
            .request(Method::PATCH, "/configs", Some(body))
            .await?;
        Ok(())
    }

    pub async fn get_proxies(&self) -> Result<ProxiesSnapshot, CoreError> {
        let bytes = self
            .transport
            .request(Method::GET, "/proxies", None)
            .await?;
        let resp: ProxiesResponse =
            serde_json::from_slice(&bytes).map_err(|e| CoreError::Serialization(e.to_string()))?;
        Ok(ProxiesSnapshot::from_mihomo_map(resp.proxies))
    }

    pub async fn select_proxy(&self, group: &str, node: &str) -> Result<(), CoreError> {
        let path = format!("/proxies/{}", encode_path_segment(group));
        let body = serde_json::to_vec(&serde_json::json!({ "name": node }))
            .map_err(|e| CoreError::Serialization(e.to_string()))?;
        self.transport
            .request(Method::PUT, &path, Some(body))
            .await?;
        Ok(())
    }

    pub async fn test_group_delay(
        &self,
        group: &str,
        url: &str,
        timeout_ms: u32,
    ) -> Result<BTreeMap<String, u32>, CoreError> {
        let encoded_url = utf8_percent_encode(url, NON_ALPHANUMERIC).to_string();
        let path = format!(
            "/group/{}/delay?url={encoded_url}&timeout={timeout_ms}",
            encode_path_segment(group)
        );
        let bytes = self.transport.request(Method::GET, &path, None).await?;
        serde_json::from_slice(&bytes).map_err(|e| CoreError::Serialization(e.to_string()))
    }

    pub async fn test_proxy_delay(
        &self,
        name: &str,
        url: &str,
        timeout_ms: u32,
    ) -> Result<u32, CoreError> {
        let encoded_url = utf8_percent_encode(url, NON_ALPHANUMERIC).to_string();
        let path = format!(
            "/proxies/{}/delay?url={encoded_url}&timeout={timeout_ms}",
            encode_path_segment(name)
        );
        let bytes = self.transport.request(Method::GET, &path, None).await?;
        let resp: DelayResponse =
            serde_json::from_slice(&bytes).map_err(|e| CoreError::Serialization(e.to_string()))?;
        Ok(resp.delay)
    }

    pub async fn get_proxy_providers(&self) -> Result<Vec<ProxyProvider>, CoreError> {
        let bytes = self
            .transport
            .request(Method::GET, "/providers/proxies", None)
            .await?;
        let resp: ProxyProvidersResponse =
            serde_json::from_slice(&bytes).map_err(|e| CoreError::Serialization(e.to_string()))?;
        Ok(resp
            .providers
            .into_iter()
            .map(|(k, mut v)| {
                if v.name.is_empty() {
                    v.name = k;
                }
                v
            })
            .collect())
    }

    pub async fn set_rule_disabled(&self, index: usize, disabled: bool) -> Result<(), CoreError> {
        let body = serde_json::to_vec(&serde_json::json!({ index.to_string(): disabled }))
            .map_err(|e| CoreError::Serialization(e.to_string()))?;
        self.transport
            .request(Method::PATCH, "/rules/disable", Some(body))
            .await?;
        Ok(())
    }

    pub async fn flush_dns_cache(&self) -> Result<(), CoreError> {
        self.transport
            .request(Method::POST, "/cache/dns/flush", Some(Vec::new()))
            .await?;
        Ok(())
    }

    pub async fn flush_fake_ip_cache(&self) -> Result<(), CoreError> {
        self.transport
            .request(Method::POST, "/cache/fakeip/flush", Some(Vec::new()))
            .await?;
        Ok(())
    }

    pub async fn query_dns(
        &self,
        name: &str,
        qtype: &str,
    ) -> Result<Vec<rclash_core::models::DnsRecord>, CoreError> {
        let mut enc = String::new();
        for b in name.as_bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') {
                enc.push(*b as char);
            } else {
                enc.push_str(&format!("%{:02X}", b));
            }
        }
        let qt = if qtype.trim().is_empty() {
            "A"
        } else {
            qtype.trim()
        };
        let path = format!("/dns/query?name={enc}&type={qt}");
        let bytes = self.transport.request(Method::GET, &path, None).await?;
        #[derive(serde::Deserialize)]
        struct DnsRecordWire {
            #[serde(default)]
            data: String,
            #[serde(rename = "TTL", alias = "ttl", default)]
            ttl: u32,
        }
        #[derive(serde::Deserialize)]
        struct DnsQueryResponse {
            #[serde(rename = "Answer", alias = "answers", default)]
            answers: Vec<DnsRecordWire>,
        }
        let parsed: DnsQueryResponse =
            serde_json::from_slice(&bytes).map_err(|e| CoreError::Serialization(e.to_string()))?;
        Ok(parsed
            .answers
            .into_iter()
            .map(|w| rclash_core::models::DnsRecord {
                data: w.data,
                ttl: w.ttl,
                ..Default::default()
            })
            .collect())
    }

    pub async fn healthcheck_provider(&self, name: &str) -> Result<(), CoreError> {
        let path = format!(
            "/providers/proxies/{}/healthcheck",
            encode_path_segment(name)
        );
        self.transport.request(Method::GET, &path, None).await?;
        Ok(())
    }

    pub async fn refresh_proxy_provider(&self, name: &str) -> Result<(), CoreError> {
        let path = format!("/providers/proxies/{}", encode_path_segment(name));
        self.transport.request(Method::PUT, &path, None).await?;
        Ok(())
    }

    pub async fn get_connections(&self) -> Result<ConnectionSnapshot, CoreError> {
        let bytes = self
            .transport
            .request(Method::GET, "/connections", None)
            .await?;
        serde_json::from_slice(&bytes).map_err(|e| CoreError::Serialization(e.to_string()))
    }

    pub async fn close_connection(&self, id: &str) -> Result<(), CoreError> {
        let path = format!("/connections/{}", encode_path_segment(id));
        self.transport.request(Method::DELETE, &path, None).await?;
        Ok(())
    }

    pub async fn close_all_connections(&self) -> Result<(), CoreError> {
        self.transport
            .request(Method::DELETE, "/connections", None)
            .await?;
        Ok(())
    }

    pub async fn get_rules(&self) -> Result<Vec<RuleEntry>, CoreError> {
        let bytes = self.transport.request(Method::GET, "/rules", None).await?;
        let resp: RulesResponse =
            serde_json::from_slice(&bytes).map_err(|e| CoreError::Serialization(e.to_string()))?;
        Ok(resp.rules)
    }

    pub async fn get_rule_providers(&self) -> Result<Vec<RuleProvider>, CoreError> {
        let bytes = self
            .transport
            .request(Method::GET, "/providers/rules", None)
            .await?;
        let resp: RuleProvidersResponse =
            serde_json::from_slice(&bytes).map_err(|e| CoreError::Serialization(e.to_string()))?;
        Ok(resp
            .providers
            .into_iter()
            .map(|(k, mut v)| {
                if v.name.is_empty() {
                    v.name = k;
                }
                v
            })
            .collect())
    }

    pub async fn refresh_rule_provider(&self, name: &str) -> Result<(), CoreError> {
        let path = format!("/providers/rules/{}", encode_path_segment(name));
        self.transport.request(Method::PUT, &path, None).await?;
        Ok(())
    }

    pub fn subscribe_traffic(&self) -> BoxStream<'static, Result<TrafficSample, CoreError>> {
        self.ws_frames("/traffic")
            .map(|frame| {
                let mut sample: TrafficSample = decode_frame(frame)?;
                sample.timestamp_secs = now_unix_secs();
                Ok(sample)
            })
            .boxed()
    }

    pub fn subscribe_memory(&self) -> BoxStream<'static, Result<MemorySample, CoreError>> {
        self.ws_frames("/memory").map(decode_frame).boxed()
    }

    pub fn subscribe_connections(
        &self,
    ) -> BoxStream<'static, Result<ConnectionSnapshot, CoreError>> {
        // Discard superseded frames before allocating connection records and metadata.
        throttle_frames(self.ws_frames("/connections"))
            .map(decode_frame)
            .boxed()
    }

    pub fn subscribe_logs(
        &self,
        level: LogLevel,
    ) -> BoxStream<'static, Result<LogEntry, CoreError>> {
        let path = format!("/logs?level={}", level.as_mihomo_str());
        self.ws_frames(&path)
            .map(|frame| {
                let mut entry: LogEntry = decode_frame(frame)?;
                entry.timestamp_secs = now_unix_secs();
                Ok(entry)
            })
            .boxed()
    }

    fn ws_frames(&self, path: &str) -> BoxStream<'static, Result<Bytes, CoreError>> {
        let subscription = Subscription {
            transport: self.transport.clone(),
            path: path.to_owned(),
            socket: None,
            retries: 0,
        };
        stream::unfold(Some(subscription), |state| async move {
            let mut sub = state?;
            loop {
                let error = match &mut sub.socket {
                    None => match sub.transport.connect_ws(&sub.path).await {
                        Ok(ws) => {
                            sub.socket = Some((ws, Instant::now()));
                            continue;
                        }
                        Err(error) => error,
                    },
                    Some((ws, since)) => {
                        let frame = ws.next().await;
                        if since.elapsed() >= Duration::from_secs(30) {
                            sub.retries = 0;
                        }
                        match frame {
                            Some(Ok(frame)) => return Some((Ok(frame), Some(sub))),
                            Some(Err(error)) => error,
                            None => CoreError::Transport("websocket closed".into()),
                        }
                    }
                };
                sub.socket = None;
                let Some(delay) = retry_delay(&error, sub.retries) else {
                    return Some((Err(error), None));
                };
                sub.retries += 1;
                tokio::time::sleep(delay).await;
            }
        })
        .boxed()
    }
}

// The stream owns the socket and the retry wait. Dropping it cancels both.
struct Subscription {
    transport: Arc<MihomoTransport>,
    path: String,
    socket: Option<(BoxStream<'static, Result<Bytes, CoreError>>, Instant)>,
    retries: u32,
}

fn retry_delay(error: &CoreError, retries: u32) -> Option<Duration> {
    match error {
        CoreError::Transport(_) | CoreError::Io(_) if retries < 5 => {
            Some(Duration::from_millis(250 << retries))
        }
        _ => None,
    }
}

fn decode_frame<T: serde::de::DeserializeOwned>(
    frame: Result<Bytes, CoreError>,
) -> Result<T, CoreError> {
    let bytes = frame?;
    serde_json::from_slice(&bytes).map_err(|e| CoreError::Serialization(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_retries_are_bounded_and_skip_auth_failures() {
        let lost = CoreError::Transport("closed".into());
        assert_eq!(retry_delay(&lost, 0), Some(Duration::from_millis(250)));
        assert_eq!(retry_delay(&lost, 4), Some(Duration::from_secs(4)));
        assert_eq!(retry_delay(&lost, 5), None);
        assert_eq!(retry_delay(&CoreError::Unauthorized, 0), None);
    }

    #[test]
    fn last_delay_including_timeout_wins() {
        let response: ProxiesResponse = serde_json::from_str(
            r#"{
            "proxies": {
                "a": {"history": [{"delay": 5}, {"delay": 9}]},
                "b": {"history": [{"delay": 5}, {"delay": 0}]},
                "c": {"history": []}, "d": {"history": null}, "e": {}
            }
        }"#,
        )
        .unwrap();
        assert_eq!(response.proxies["a"].delay, Some(9));
        for key in ["b", "c", "d", "e"] {
            assert_eq!(response.proxies[key].delay, None);
        }
    }

    #[test]
    fn connection_fields_preserve_wire_names_and_nullable_chains() {
        let snapshot: ConnectionSnapshot = serde_json::from_str(
            r#"{"connections":[
            {"metadata":{"network":"tcp","type":"HTTPS","destinationIP":"::1","sourcePort":"443"},
             "chains":["节点", "Proxy"],"rulePayload":"example.com"},
            {"metadata":{"host":"a-very-long-host-name.example.org"},"chains":null}
        ]}"#,
        )
        .unwrap();
        let first = &snapshot.connections[0];
        assert_eq!(first.metadata.conn_type, "HTTPS");
        assert_eq!(first.metadata.destination_ip, "::1");
        assert_eq!(first.metadata.source_port, "443");
        assert!(!first.metadata.network.is_heap_allocated());
        assert!(!first.rule_payload.is_heap_allocated());
        assert_eq!(first.chains.join(" → "), "节点 → Proxy");
        assert!(snapshot.connections[1].chains.is_empty());
        assert_eq!(
            snapshot.connections[1].metadata.host,
            "a-very-long-host-name.example.org"
        );
        let json = serde_json::to_vec(&snapshot).unwrap();
        assert_eq!(
            serde_json::from_slice::<ConnectionSnapshot>(&json).unwrap(),
            snapshot
        );
    }

    #[test]
    fn rule_fields_inline_short_labels_and_preserve_long_utf8_text() {
        let response: RulesResponse = serde_json::from_str(
            r#"{"rules":[
            {"type":"DOMAIN-SUFFIX","payload":"example.com","proxy":"DIRECT","size":1},
            {"type":"MATCH","proxy":"香港节点组 · 自动选择很长的名字"}, {}
        ]}"#,
        )
        .unwrap();
        let rule = &response.rules[0];
        assert!(!rule.rule_type.is_heap_allocated());
        assert!(!rule.proxy.is_heap_allocated());
        assert!(!rule.payload.is_heap_allocated());
        assert_eq!(rule.size, Some(1));
        assert_eq!(response.rules[1].proxy, "香港节点组 · 自动选择很长的名字");
        assert_eq!(response.rules[2], RuleEntry::default());
        let json = serde_json::to_vec(&response.rules).unwrap();
        assert_eq!(
            serde_json::from_slice::<Vec<RuleEntry>>(&json).unwrap(),
            response.rules
        );
    }

    #[test]
    fn provider_counts_nodes_without_decoding_their_history() {
        let response: ProxyProvidersResponse = serde_json::from_str(
            r#"{
            "providers": {
                "a": {"proxies": [{"history": [{"delay": 5}]}, {"name": "B"}]},
                "b": {"proxies": null},
                "c": {}
            }
        }"#,
        )
        .unwrap();
        assert_eq!(response.providers["a"].proxy_count, 2);
        assert_eq!(response.providers["b"].proxy_count, 0);
        assert_eq!(response.providers["c"].proxy_count, 0);
    }
}

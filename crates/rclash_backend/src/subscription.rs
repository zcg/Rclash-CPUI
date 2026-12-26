use crate::storage::ProfileStore;
use crate::transport::{system_tls_config, HttpUrl};
use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::client::conn::http1;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;

use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use rclash_core::config::{ProfileIndex, SubscriptionProxyMode};
use rclash_core::models::{Profile, ProfileKind, SubscriptionUserinfo};
use rclash_core::CoreError;
use rustls::pki_types::ServerName;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

const MAX_REDIRECTS: usize = 5;
/// Limits both the wait for response headers and every pause between body chunks.
/// A slow but steady download still completes; a silent server fails instead of hanging.
const STALL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchRoute {
    Direct,
    ViaProxy,
}

#[derive(Debug, Clone)]
pub struct HttpFetchResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    pub route: FetchRoute,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionFetchResult {
    pub yaml: String,
    pub userinfo: Option<SubscriptionUserinfo>,
    pub update_interval_mins: Option<u64>,
    pub suggested_name: Option<String>,
    pub route: FetchRoute,
}

type Sender = http1::SendRequest<Empty<Bytes>>;

fn parse_url(url: &str) -> Result<HttpUrl, CoreError> {
    HttpUrl::parse(url).map_err(|_| CoreError::Validation("Invalid download URL".into()))
}

fn failure(stage: &str, error: &(dyn std::error::Error + 'static)) -> CoreError {
    let mut current = Some(error);
    while let Some(cause) = current {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            let code = io
                .raw_os_error()
                .map(|value| format!(" (OS {value})"))
                .unwrap_or_default();
            let detail = io.to_string();
            let message = if detail.is_empty() || detail == format!("{:?}", io.kind()) {
                format!("{stage}: {:?}{code}", io.kind())
            } else {
                format!("{stage}: {detail}{code}")
            };
            return match io.kind() {
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::TimedOut => {
                    CoreError::InterruptedDownload(message)
                }
                std::io::ErrorKind::InvalidData if stage == "TLS" => {
                    CoreError::Validation("TLS verification failed".into())
                }
                _ => CoreError::Transport(message),
            };
        }
        current = cause.source();
    }
    CoreError::Transport(format!("{stage} failed"))
}

fn proxy_host_port(addr: &str) -> &str {
    addr.trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/')
}

async fn spawn_http1<S>(io: S) -> Result<Sender, CoreError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (tx, conn) = http1::handshake(TokioIo::new(io))
        .await
        .map_err(|e| failure("HTTP handshake", &e))?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    Ok(tx)
}

/// Opens an HTTP `CONNECT` tunnel through a proxy that `stream` is already connected to.
async fn connect_tunnel(stream: &mut TcpStream, url: &HttpUrl) -> Result<(), CoreError> {
    let io_err = |e: std::io::Error| failure("CONNECT", &e);
    let authority = url.authority();
    let request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.map_err(io_err)?;
    // The proxy sends nothing after its reply until the TLS ClientHello, so the
    // buffered reader cannot swallow tunnel bytes.
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await.map_err(io_err)?;
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    if status != 200 {
        return Err(CoreError::HttpStatus {
            status,
            body: "CONNECT rejected".into(),
        });
    }
    loop {
        line.clear();
        if reader.read_line(&mut line).await.map_err(io_err)? == 0 || line.trim().is_empty() {
            return Ok(());
        }
    }
}

/// Turns a connected socket into an HTTP/1.1 sender. With `via_proxy`, `stream` is
/// connected to the proxy: HTTPS is tunnelled and plain HTTP uses an absolute-form target.
async fn handshake(
    url: &HttpUrl,
    mut stream: TcpStream,
    via_proxy: bool,
) -> Result<(Sender, String), CoreError> {
    if !url.is_https {
        let target = if via_proxy {
            format!("http://{}{}", url.host_header(), url.path_and_query)
        } else {
            url.path_and_query.clone()
        };
        return Ok((spawn_http1(stream).await?, target));
    }
    if via_proxy {
        connect_tunnel(&mut stream, url).await?;
    }
    let server_name = ServerName::try_from(url.host.clone())
        .map_err(|_| CoreError::Validation("Invalid TLS host".into()))?;
    let tls = TlsConnector::from(system_tls_config()?)
        .connect(server_name, stream)
        .await
        .map_err(|e| failure("TLS", &e))?;
    Ok((spawn_http1(tls).await?, url.path_and_query.clone()))
}

fn build_request(
    method: Method,
    target: &str,
    url: &HttpUrl,
    user_agent: &str,
) -> Result<Request<Empty<Bytes>>, CoreError> {
    Request::builder()
        .method(method)
        .uri(target)
        .header("Host", url.host_header())
        .header("User-Agent", user_agent)
        .header("Accept", "*/*")
        .header("Connection", "close")
        .body(Empty::new())
        .map_err(|_| CoreError::Validation("Invalid HTTP request".into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyProbeOutcome {
    Ok(u32),
    Failed,
    ProxyUnreachable,
}

/// Probes a target URL through the local HTTP/mixed proxy port so real routing rules apply.
pub async fn probe_url_via_proxy(
    url: &str,
    proxy_addr: &str,
    timeout_ms: u32,
) -> ProxyProbeOutcome {
    let Ok(parsed) = HttpUrl::parse(url) else {
        return ProxyProbeOutcome::Failed;
    };
    let proxy = proxy_host_port(proxy_addr);
    if proxy.is_empty() {
        return ProxyProbeOutcome::ProxyUnreachable;
    }
    let limit = Duration::from_millis(timeout_ms.clamp(500, 15000) as u64);
    let started = Instant::now();
    let probe = async {
        let Ok(stream) = TcpStream::connect(proxy).await else {
            return ProxyProbeOutcome::ProxyUnreachable;
        };
        let method = if parsed.path_and_query.contains("generate_204") {
            Method::GET
        } else {
            Method::HEAD
        };
        let response = async {
            let (mut sender, target) = handshake(&parsed, stream, true).await?;
            let request = build_request(method, &target, &parsed, "Rclash/1.0")?;
            sender
                .send_request(request)
                .await
                .map_err(|e| CoreError::Transport(e.to_string()))
        };
        match response.await {
            Ok(resp) if resp.status().as_u16() < 500 => ProxyProbeOutcome::Ok(
                started.elapsed().as_millis().clamp(1, u32::MAX as u128) as u32,
            ),
            _ => ProxyProbeOutcome::Failed,
        }
    };
    timeout(limit, probe)
        .await
        .unwrap_or(ProxyProbeOutcome::Failed)
}

/// Queries JSON DNS-over-HTTPS against verified endpoints (`1.1.1.1/dns-query`
/// with `application/dns-json` and `dns.alidns.com/resolve`).
async fn doh_resolve(host: &str, port: u16) -> Vec<std::net::SocketAddr> {
    if host.parse::<std::net::IpAddr>().is_ok() {
        return Vec::new();
    }
    let encoded = utf8_percent_encode(host, NON_ALPHANUMERIC).to_string();
    for (url, socket) in [
        (
            format!("https://1.1.1.1/dns-query?name={encoded}&type=A"),
            "1.1.1.1:443",
        ),
        (
            format!("https://dns.alidns.com/resolve?name={encoded}&type=A"),
            "223.5.5.5:443",
        ),
    ] {
        if let Ok(Ok(Some(ips))) =
            tokio::time::timeout(Duration::from_secs(8), doh_query(&url, socket)).await
        {
            let filtered: Vec<std::net::SocketAddr> = ips
                .into_iter()
                .map(|ip| std::net::SocketAddr::new(ip, port))
                .collect();
            if !filtered.is_empty() {
                return filtered;
            }
        }
    }
    Vec::new()
}

/// Performs one DNS-over-HTTPS request over a direct IP connection so it never
/// depends on `get_response` (avoids recursion and system DNS).
async fn doh_query(url: &str, socket: &str) -> Result<Option<Vec<std::net::IpAddr>>, CoreError> {
    let parsed = parse_url(url)?;
    let stream = TcpStream::connect(socket)
        .await
        .map_err(|e| failure("DoH TCP", &e))?;
    let (mut sender, target) = handshake(&parsed, stream, false).await?;
    let response = sender
        .send_request(build_request(
            Method::GET,
            &target,
            &parsed,
            "clash.meta/Rclash",
        )?)
        .await
        .map_err(|e| failure("DoH HTTP", &e))?;
    if response.status().as_u16() != 200 {
        return Ok(None);
    }
    let mut body = response.into_body();
    let mut bytes = Vec::new();
    while let Some(frame) = timeout(STALL_TIMEOUT, body.frame())
        .await
        .map_err(|_| CoreError::Transport("DoH body stalled".into()))?
    {
        let frame = frame.map_err(|e| failure("DoH body", &e))?;
        if let Some(data) = frame.data_ref() {
            bytes.extend_from_slice(data);
        }
    }
    Ok(parse_doh_json(&bytes))
}

fn parse_doh_json(body: &[u8]) -> Option<Vec<std::net::IpAddr>> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    if value.get("Status")?.as_u64()? != 0 {
        return None;
    }
    let answers = value.get("Answer")?.as_array()?;
    Some(
        answers
            .iter()
            .filter(|a| a.get("type").and_then(|t| t.as_u64()) == Some(1))
            .filter_map(|a| a.get("data")?.as_str()?.parse().ok())
            .collect(),
    )
}

/// Sends a GET and returns once the response headers arrive, or fails after `STALL_TIMEOUT`.
pub(crate) async fn get_response(
    url: &str,
    user_agent: &str,
    proxy_addr: Option<&str>,
) -> Result<hyper::Response<hyper::body::Incoming>, CoreError> {
    get_response_with_timeout(url, user_agent, proxy_addr, STALL_TIMEOUT).await
}

pub(crate) async fn get_response_with_timeout(
    url: &str,
    user_agent: &str,
    proxy_addr: Option<&str>,
    header_timeout: Duration,
) -> Result<hyper::Response<hyper::body::Incoming>, CoreError> {
    let parsed = parse_url(url)?;
    let proxy = proxy_addr.map(proxy_host_port).filter(|p| !p.is_empty());
    let response = async {
        let stream = match proxy {
            Some(proxy) => TcpStream::connect(proxy)
                .await
                .map_err(|e| failure("Proxy TCP", &e))?,
            None => {
                let resolved = tokio::net::lookup_host((parsed.host.as_str(), parsed.port)).await;
                let mut addresses: Vec<std::net::SocketAddr> = match resolved {
                    Ok(iter) => iter.collect(),
                    Err(_) => Vec::new(),
                };
                if addresses.is_empty() {
                    addresses = doh_resolve(&parsed.host, parsed.port).await;
                }
                if addresses.is_empty() {
                    return Err(CoreError::Transport(format!(
                        "DNS lookup failed for {}",
                        parsed.host
                    )));
                }
                TcpStream::connect(addresses.as_slice())
                    .await
                    .map_err(|err| failure("TCP", &err))?
            }
        };
        let (mut sender, target) = handshake(&parsed, stream, proxy.is_some()).await?;
        sender
            .send_request(build_request(Method::GET, &target, &parsed, user_agent)?)
            .await
            .map_err(|e| failure("HTTP headers", &e))
    };
    timeout(header_timeout, response)
        .await
        .map_err(|_| CoreError::InterruptedDownload("HTTP request timed out".into()))?
}

async fn send_once_with_timeout(
    url: &str,
    user_agent: &str,
    proxy_addr: Option<&str>,
    header_timeout: Duration,
) -> Result<(StatusCode, BTreeMap<String, String>, Vec<u8>), CoreError> {
    let resp = get_response_with_timeout(url, user_agent, proxy_addr, header_timeout).await?;
    let status = resp.status();
    let mut headers = BTreeMap::new();
    for (k, v) in resp.headers() {
        if let Ok(val) = v.to_str() {
            headers.insert(k.as_str().to_ascii_lowercase(), val.to_string());
        }
    }
    if !status.is_success() {
        return Ok((status, headers, Vec::new()));
    }
    let mut body = resp.into_body();
    let mut bytes = Vec::new();
    while let Some(frame) = timeout(STALL_TIMEOUT, body.frame())
        .await
        .map_err(|_| CoreError::InterruptedDownload("body read stalled".into()))?
    {
        let frame = frame.map_err(|e| failure("HTTP body", &e))?;
        if let Some(data) = frame.data_ref() {
            bytes.extend_from_slice(data);
        }
    }
    Ok((status, headers, bytes))
}

async fn fetch_following_redirects(
    url: &str,
    user_agent: &str,
    proxy_addr: Option<&str>,
    route: FetchRoute,
    header_timeout: Duration,
) -> Result<HttpFetchResponse, CoreError> {
    let mut current = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let (status, headers, body) =
            send_once_with_timeout(&current, user_agent, proxy_addr, header_timeout).await?;
        if matches!(
            status,
            StatusCode::MOVED_PERMANENTLY
                | StatusCode::FOUND
                | StatusCode::SEE_OTHER
                | StatusCode::TEMPORARY_REDIRECT
                | StatusCode::PERMANENT_REDIRECT
        ) {
            if let Some(location) = headers.get("location") {
                if location.starts_with("http://") || location.starts_with("https://") {
                    if current.starts_with("https://") && location.starts_with("http://") {
                        return Err(CoreError::Validation("Insecure redirect".into()));
                    }
                    current = location.clone();
                    continue;
                }
            }
        }

        if !status.is_success() {
            return Err(CoreError::HttpStatus {
                status: status.as_u16(),
                body: "Download rejected".into(),
            });
        }

        return Ok(HttpFetchResponse {
            status: status.as_u16(),
            headers,
            body,
            route,
        });
    }
    Err(CoreError::Transport("too many HTTP redirects".into()))
}

/// Fetches a URL using `SubscriptionProxyMode` (`Direct`, `ViaProxy`, or `AutoFallback`).
pub async fn fetch_url(
    url: &str,
    user_agent: &str,
    proxy_mode: SubscriptionProxyMode,
    proxy_addr: Option<&str>,
) -> Result<HttpFetchResponse, CoreError> {
    let ua = if user_agent.trim().is_empty() {
        "clash.meta/Rclash"
    } else {
        user_agent.trim()
    };

    let proxy = proxy_addr.filter(|addr| !proxy_host_port(addr).is_empty());
    let mut failures = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    let mut retried = false;
    'routes: for route in [FetchRoute::Direct, FetchRoute::ViaProxy] {
        let address = match (route, proxy_mode) {
            (FetchRoute::Direct, SubscriptionProxyMode::ViaProxy)
            | (FetchRoute::ViaProxy, SubscriptionProxyMode::Direct) => continue,
            (FetchRoute::Direct, _) => None,
            (FetchRoute::ViaProxy, _) if proxy.is_some() => proxy,
            (FetchRoute::ViaProxy, SubscriptionProxyMode::ViaProxy) => {
                failures.push("ViaProxy: no proxy address available".to_owned());
                break;
            }
            (FetchRoute::ViaProxy, _) => break,
        };
        loop {
            // Shorter header timeout on Direct first hop so AutoFallback switches quickly instead of stalling 30s.
            let header_to = if proxy_mode == SubscriptionProxyMode::AutoFallback
                && route == FetchRoute::Direct
            {
                Duration::from_secs(12)
            } else {
                STALL_TIMEOUT
            };
            let attempt = fetch_following_redirects(url, ua, address, route, header_to);
            let Ok(result) = tokio::time::timeout_at(deadline, attempt).await else {
                failures.push(format!("{route:?}: download deadline exceeded"));
                break 'routes;
            };
            match result {
                Ok(response) => return Ok(response),
                Err(error) => {
                    failures.push(format!("{route:?}: {error}"));
                    if !retried && matches!(error, CoreError::InterruptedDownload(_)) {
                        retried = true;
                        continue;
                    }
                    if matches!(
                        error,
                        CoreError::Validation(_)
                            | CoreError::HttpStatus {
                                status: 401 | 403 | 407,
                                ..
                            }
                    ) {
                        break 'routes;
                    }
                    break;
                }
            }
        }
    }
    Err(CoreError::Transport(format!(
        "{}. Check network, access and local proxy settings.",
        failures.join(" / ")
    )))
}

/// Fetches and validates remote Mihomo subscription profiles.
#[derive(Debug, Clone, Default)]
pub struct SubscriptionFetcher;

impl SubscriptionFetcher {
    pub fn new() -> Self {
        Self
    }

    pub async fn fetch(
        &self,
        url: &str,
        user_agent: &str,
        proxy_mode: SubscriptionProxyMode,
        proxy_addr: Option<&str>,
    ) -> Result<SubscriptionFetchResult, CoreError> {
        let resp = fetch_url(url, user_agent, proxy_mode, proxy_addr)
            .await
            .map_err(|err| CoreError::Transport(format!("Subscription: {err}")))?;
        let yaml = String::from_utf8(resp.body)
            .map_err(|_| CoreError::Validation("Subscription body is not UTF-8".into()))?;
        let parsed = crate::override_pipeline::parse_profile(&yaml)
            .map_err(|_| CoreError::Validation("Invalid subscription YAML".into()))?;
        // A 200 response may contain a provider's JSON error message.
        if ![
            "proxies",
            "proxy-groups",
            "rules",
            "proxy-providers",
            "rule-providers",
            "listeners",
        ]
        .iter()
        .any(|key| {
            parsed
                .get(*key)
                .is_some_and(|v| v.is_sequence() || v.is_mapping())
        }) {
            return Err(CoreError::Validation(
                "Expected a Clash subscription, received no proxy or rule sections".into(),
            ));
        }

        let userinfo = resp
            .headers
            .get("subscription-userinfo")
            .and_then(|raw| SubscriptionUserinfo::parse_header(raw));
        let update_interval_mins = resp
            .headers
            .get("profile-update-interval")
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .filter(|hours| (1..=8760).contains(hours))
            .map(|hours| hours * 60);
        let suggested_name = resp
            .headers
            .get("content-disposition")
            .and_then(|cd| parse_content_disposition_filename(cd))
            .filter(|name| !name.contains([':', '/', '?', '=', '@']));

        Ok(SubscriptionFetchResult {
            yaml,
            userinfo,
            update_interval_mins,
            suggested_name,
            route: resp.route,
        })
    }
}

impl SubscriptionFetchResult {
    pub fn create_profile(
        self,
        store: &ProfileStore,
        index: &mut ProfileIndex,
        name: &str,
        url: &str,
        user_agent: String,
    ) -> Result<Profile, CoreError> {
        let name = match name.trim() {
            "" => self.suggested_name.as_deref().unwrap_or("Subscription"),
            name => name,
        };
        store.create_subscription_profile(
            index,
            name,
            url,
            &self.yaml,
            self.userinfo,
            self.update_interval_mins,
            Some(user_agent),
        )
    }

    pub fn refresh_profile(
        self,
        store: &ProfileStore,
        index: &mut ProfileIndex,
        profile_id: &str,
        source_url: &str,
    ) -> Result<(), CoreError> {
        self.stage_refresh(store, index, profile_id, source_url)?
            .publish(store, index)?;
        Ok(())
    }

    pub(crate) fn stage_refresh(
        self,
        store: &ProfileStore,
        index: &ProfileIndex,
        profile_id: &str,
        source_url: &str,
    ) -> Result<crate::profile_sync::Candidate, CoreError> {
        let mut staged = index.clone();
        let now = crate::storage::unix_timestamp_str();
        let profile = staged
            .profiles
            .iter_mut()
            .find(|profile| profile.id == profile_id)
            .ok_or_else(|| CoreError::NotFound(format!("profile {profile_id}")))?;
        match &mut profile.kind {
            ProfileKind::Subscription {
                url,
                userinfo,
                update_interval_mins,
                schedule,
                ..
            } if url == source_url => {
                if self.userinfo.is_some() {
                    *userinfo = self.userinfo;
                }
                *update_interval_mins = self.update_interval_mins;
                schedule.checked_at = now.parse().ok();
                schedule.failed_at = None;
                schedule.failures = 0;
            }
            _ => return Err(CoreError::Validation("Subscription source changed".into())),
        }
        let path = store.profile_file_path(profile);
        let dir = store.paths().profiles_dir();
        if !dir.try_exists()? {
            store.ensure_layout()?;
        }
        if path.parent() != Some(dir.as_path()) || !std::fs::symlink_metadata(&dir)?.is_dir() {
            return Err(CoreError::Validation(
                "Invalid subscription directory".into(),
            ));
        }
        let previous = match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => Some(std::fs::read(&path)?),
            Ok(_) => return Err(CoreError::Validation("Invalid subscription file".into())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let changed = previous.as_deref() != Some(self.yaml.as_bytes());
        if changed {
            profile.updated_at = Some(now);
        }
        if changed {
            crate::OverridePipeline::new(store.clone())
                .validate_candidate(&staged, profile_id, &self.yaml)?;
        }
        Ok(crate::profile_sync::Candidate {
            original: index.clone(),
            index: staged,
            yaml: self.yaml,
            id: profile_id.to_owned(),
            changed,
        })
    }
}

fn parse_content_disposition_filename(header: &str) -> Option<String> {
    for part in header.split(';') {
        let trimmed = part.trim();
        if let Some(val) = trimmed.strip_prefix("filename=") {
            let clean = val.trim_matches('"').trim_matches('\'').trim();
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::ProfileStore;
    use rclash_core::config::{AppPaths, ProfileIndex};
    use tokio::net::TcpListener;

    #[test]
    fn failed_index_write_rolls_back_created_and_refreshed_yaml() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(AppPaths {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
        });
        let mut index = ProfileIndex::default();
        let url = "https://example.invalid/sub";
        let old = "mixed-port: 7890\n";
        let sub = store
            .create_subscription_profile(&mut index, "Subscription", url, old, None, Some(30), None)
            .unwrap();
        let before = index.clone();
        // A directory cannot be replaced by the temporary index file.
        let file = store.paths().profiles_file();
        let backup = dir.path().join("backup.toml");
        std::fs::rename(&file, &backup).unwrap();
        std::fs::create_dir(&file).unwrap();
        let orphan = store.paths().profiles_dir().join("prof_local.yaml");
        std::fs::write(&orphan, old).unwrap();
        assert!(store
            .create_local_profile(&mut index, "Local", "new")
            .is_err());
        assert_eq!(index, before);
        assert_eq!(std::fs::read_to_string(orphan).unwrap(), old);
        assert!(!store
            .paths()
            .profiles_dir()
            .join("prof_local_2.yaml")
            .exists());

        let refresh = SubscriptionFetchResult {
            yaml: "mixed-port: 7892\n".into(),
            userinfo: None,
            update_interval_mins: Some(120),
            suggested_name: None,
            route: FetchRoute::Direct,
        };
        assert!(refresh
            .clone()
            .refresh_profile(&store, &mut index, &sub.id, url)
            .is_err());
        assert_eq!(index, before);
        assert_eq!(store.read_profile_yaml(&sub).unwrap(), old);
        let yaml = store.profile_file_path(&sub);
        std::fs::remove_file(&yaml).unwrap();
        assert!(refresh
            .refresh_profile(&store, &mut index, &sub.id, url)
            .is_err());
        assert_eq!(index, before);
        assert!(!yaml.exists());

        std::fs::remove_dir(&file).unwrap();
        std::fs::rename(backup, file).unwrap();
        assert_eq!(store.load_index(), before);
    }

    #[test]
    fn refresh_applies_to_latest_profile_index() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
        };
        let store = ProfileStore::new(paths);
        let mut index = ProfileIndex::default();
        let subscription = store
            .create_subscription_profile(
                &mut index,
                "Subscription",
                "https://example.invalid/sub",
                "mixed-port: 7890\n",
                None,
                None,
                None,
            )
            .unwrap();
        let local = store
            .create_local_profile(&mut index, "Added during download", "mixed-port: 7891\n")
            .unwrap();
        index.active_profile_id = Some(local.id.clone());
        store.save_index(&index).unwrap();

        SubscriptionFetchResult {
            yaml: "mixed-port: 7892\n".into(),
            userinfo: None,
            update_interval_mins: None,
            suggested_name: None,
            route: FetchRoute::Direct,
        }
        .refresh_profile(
            &store,
            &mut index,
            &subscription.id,
            "https://example.invalid/sub",
        )
        .unwrap();

        let saved = store.load_index();
        assert_eq!(saved.profiles.len(), 2);
        assert_eq!(saved.active_profile_id.as_deref(), Some(local.id.as_str()));
        assert_eq!(
            std::fs::read_to_string(store.profile_file_path(&subscription)).unwrap(),
            "mixed-port: 7892\n"
        );
    }

    #[tokio::test]
    async fn probe_returns_proxy_unreachable_when_port_closed() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);

        let out = probe_url_via_proxy(
            "http://example.com/",
            &addr.to_string(),
            // Windows retries loopback connections before reporting refusal.
            5000,
        )
        .await;
        assert_eq!(out, ProxyProbeOutcome::ProxyUnreachable);
    }

    #[tokio::test]
    async fn probe_succeeds_against_local_http_proxy_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut reader = BufReader::new(&mut sock);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                }
                let _ = sock
                    .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                    .await;
            }
        });

        let out = probe_url_via_proxy(
            "http://www.gstatic.com/generate_204",
            &addr.to_string(),
            2000,
        )
        .await;
        let _ = server.await;
        assert!(matches!(out, ProxyProbeOutcome::Ok(ms) if ms >= 1));
    }

    #[tokio::test]
    async fn doh_fallback_resolves_real_domain() {
        let addrs = doh_resolve("dns.alidns.com", 443).await;
        assert!(!addrs.is_empty(), "DoH fallback must return IPs");
        assert!(addrs.iter().all(|a| a.port() == 443));
    }
}

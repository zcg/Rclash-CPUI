use serde::{Deserialize, Deserializer, Serialize, Serializer};
use smol_str::SmolStr;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

/// Deserializes JSON `null` as `T::default()` for resilient Mihomo API parsing.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreEndpoint {
    pub id: String,
    pub name: String,
    pub transport: EndpointTransport,
    pub secret: Option<String>,
    #[serde(default)]
    pub is_auto_discovered: bool,
    #[serde(default)]
    pub is_verge_managed: bool,
    #[serde(default)]
    pub allow_runtime_config_patch: Option<bool>,
}

impl CoreEndpoint {
    pub fn short_label(&self) -> String {
        if !self.name.trim().is_empty() {
            return self.name.clone();
        }
        match &self.transport {
            EndpointTransport::Http { base_url, .. } => base_url.clone(),
            EndpointTransport::UnixSocket { path } => path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("unix.sock")
                .to_string(),
            EndpointTransport::NamedPipe { path } => path.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EndpointTransport {
    Http {
        base_url: String,
        #[serde(default)]
        tls_mode: TlsMode,
    },
    UnixSocket {
        path: PathBuf,
    },
    NamedPipe {
        path: String,
    },
}

impl EndpointTransport {
    /// Returns true iff the endpoint is an HTTP/HTTPS controller on a non-loopback host.
    pub fn is_remote(&self) -> bool {
        match self {
            EndpointTransport::UnixSocket { .. } | EndpointTransport::NamedPipe { .. } => false,
            EndpointTransport::Http { base_url, .. } => {
                let without_scheme = base_url
                    .split_once("://")
                    .map(|(_, rest)| rest)
                    .unwrap_or(base_url);
                let host_port = without_scheme.split('/').next().unwrap_or(without_scheme);
                let host = if let Some(rest) = host_port.strip_prefix('[') {
                    rest.split(']').next().unwrap_or(rest)
                } else {
                    host_port.split(':').next().unwrap_or(host_port)
                };
                !matches!(
                    host.to_ascii_lowercase().as_str(),
                    "127.0.0.1" | "localhost" | "::1" | ""
                )
            }
        }
    }

    pub fn transport_badge(&self) -> &'static str {
        match self {
            EndpointTransport::Http { base_url, .. } => {
                if base_url.to_ascii_lowercase().starts_with("https://") {
                    "HTTPS"
                } else {
                    "HTTP"
                }
            }
            EndpointTransport::UnixSocket { .. } => "UDS",
            EndpointTransport::NamedPipe { .. } => "Pipe",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum TlsMode {
    #[default]
    SystemRoots,
    CustomCaPem {
        pem_path: PathBuf,
    },
    InsecureLan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointDiscoveryState {
    Ready { version: CoreVersion },
    RequiresSecret,
    Unreachable { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredEndpoint {
    pub endpoint: CoreEndpoint,
    pub state: EndpointDiscoveryState,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum EndpointHealth {
    Connected,
    Reconnecting,
    RequiresSecret,
    #[default]
    Disconnected,
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RoutingMode {
    #[default]
    Rule,
    Global,
    Direct,
}

impl RoutingMode {
    pub const ALL: [RoutingMode; 3] = [RoutingMode::Rule, RoutingMode::Global, RoutingMode::Direct];

    /// Wire representation expected by Mihomo `PATCH /configs`.
    pub fn as_mihomo_str(self) -> &'static str {
        match self {
            RoutingMode::Rule => "rule",
            RoutingMode::Global => "global",
            RoutingMode::Direct => "direct",
        }
    }
}

impl Serialize for RoutingMode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_mihomo_str())
    }
}

impl<'de> Deserialize<'de> for RoutingMode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        match s.trim().to_ascii_lowercase().as_str() {
            "rule" => Ok(RoutingMode::Rule),
            "global" => Ok(RoutingMode::Global),
            "direct" => Ok(RoutingMode::Direct),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["rule", "global", "direct"],
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum LogLevel {
    Silent,
    Error,
    Warning,
    #[default]
    Info,
    Debug,
}

impl LogLevel {
    pub const ALL: [LogLevel; 5] = [
        LogLevel::Silent,
        LogLevel::Error,
        LogLevel::Warning,
        LogLevel::Info,
        LogLevel::Debug,
    ];

    pub fn as_mihomo_str(self) -> &'static str {
        match self {
            LogLevel::Silent => "silent",
            LogLevel::Error => "error",
            LogLevel::Warning => "warning",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
        }
    }
}

impl Serialize for LogLevel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_mihomo_str())
    }
}

impl<'de> Deserialize<'de> for LogLevel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        match s.trim().to_ascii_lowercase().as_str() {
            "silent" => Ok(LogLevel::Silent),
            "error" => Ok(LogLevel::Error),
            "warning" | "warn" => Ok(LogLevel::Warning),
            "info" => Ok(LogLevel::Info),
            "debug" | "trace" => Ok(LogLevel::Debug),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["silent", "error", "warning", "info", "debug"],
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TrafficTakeover {
    pub system_proxy: bool,
    pub tun: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CoreVersion {
    pub meta: bool,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct TunConfig {
    pub enable: bool,
    pub device: String,
    pub stack: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct CoreConfig {
    pub mixed_port: u16,
    pub port: u16,
    pub socks_port: u16,
    pub allow_lan: bool,
    pub ipv6: bool,
    pub mode: RoutingMode,
    pub log_level: LogLevel,
    pub tun: Option<TunConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub find_process_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct CoreConfigPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<RoutingMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_lan: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ipv6: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_level: Option<LogLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mixed_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tun: Option<TunConfigPatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub find_process_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct TunConfigPatch {
    pub enable: bool,
}

// Mihomo sends a history array, but only its last reading determines current latency.
fn latest_delay<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    #[derive(Deserialize)]
    struct Reading {
        #[serde(default)]
        delay: u32,
    }

    struct History;
    impl<'de> serde::de::Visitor<'de> for History {
        type Value = Option<u32>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a delay history array or null")
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut last = None;
            while let Some(reading) = seq.next_element::<Reading>()? {
                last = Some(reading.delay);
            }
            Ok(last.filter(|&delay| delay > 0))
        }
    }
    deserializer.deserialize_any(History)
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct ProxyItem {
    pub name: String,
    #[serde(rename = "type")]
    pub proxy_type: String,
    pub now: Option<String>,
    #[serde(deserialize_with = "null_as_default")]
    pub all: Vec<String>,
    #[serde(rename = "history", deserialize_with = "latest_delay")]
    pub delay: Option<u32>,
    pub alive: bool,
    pub udp: bool,
    pub hidden: bool,
    pub icon: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProxyGroup {
    pub name: String,
    pub group_type: String,
    pub now: String,
    pub all: Vec<String>,
    pub hidden: bool,
    pub icon: String,
    pub delay: Option<u32>,
}

impl ProxyGroup {
    pub fn is_selector(&self) -> bool {
        self.group_type.eq_ignore_ascii_case("Selector")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProxyNode {
    pub name: String,
    pub node_type: String,
    pub alive: bool,
    pub udp: bool,
    pub delay: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProxiesSnapshot {
    pub groups: Vec<ProxyGroup>,
    pub nodes: BTreeMap<String, ProxyNode>,
}

const MAX_GROUP_HOPS: usize = 8;

/// The selection path borrows its names from the snapshot and the requested node.
pub struct ResolvedProxy<'a> {
    names: [&'a str; MAX_GROUP_HOPS + 1],
    len: usize,
    pub delay: Option<u32>,
}

impl<'a> ResolvedProxy<'a> {
    pub fn chain(&self) -> &[&'a str] {
        &self.names[..self.len]
    }

    pub fn leaf(&self) -> &'a str {
        self.names[self.len - 1]
    }
}

impl ProxiesSnapshot {
    /// Parses Mihomo `/proxies` JSON map into ordered `ProxyGroup`s and `ProxyNode`s.
    ///
    /// Preserves the group ordering defined in `GLOBAL.all` when present, placing `GLOBAL` last.
    pub fn from_mihomo_map(proxies: BTreeMap<String, ProxyItem>) -> Self {
        let mut nodes = BTreeMap::new();
        let mut group_items = BTreeMap::new();

        for (key, mut item) in proxies {
            if item.name.is_empty() {
                item.name = key.clone();
            }
            let is_group = !item.all.is_empty() || item.now.is_some();
            if is_group {
                group_items.insert(
                    key.clone(),
                    ProxyGroup {
                        name: item.name.clone(),
                        group_type: item.proxy_type.clone(),
                        now: item.now.unwrap_or_default(),
                        all: item.all,
                        hidden: item.hidden,
                        icon: item.icon,
                        delay: item.delay,
                    },
                );
            }
            nodes.insert(
                key,
                ProxyNode {
                    name: item.name,
                    node_type: item.proxy_type,
                    alive: item.alive,
                    udp: item.udp,
                    delay: item.delay,
                },
            );
        }

        let mut groups = Vec::with_capacity(group_items.len());
        let global = group_items.remove("GLOBAL");
        if let Some(global) = &global {
            // Removing on first use skips duplicate and non-group entries in GLOBAL.all.
            groups.extend(global.all.iter().filter_map(|key| group_items.remove(key)));
        }
        groups.extend(group_items.into_values());
        groups.extend(global);
        for group in &mut groups {
            group.delay = nodes.get(&group.now).and_then(|n| n.delay).or(group.delay);
        }

        let mut snapshot = Self { groups, nodes };
        snapshot.recompute_group_delays();
        snapshot
    }

    pub fn resolve_proxy<'a>(&'a self, name: &'a str) -> ResolvedProxy<'a> {
        ProxyResolver {
            snapshot: self,
            groups: None,
        }
        .resolve(name)
    }

    /// Share a borrowed index across a batch. Tiny group lists use the linear path.
    pub fn batch_resolver(&self) -> ProxyResolver<'_> {
        let groups = (self.groups.len() > 8).then(|| {
            let mut index = HashMap::with_capacity(self.groups.len());
            for group in &self.groups {
                // As in iter().find(), the first group with a given name wins.
                index.entry(group.name.as_str()).or_insert(group);
            }
            index
        });
        ProxyResolver {
            snapshot: self,
            groups,
        }
    }

    pub fn resolve_group_chain(&self, group_name: &str) -> Vec<String> {
        self.resolve_proxy(group_name)
            .chain()
            .iter()
            .map(|&name| name.to_owned())
            .collect()
    }

    pub fn resolve_node_delay(&self, name: &str) -> Option<u32> {
        self.resolve_proxy(name).delay
    }

    /// Recomputes every group's `delay` (and matching node entry) from its resolved leaf node.
    pub fn recompute_group_delays(&mut self) {
        let delays: Vec<_> = {
            let resolver = self.batch_resolver();
            self.groups
                .iter()
                .map(|group| resolver.resolve(&group.name).delay)
                .collect()
        };
        for (group, delay) in self.groups.iter_mut().zip(delays) {
            group.delay = delay;
            if let (Some(node), Some(delay)) = (self.nodes.get_mut(&group.name), delay) {
                node.delay = Some(delay);
            }
        }
    }
}

pub struct ProxyResolver<'snapshot> {
    snapshot: &'snapshot ProxiesSnapshot,
    groups: Option<HashMap<&'snapshot str, &'snapshot ProxyGroup>>,
}

impl<'snapshot> ProxyResolver<'snapshot> {
    /// Follow up to eight selections. The deepest available latency wins, with
    /// a node's own measurement taking precedence over its group fallback.
    pub fn resolve<'a>(&self, name: &'a str) -> ResolvedProxy<'a>
    where
        'snapshot: 'a,
    {
        let mut resolved = ResolvedProxy {
            names: [name; MAX_GROUP_HOPS + 1],
            len: 1,
            delay: None,
        };
        // As before, the eighth hop is part of the displayed path but its
        // destination is beyond the latency lookup's depth limit.
        for _ in 0..MAX_GROUP_HOPS {
            let current = resolved.leaf();
            let delay = self.snapshot.nodes.get(current).and_then(|node| node.delay);
            let group = match &self.groups {
                Some(groups) => groups.get(current).copied(),
                None => self.snapshot.groups.iter().find(|g| g.name == current),
            };
            let Some(group) = group else {
                resolved.delay = delay.or(resolved.delay);
                break;
            };
            resolved.delay = delay.or(group.delay).or(resolved.delay);
            let next = group.now.trim();
            if next.is_empty() || resolved.chain().contains(&next) {
                break;
            }
            resolved.names[resolved.len] = next;
            resolved.len += 1;
        }
        resolved
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubscriptionUserinfo {
    #[serde(alias = "Upload")]
    pub upload: u64,
    #[serde(alias = "Download")]
    pub download: u64,
    #[serde(alias = "Total")]
    pub total: u64,
    #[serde(alias = "Expire")]
    pub expire: Option<i64>,
}

impl SubscriptionUserinfo {
    /// Parses HTTP `Subscription-Userinfo` header (e.g. `upload=123; download=456; total=789; expire=1700000000`).
    pub fn parse_header(header: &str) -> Option<Self> {
        let mut info = Self::default();
        let mut found_any = false;
        for part in header.split(';') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                let val_str = v.trim();
                match key.as_str() {
                    "upload" => {
                        if let Ok(n) = val_str.parse::<u64>() {
                            info.upload = n;
                            found_any = true;
                        }
                    }
                    "download" => {
                        if let Ok(n) = val_str.parse::<u64>() {
                            info.download = n;
                            found_any = true;
                        }
                    }
                    "total" => {
                        if let Ok(n) = val_str.parse::<u64>() {
                            info.total = n;
                            found_any = true;
                        }
                    }
                    "expire" => {
                        if let Ok(n) = val_str.parse::<i64>() {
                            info.expire = Some(n);
                            found_any = true;
                        }
                    }
                    _ => {}
                }
            }
        }
        found_any.then_some(info)
    }

    pub fn used_bytes(&self) -> u64 {
        self.upload.saturating_add(self.download)
    }
}

fn proxy_count<'de, D: Deserializer<'de>>(deserializer: D) -> Result<usize, D::Error> {
    // IgnoredAny is zero-sized. Count entries without allocating their fields or a backing array.
    let entries: Vec<serde::de::IgnoredAny> = null_as_default(deserializer)?;
    Ok(entries.len())
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProxyProvider {
    pub name: String,
    pub vehicle_type: String,
    pub updated_at: Option<String>,
    #[serde(rename = "proxies", deserialize_with = "proxy_count")]
    pub proxy_count: usize,
    pub subscription_info: Option<SubscriptionUserinfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RuleProvider {
    pub name: String,
    pub vehicle_type: String,
    pub behavior: String,
    pub updated_at: Option<String>,
    pub rule_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConnectionMetadata {
    pub network: SmolStr,
    #[serde(rename = "type")]
    pub conn_type: SmolStr,
    #[serde(rename = "sourceIP")]
    pub source_ip: SmolStr,
    #[serde(rename = "destinationIP")]
    pub destination_ip: SmolStr,
    pub source_port: SmolStr,
    pub destination_port: SmolStr,
    pub host: SmolStr,
    #[serde(default, alias = "process")]
    pub process: SmolStr,
    #[serde(default, rename = "processPath", alias = "process_path")]
    pub process_path: String,
    pub remote_destination: SmolStr,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionRecord {
    pub id: String,
    pub metadata: ConnectionMetadata,
    pub upload: u64,
    pub download: u64,
    pub start: String,
    #[serde(deserialize_with = "null_as_default")]
    pub chains: Vec<SmolStr>,
    pub rule: SmolStr,
    #[serde(rename = "rulePayload")]
    pub rule_payload: SmolStr,
    #[serde(default, alias = "ruleIndex")]
    pub rule_index: Option<u32>,
    #[serde(default)]
    pub failure: Option<ConnectionFailure>,
    #[serde(default)]
    pub timing: Option<ConnectionTiming>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionFailure {
    pub kind: Option<String>,
    pub message: Option<String>,
}

impl std::fmt::Display for ConnectionFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.kind, &self.message) {
            (Some(k), Some(m)) if !m.is_empty() => write!(f, "{k}: {m}"),
            (Some(k), _) => write!(f, "{k}"),
            (_, Some(m)) => write!(f, "{m}"),
            _ => write!(f, "dial failed"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionTiming {
    pub accepted: Option<i64>,
    #[serde(rename = "dnsStart", alias = "dns_start")]
    pub dns_start: Option<i64>,
    #[serde(rename = "dnsEnd", alias = "dns_end")]
    pub dns_end: Option<i64>,
    #[serde(rename = "routed")]
    pub routed: Option<i64>,
    #[serde(rename = "dialStart", alias = "dial_start")]
    pub dial_start: Option<i64>,
    #[serde(rename = "connected")]
    pub connected: Option<i64>,
    #[serde(rename = "tls")]
    pub tls: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectionStatusFilter {
    #[default]
    Active,
    Closed,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionSortColumn {
    Host,
    Process,
    Network,
    Chain,
    Rule,
    Upload,
    Download,
    Speed,
    DownloadSpeed,
    UploadSpeed,
    Start,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Ascending,
    Descending,
}

/// Live selections follow an ID. A selection made in history stays on the
/// exact occurrence even if the controller reuses that ID in the same second.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionKey {
    pub id: String,
    pub closed_sequence: Option<u64>,
}

impl From<&str> for ConnectionKey {
    fn from(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            closed_sequence: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConnectionRow {
    pub record: ConnectionRecord,
    pub active: bool,
    pub upload_speed: u64,
    pub download_speed: u64,
    pub closed_at_secs: Option<u64>,
    pub closed_sequence: Option<u64>,
}

fn address_label(ip: &str, port: &str) -> String {
    if ip.is_empty() || port.is_empty() {
        return ip.to_owned();
    }
    if ip.contains(':') && !ip.starts_with('[') {
        format!("[{ip}]:{port}")
    } else {
        format!("{ip}:{port}")
    }
}

impl ConnectionRow {
    pub fn key(&self) -> ConnectionKey {
        ConnectionKey {
            id: self.record.id.clone(),
            closed_sequence: self.closed_sequence,
        }
    }

    pub fn process_label(&self) -> String {
        let meta = &self.record.metadata;
        if meta.process_path.is_empty() {
            meta.process.to_string()
        } else if meta.process.is_empty() {
            meta.process_path.clone()
        } else {
            format!("{} ({})", meta.process, meta.process_path)
        }
    }

    pub fn source_label(&self) -> String {
        let meta = &self.record.metadata;
        address_label(&meta.source_ip, &meta.source_port)
    }

    pub fn destination_label(&self) -> String {
        let meta = &self.record.metadata;
        if meta.destination_ip.is_empty() {
            meta.remote_destination.to_string()
        } else {
            address_label(&meta.destination_ip, &meta.destination_port)
        }
    }

    pub fn display_host(&self) -> &str {
        if !self.record.metadata.host.is_empty() {
            &self.record.metadata.host
        } else if !self.record.metadata.destination_ip.is_empty() {
            &self.record.metadata.destination_ip
        } else {
            &self.record.metadata.remote_destination
        }
    }

    pub fn total_speed(&self) -> u64 {
        self.upload_speed.saturating_add(self.download_speed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConnectionSnapshot {
    pub download_total: u64,
    pub upload_total: u64,
    #[serde(deserialize_with = "null_as_default")]
    pub connections: Vec<ConnectionRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleEntry {
    #[serde(rename = "type")]
    pub rule_type: SmolStr,
    pub payload: SmolStr,
    pub proxy: SmolStr,
    pub size: Option<i64>,
    #[serde(default)]
    pub index: Option<usize>,
    #[serde(default)]
    pub extra: Option<RuleExtra>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleExtra {
    pub disabled: bool,
    #[serde(rename = "hitCount")]
    pub hit_count: Option<u64>,
    #[serde(rename = "missCount")]
    pub miss_count: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TrafficSample {
    pub up: u64,
    pub down: u64,
    #[serde(skip_deserializing)]
    pub timestamp_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MemorySample {
    pub inuse: u64,
    pub oslimit: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LogEntry {
    #[serde(rename = "type")]
    pub level: LogLevel,
    pub payload: String,
    #[serde(skip_deserializing)]
    pub timestamp_secs: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubscriptionSchedule {
    pub disabled: bool,
    pub custom_minutes: Option<u64>,
    pub checked_at: Option<u64>,
    pub failed_at: Option<u64>,
    pub failures: u8,
}

impl SubscriptionSchedule {
    pub fn minutes(&self, suggested: Option<u64>) -> Option<u64> {
        if self.disabled {
            return None;
        }
        Some(
            [self.custom_minutes, suggested]
                .into_iter()
                .flatten()
                .find(|minutes| (1..=525600).contains(minutes))
                .unwrap_or(1440),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProfileKind {
    Subscription {
        url: String,
        #[serde(default)]
        update_interval_mins: Option<u64>,
        #[serde(default)]
        schedule: SubscriptionSchedule,
        #[serde(default)]
        user_agent: Option<String>,
        #[serde(default)]
        userinfo: Option<SubscriptionUserinfo>,
    },
    Local {
        file_name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub kind: ProfileKind,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub overrides: Vec<Override>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub proxy_chains: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverrideKind {
    YamlMerge,
    JsScript,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Override {
    pub id: String,
    pub name: String,
    pub kind: OverrideKind,
    pub file_name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeConfig {
    pub path: PathBuf,
    pub profile_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_policy_prefers_valid_custom_period() {
        let mut policy = SubscriptionSchedule::default();
        assert_eq!(policy.minutes(Some(0)), Some(1440));
        assert_eq!(policy.minutes(Some(u64::MAX)), Some(1440));
        policy.custom_minutes = Some(0);
        assert_eq!(policy.minutes(Some(120)), Some(120));
        policy.custom_minutes = Some(30);
        assert_eq!(policy.minutes(Some(120)), Some(30));
        policy.disabled = true;
        assert_eq!(policy.minutes(Some(120)), None);
    }

    fn make_item(
        name: &str,
        proxy_type: &str,
        now: Option<&str>,
        all: Vec<&str>,
        delay: Option<u32>,
    ) -> ProxyItem {
        ProxyItem {
            name: name.to_string(),
            proxy_type: proxy_type.to_string(),
            now: now.map(str::to_string),
            all: all.into_iter().map(str::to_string).collect(),
            delay,
            alive: true,
            udp: true,
            hidden: false,
            icon: String::new(),
        }
    }

    #[test]
    fn connection_labels_keep_process_and_ipv6_addresses_readable() {
        let row = ConnectionRow {
            record: ConnectionRecord {
                metadata: ConnectionMetadata {
                    process: "Safari".into(),
                    process_path: "/Applications/Safari.app".into(),
                    source_ip: "192.0.2.8".into(),
                    source_port: "49152".into(),
                    destination_ip: "2001:db8::8".into(),
                    destination_port: "443".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(row.process_label(), "Safari (/Applications/Safari.app)");
        assert_eq!(row.source_label(), "192.0.2.8:49152");
        assert_eq!(row.destination_label(), "[2001:db8::8]:443");
    }

    #[test]
    fn global_order_uses_map_keys_once_and_keeps_unlisted_groups_sorted() {
        let mut map = BTreeMap::new();
        for name in ["B", "A", "C"] {
            map.insert(
                name.to_owned(),
                make_item(name, "Selector", Some("Leaf"), vec![], None),
            );
        }
        map.insert(
            "D".into(),
            make_item("Alias", "Selector", Some("Leaf"), vec![], None),
        );
        map.insert(
            "Leaf".into(),
            make_item("Leaf", "VLESS", None, vec![], Some(34)),
        );
        map.insert(
            "GLOBAL".into(),
            make_item(
                "GLOBAL",
                "Selector",
                Some("C"),
                vec!["D", "Leaf", "GLOBAL", "C", "D", "missing"],
                None,
            ),
        );
        let snapshot = ProxiesSnapshot::from_mihomo_map(map);
        let names: Vec<_> = snapshot.groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Alias", "C", "A", "B", "GLOBAL"]);
        assert_eq!(snapshot.groups.last().unwrap().delay, Some(34));
    }

    #[test]
    fn resolves_nested_group_chain_and_propagates_leaf_delay() {
        let mut map = BTreeMap::new();
        map.insert(
            "Sanmao".to_string(),
            make_item(
                "Sanmao",
                "Selector",
                Some("Auto"),
                vec!["Auto", "LeafA"],
                None,
            ),
        );
        map.insert(
            "Auto".to_string(),
            make_item(
                "Auto",
                "URLTest",
                Some("LeafA"),
                vec!["LeafA", "LeafB"],
                None,
            ),
        );
        map.insert(
            "LeafA".to_string(),
            make_item("LeafA", "Shadowsocks", None, vec![], Some(142)),
        );
        map.insert(
            "LeafB".to_string(),
            make_item("LeafB", "Shadowsocks", None, vec![], Some(260)),
        );

        let snapshot = ProxiesSnapshot::from_mihomo_map(map);
        assert_eq!(
            snapshot.resolve_group_chain("Sanmao"),
            vec!["Sanmao", "Auto", "LeafA"]
        );
        assert_eq!(snapshot.resolve_node_delay("Sanmao"), Some(142));
        assert_eq!(snapshot.resolve_node_delay("Auto"), Some(142));
        let sanmao = snapshot.groups.iter().find(|g| g.name == "Sanmao").unwrap();
        assert_eq!(sanmao.delay, Some(142));
    }

    #[test]
    fn nested_group_depth_keeps_the_last_hop_and_nearest_available_delay() {
        let mut snapshot = ProxiesSnapshot {
            groups: (0..10)
                .map(|i| ProxyGroup {
                    name: i.to_string(),
                    now: format!(" {} ", i + 1),
                    delay: Some(100 + i),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let resolved = snapshot.resolve_proxy("0");
        assert_eq!(resolved.chain().len(), 9);
        assert_eq!(resolved.leaf(), "8");
        assert_eq!(resolved.delay, Some(107));
        snapshot.groups[7].delay = None;
        assert_eq!(snapshot.resolve_node_delay("0"), Some(106));
        snapshot.nodes.insert(
            "7".into(),
            ProxyNode {
                delay: Some(42),
                ..Default::default()
            },
        );
        assert_eq!(snapshot.resolve_node_delay("0"), Some(42));
    }

    #[test]
    fn indexed_batch_matches_single_lookups_including_aliases_and_cycles() {
        let mut snapshot = ProxiesSnapshot {
            groups: (0..16)
                .map(|i| ProxyGroup {
                    name: i.to_string(),
                    now: ((i + 1) % 16).to_string(),
                    delay: Some(i),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        snapshot.groups[4].now = "2".into();
        snapshot.groups[12].name = "3".into();
        let resolver = snapshot.batch_resolver();
        for group in &snapshot.groups {
            let expected = snapshot.resolve_proxy(&group.name);
            let actual = resolver.resolve(&group.name);
            assert_eq!(actual.chain(), expected.chain());
            assert_eq!(actual.delay, expected.delay);
        }
    }

    #[test]
    fn nested_group_resolution_guards_against_cycles() {
        let mut map = BTreeMap::new();
        map.insert(
            "GroupA".to_string(),
            make_item("GroupA", "Selector", Some("GroupB"), vec!["GroupB"], None),
        );
        map.insert(
            "GroupB".to_string(),
            make_item("GroupB", "Selector", Some("GroupA"), vec!["GroupA"], None),
        );

        let snapshot = ProxiesSnapshot::from_mihomo_map(map);
        assert_eq!(
            snapshot.resolve_group_chain("GroupA"),
            vec!["GroupA", "GroupB"]
        );
        assert_eq!(snapshot.resolve_node_delay("GroupA"), None);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DnsRecord {
    pub name: String,
    pub rtype: u16,
    pub ttl: u32,
    pub data: String,
}

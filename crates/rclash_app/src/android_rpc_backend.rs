//! Process-internal JSON-RPC backend for the embedded Concord core on Android.
//!
//! Uses C-callback FFI (`concord_open_callback` / `concord_send`) — no loopback TCP, no WebSocket.
//! Stream subscriptions register their receiver BEFORE sending the subscribe RPC, so no early
//! event (or the reply itself) can be lost. Dropping a stream cancels it on Concord via `$/cancel`.

#![cfg(target_os = "android")]
#![allow(unsafe_code)]

use crate::android_vpn::ensure_core;
use concord_ffi::{concord_close, concord_open_callback, concord_send};
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use futures::StreamExt;
use rclash_core::capabilities::BackendCapabilities;
use rclash_core::error::CoreError;
use rclash_core::models::{
    ConnectionFailure, ConnectionMetadata, ConnectionRecord, ConnectionSnapshot, ConnectionTiming,
    CoreConfig, CoreConfigPatch, CoreEndpoint, CoreVersion, DnsRecord, LogEntry, LogLevel,
    MemorySample, ProxiesSnapshot, ProxyGroup, ProxyNode, ProxyProvider, RoutingMode, RuleEntry,
    RuleProvider, SubscriptionUserinfo, TrafficSample,
};
use rclash_core::traits::CoreBackend;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

fn rpc_err(msg: impl Into<String>) -> CoreError {
    CoreError::Transport(msg.into())
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

struct PendingReq {
    tx: oneshot::Sender<Result<Value, CoreError>>,
}

struct OpenSubReq {
    reply_tx: oneshot::Sender<Result<Value, CoreError>>,
    events_tx: mpsc::Sender<Value>,
}

struct ClientInner {
    pending: Mutex<HashMap<u64, PendingReq>>,
    stream_reqs: Mutex<HashMap<u64, OpenSubReq>>,
    subs: Mutex<HashMap<u64, (u64, mpsc::Sender<Value>)>>,
    closed: AtomicBool,
}

unsafe extern "C" fn release_ctx(ctx: *mut std::ffi::c_void) {
    if !ctx.is_null() {
        drop(Box::from_raw(ctx as *mut OnceLock<Weak<RpcClient>>));
    }
}

unsafe extern "C" fn deliver_callback(
    ctx: *mut std::ffi::c_void,
    data: *const u8,
    len: usize,
) -> bool {
    if ctx.is_null() || data.is_null() || len == 0 {
        return true;
    }
    let slot = &*(ctx as *const OnceLock<Weak<RpcClient>>);
    let Some(weak) = slot.get() else { return true };
    let Some(client) = weak.upgrade() else {
        return true;
    };
    if client.inner.closed.load(Ordering::SeqCst) {
        return true;
    }
    let bytes = std::slice::from_raw_parts(data, len);
    let Ok(val) = serde_json::from_slice::<Value>(bytes) else {
        return true;
    };
    if let Some(id) = val.get("id").and_then(|v| v.as_u64()) {
        let result = if let Some(err) = val.get("error") {
            Err(rpc_err(
                err.get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("RPC error")
                    .to_owned(),
            ))
        } else {
            Ok(val.get("result").cloned().unwrap_or(Value::Null))
        };
        if let Ok(mut p) = client.inner.pending.lock() {
            if let Some(entry) = p.remove(&id) {
                let _ = entry.tx.send(result);
                return true;
            }
        }
        if let Ok(mut reqs) = client.inner.stream_reqs.lock() {
            if let Some(req) = reqs.remove(&id) {
                if let Ok(v) = &result {
                    if let Some(sub_id) = v.get("sub").and_then(|s| s.as_u64()) {
                        if let Some(snap) = v.get("snapshot") {
                            let _ = req.events_tx.try_send(json!({"__snapshot": snap}));
                        }
                        if let Ok(mut subs) = client.inner.subs.lock() {
                            subs.insert(sub_id, (id, req.events_tx.clone()));
                        }
                    }
                }
                let _ = req.reply_tx.send(result);
            }
        }
    } else if val.get("method").and_then(|m| m.as_str()) == Some("$/event") {
        if let Some(params) = val.get("params") {
            if let Some(sub_id) = params.get("sub").and_then(|s| s.as_u64()) {
                if let Ok(subs) = client.inner.subs.lock() {
                    if let Some((_, tx)) = subs.get(&sub_id) {
                        let _ = tx.try_send(params.clone());
                    }
                }
            }
        }
    }
    true
}

struct RpcClient {
    raw: u64,
    next_id: AtomicU64,
    inner: Arc<ClientInner>,
}

impl RpcClient {
    fn open(rt: &tokio::runtime::Handle) -> Result<Arc<Self>, CoreError> {
        let slot = Box::new(OnceLock::<Weak<RpcClient>>::new());
        let slot_ptr = Box::into_raw(slot);
        let raw = unsafe {
            concord_open_callback(
                deliver_callback,
                slot_ptr as *mut std::ffi::c_void,
                Some(release_ctx),
            )
        };
        if raw == 0 {
            // `concord_open_callback` has already invoked `release_ctx` when it returns 0.
            return Err(rpc_err("concord_open_callback returned 0"));
        }
        let client = Arc::new(RpcClient {
            raw,
            next_id: AtomicU64::new(1),
            inner: Arc::new(ClientInner {
                pending: Mutex::new(HashMap::new()),
                stream_reqs: Mutex::new(HashMap::new()),
                subs: Mutex::new(HashMap::new()),
                closed: AtomicBool::new(false),
            }),
        });
        let _ = unsafe { (*slot_ptr).set(Arc::downgrade(&client)) };
        // Handshake once on this session.
        let _ = rt.block_on(client.call(
            "core.hello",
            json!({
                "protocol": {"min": 1, "max": 1},
                "client": {"name": "rclash-cpui", "version": env!("CARGO_PKG_VERSION")}
            }),
        ))?;
        Ok(client)
    }

    fn send_notification(&self, method: &str, params: Value) {
        if self.inner.closed.load(Ordering::SeqCst) {
            return;
        }
        let body = json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string();
        unsafe {
            concord_send(self.raw, body.as_ptr(), body.len());
        }
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, CoreError> {
        self.call_timeout(method, params, Duration::from_secs(30))
            .await
    }

    async fn call_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CoreError> {
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(rpc_err("RPC session closed"));
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        if let Ok(mut p) = self.inner.pending.lock() {
            p.insert(id, PendingReq { tx });
        } else {
            return Err(rpc_err("pending lock poisoned"));
        }
        let body =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        let sent = unsafe { concord_send(self.raw, body.as_ptr(), body.len()) } != 0;
        if !sent {
            if let Ok(mut p) = self.inner.pending.lock() {
                p.remove(&id);
            }
            return Err(rpc_err(format!("concord_send failed for {method}")));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(rpc_err(format!("RPC channel closed for {method}"))),
            Err(_) => {
                if let Ok(mut p) = self.inner.pending.lock() {
                    p.remove(&id);
                }
                self.send_notification("$/cancel", json!({"id": id}));
                Err(rpc_err(format!("RPC timeout: {method}")))
            }
        }
    }

    /// Opens a push subscription. Receivers are registered in the callback thread BEFORE the
    /// reply future resolves, so events arriving immediately after the reply cannot be dropped.
    /// Snapshot (if any) is delivered on the returned channel first as `{"__snapshot": ...}`.
    async fn open_sub(
        self: &Arc<Self>,
        method: &str,
        params: Value,
    ) -> Result<(SubHandle, mpsc::Receiver<Value>), CoreError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (reply_tx, reply_rx) = oneshot::channel();
        let (events_tx, events_rx) = mpsc::channel(64);
        self.inner
            .stream_reqs
            .lock()
            .map_err(|_| rpc_err("stream_reqs lock"))?
            .insert(
                id,
                OpenSubReq {
                    reply_tx,
                    events_tx,
                },
            );
        let body =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        let sent = unsafe { concord_send(self.raw, body.as_ptr(), body.len()) } != 0;
        if !sent {
            if let Ok(mut m) = self.inner.stream_reqs.lock() {
                m.remove(&id);
            }
            return Err(rpc_err(format!("concord_send failed for {method}")));
        }
        let reply = match tokio::time::timeout(Duration::from_secs(30), reply_rx).await {
            Ok(Ok(Ok(v))) => v,
            Ok(Ok(Err(e))) => return Err(e),
            _ => {
                if let Ok(mut m) = self.inner.stream_reqs.lock() {
                    m.remove(&id);
                }
                self.send_notification("$/cancel", json!({"id": id}));
                return Err(rpc_err(format!("subscription timeout: {method}")));
            }
        };
        let sub_id = reply
            .get("sub")
            .and_then(|s| s.as_u64())
            .ok_or_else(|| rpc_err(format!("missing sub id in {method} reply")))?;
        Ok((
            SubHandle {
                rpc: Arc::clone(self),
                sub_id,
                req_id: id,
            },
            events_rx,
        ))
    }
}

struct SubHandle {
    rpc: Arc<RpcClient>,
    sub_id: u64,
    req_id: u64,
}

impl Drop for SubHandle {
    fn drop(&mut self) {
        if let Ok(mut m) = self.rpc.inner.subs.lock() {
            m.remove(&self.sub_id);
        }
        self.rpc
            .send_notification("$/cancel", json!({"id": self.req_id}));
    }
}

/// Runs one push subscription on the shared session. Re-subscribes automatically on `resync`
/// (Concord ends the stream after resync) or stream end. No periodic polling.
fn spawn_persistent_stream<F>(
    rt: &tokio::runtime::Handle,
    rpc: &Arc<RpcClient>,
    method: &'static str,
    params: Value,
    is_alive: Arc<AtomicBool>,
    on_event: F,
) where
    F: Fn(&[Value], Option<&Value>, &Arc<RpcClient>) + Send + Sync + 'static,
{
    let rpc = Arc::clone(rpc);
    let on_event = Arc::new(on_event);
    rt.spawn(async move {
        let mut backoff_ms = 200u64;
        while is_alive.load(Ordering::SeqCst) && !rpc.inner.closed.load(Ordering::SeqCst) {
            let opened = rpc.open_sub(method, params.clone()).await;
            let Ok((handle, mut rx)) = opened else {
                tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                backoff_ms = (backoff_ms * 2).min(5000);
                continue;
            };
            backoff_ms = 200;
            let mut reopen = false;
            while is_alive.load(Ordering::SeqCst) && !rpc.inner.closed.load(Ordering::SeqCst) {
                match rx.recv().await {
                    Some(msg) => {
                        if let Some(snap) = msg.get("__snapshot") {
                            on_event(&[], Some(snap), &rpc);
                            continue;
                        }
                        rpc.send_notification("$/credit", json!({"sub": handle.sub_id, "n": 1}));
                        if msg.get("resync").and_then(|b| b.as_bool()).unwrap_or(false) {
                            reopen = true;
                            break;
                        }
                        if let Some(items) = msg.get("data").and_then(|d| d.as_array()) {
                            if !items.is_empty() {
                                on_event(items, None, &rpc);
                            }
                        }
                    }
                    None => {
                        reopen = true;
                        break;
                    }
                }
            }
            drop(handle);
            if !reopen {
                break;
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Parsers (field names verified against Concord crates/proto/src/types)
// ---------------------------------------------------------------------------

fn parse_mode(v: Option<&str>) -> RoutingMode {
    match v.unwrap_or("rule").to_ascii_lowercase().as_str() {
        "global" => RoutingMode::Global,
        "direct" => RoutingMode::Direct,
        _ => RoutingMode::Rule,
    }
}

fn mode_str(m: RoutingMode) -> &'static str {
    match m {
        RoutingMode::Global => "global",
        RoutingMode::Direct => "direct",
        RoutingMode::Rule => "rule",
    }
}

fn log_level_str(l: LogLevel) -> &'static str {
    match l {
        LogLevel::Debug => "debug",
        LogLevel::Info => "info",
        LogLevel::Warning => "warning",
        LogLevel::Error => "error",
        LogLevel::Silent => "silent",
    }
}

fn parse_log_level(s: &str) -> LogLevel {
    match s.to_ascii_lowercase().as_str() {
        "debug" => LogLevel::Debug,
        "warning" | "warn" => LogLevel::Warning,
        "error" => LogLevel::Error,
        "silent" => LogLevel::Silent,
        _ => LogLevel::Info,
    }
}

fn core_config_from(v: &Value) -> CoreConfig {
    CoreConfig {
        mixed_port: v.get("mixedPort").and_then(|x| x.as_u64()).unwrap_or(0) as u16,
        port: v.get("port").and_then(|x| x.as_u64()).unwrap_or(0) as u16,
        socks_port: v.get("socksPort").and_then(|x| x.as_u64()).unwrap_or(0) as u16,
        allow_lan: v.get("allowLan").and_then(|x| x.as_bool()).unwrap_or(false),
        ipv6: v.get("ipv6").and_then(|x| x.as_bool()).unwrap_or(false),
        mode: parse_mode(v.get("mode").and_then(|x| x.as_str())),
        log_level: parse_log_level(v.get("logLevel").and_then(|x| x.as_str()).unwrap_or("info")),
        find_process_mode: v.get("findProcessMode").or_else(|| v.get("find-process-mode")).and_then(|x| x.as_str()).map(str::to_owned),
        tun: v.get("tun").and_then(|t| {
            if t.is_null() {
                return None;
            }
            Some(rclash_core::models::TunConfig {
                enable: t.get("enable").and_then(|x| x.as_bool()).unwrap_or(false),
                device: t
                    .get("device")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_owned(),
                stack: t
                    .get("stack")
                    .and_then(|x| x.as_str())
                    .unwrap_or("mixed")
                    .to_owned(),
            })
        }),
    }
}

/// Builds a `ProxiesSnapshot` from `proxy.groups` (`{order, groups:[...], nodes:[...]}`) and
/// `proxy.states` (`{proxies:[{name, udp, alive, history:[{time, delay}]}]}`), plus `hidden` groups.
fn build_proxies_snapshot(groups_v: &Value, states_v: &Value) -> ProxiesSnapshot {
    let mut delays = HashMap::new();
    let mut alives = HashMap::new();
    let mut udps = HashMap::new();
    if let Some(arr) = states_v.get("proxies").and_then(|x| x.as_array()) {
        for p in arr {
            if let Some(name) = p.get("name").and_then(|x| x.as_str()) {
                let d = p
                    .get("history")
                    .and_then(|h| h.as_array())
                    .and_then(|h| h.last())
                    .and_then(|rec| rec.get("delay"))
                    .and_then(|d| d.as_u64())
                    .filter(|&d| d > 0)
                    .map(|d| d as u32);
                delays.insert(name.to_owned(), d);
                if let Some(a) = p.get("alive").and_then(|x| x.as_bool()) {
                    alives.insert(name.to_owned(), a);
                }
                if let Some(u) = p.get("udp").and_then(|x| x.as_bool()) {
                    udps.insert(name.to_owned(), u);
                }
            }
        }
    }

    let mut raw_groups: Vec<ProxyGroup> = Vec::new();
    if let Some(arr) = groups_v.get("groups").and_then(|x| x.as_array()) {
        for g in arr {
            let hidden = g.get("hidden").and_then(|x| x.as_bool()).unwrap_or(false);
            let name = g
                .get("name")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned();
            if name.is_empty() || hidden {
                continue;
            }
            let now = g
                .get("now")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned();
            let all = g
                .get("all")
                .and_then(|x| x.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let delay = delays.get(&now).copied().flatten();
            raw_groups.push(ProxyGroup {
                name,
                group_type: g
                    .get("type")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_owned(),
                now,
                all,
                hidden,
                icon: g
                    .get("icon")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_owned(),
                delay,
            });
        }
    }
    // Respect `order` if present.
    if let Some(order) = groups_v.get("order").and_then(|o| o.as_array()) {
        let mut rank = HashMap::new();
        for (i, n) in order.iter().filter_map(|x| x.as_str()).enumerate() {
            rank.entry(n.to_owned()).or_insert(i);
        }
        raw_groups.sort_by_key(|g| rank.get(&g.name).copied().unwrap_or(usize::MAX));
    }

    // Collect every member referenced by visible groups, plus all `nodes` entries.
    let mut member_names = std::collections::BTreeSet::new();
    for g in &raw_groups {
        for n in &g.all {
            member_names.insert(n.clone());
        }
    }
    let mut nodes = BTreeMap::new();
    if let Some(arr) = groups_v.get("nodes").and_then(|x| x.as_array()) {
        for n in arr {
            if let Some(name) = n.get("name").and_then(|x| x.as_str()) {
                member_names.insert(name.to_owned());
                nodes.insert(
                    name.to_owned(),
                    ProxyNode {
                        name: name.to_owned(),
                        node_type: n
                            .get("type")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_owned(),
                        alive: alives.get(name).copied().unwrap_or(true),
                        udp: udps.get(name).copied().unwrap_or(false),
                        delay: delays.get(name).copied().flatten(),
                    },
                );
            }
        }
    }
    for name in member_names {
        nodes.entry(name.clone()).or_insert_with(|| ProxyNode {
            name: name.clone(),
            node_type: "Proxy".into(),
            alive: alives.get(&name).copied().unwrap_or(true),
            udp: udps.get(&name).copied().unwrap_or(false),
            delay: delays.get(&name).copied().flatten(),
        });
    }
    ProxiesSnapshot {
        groups: raw_groups,
        nodes,
    }
}

fn parse_conn_record(v: &Value) -> ConnectionRecord {
    let id = v.get("id").map(|i| i.to_string()).unwrap_or_default();
    let chains: Vec<_> = v
        .get("chains")
        .and_then(|c| c.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str())
                .map(str::to_owned)
                .map(Into::into)
                .collect()
        })
        .unwrap_or_default();
    let start_ms = v.get("start").and_then(|t| t.as_i64()).unwrap_or(0);
    ConnectionRecord {
        id,
        metadata: ConnectionMetadata {
            network: (v.get("network").and_then(|x| x.as_str()).unwrap_or("tcp")).into(),
            conn_type: v
                .get("inboundType")
                .and_then(|x| x.as_str())
                .unwrap_or("tun")
                .into(),
            source_ip: (v.get("sourceIp").and_then(|x| x.as_str()).unwrap_or("")).into(),
            destination_ip: v
                .get("destinationIp")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .into(),
            source_port: v
                .get("sourcePort")
                .and_then(|x| x.as_u64())
                .unwrap_or(0)
                .to_string()
                .into(),
            destination_port: v
                .get("destinationPort")
                .and_then(|x| x.as_u64())
                .unwrap_or(0)
                .to_string()
                .into(),
            host: (v.get("host").and_then(|x| x.as_str()).unwrap_or("")).into(),
            process: (v.get("process").and_then(|x| x.as_str()).unwrap_or("")).into(),
            process_path: v
                .get("processPath")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned(),
            remote_destination: v
                .get("remoteDestination")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .into(),
        },
        upload: v.get("upload").and_then(|x| x.as_u64()).unwrap_or(0),
        download: v.get("download").and_then(|x| x.as_u64()).unwrap_or(0),
        start: start_ms.to_string(),
        chains,
        rule: (v.get("rule").and_then(|x| x.as_str()).unwrap_or("")).into(),
        rule_payload: (v.get("rulePayload").and_then(|x| x.as_str()).unwrap_or("")).into(),
        rule_index: v
            .get("ruleIndex")
            .and_then(|x| x.as_u64())
            .map(|x| x as u32),
        failure: v.get("failure").and_then(|f| {
            if f.is_null() {
                return None;
            }
            Some(ConnectionFailure {
                kind: f.get("kind").and_then(|x| x.as_str()).map(str::to_owned),
                message: f.get("message").and_then(|x| x.as_str()).map(str::to_owned),
            })
        }),
        timing: v.get("timing").and_then(|t| {
            if t.is_null() {
                return None;
            }
            Some(ConnectionTiming {
                accepted: t.get("accepted").and_then(|x| x.as_i64()),
                dns_start: t.get("dnsStart").and_then(|x| x.as_i64()),
                dns_end: t.get("dnsEnd").and_then(|x| x.as_i64()),
                routed: t.get("routed").and_then(|x| x.as_i64()),
                dial_start: t.get("dialStart").and_then(|x| x.as_i64()),
                connected: t.get("connected").and_then(|x| x.as_i64()),
                tls: t.get("tls").and_then(|x| x.as_i64()),
            })
        }),
    }
}

fn apply_conn_delta(map: &mut HashMap<String, ConnectionRecord>, item: &Value) {
    if let Some(arr) = item.get("opened").and_then(|x| x.as_array()) {
        for c in arr {
            let rec = parse_conn_record(c);
            map.insert(rec.id.clone(), rec);
        }
    }
    if let Some(arr) = item.get("counters").and_then(|x| x.as_array()) {
        for c in arr {
            let key = c.get("id").map(|v| v.to_string()).unwrap_or_default();
            if let Some(rec) = map.get_mut(&key) {
                rec.upload = c
                    .get("upload")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(rec.upload);
                rec.download = c
                    .get("download")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(rec.download);
            }
        }
    }
    // Concord sends `ended` for every closed connection, including those that opened and
    // failed within the same delta. Keep a minimal record so failed dials remain visible
    // in the "Closed" list and final traffic counters are not lost before removal.
    if let Some(arr) = item.get("ended").and_then(|x| x.as_array()) {
        for end in arr {
            let key = end.get("id").map(|v| v.to_string()).unwrap_or_default();
            if key.is_empty() {
                continue;
            }
            let entry = map.entry(key).or_insert_with(|| ConnectionRecord {
                id: end.get("id").map(|v| v.to_string()).unwrap_or_default(),
                ..Default::default()
            });
            if let Some(msg) = end.get("message").and_then(|x| x.as_str()) {
                if !msg.is_empty() {
                    entry.rule_payload = msg.into();
                }
            }
        }
    }
    if let Some(arr) = item.get("closed").and_then(|x| x.as_array()) {
        for id in arr {
            map.remove(&id.to_string());
        }
    }
}

fn conn_snapshot_from(map: &HashMap<String, ConnectionRecord>) -> ConnectionSnapshot {
    let mut upload_total = 0u64;
    let mut download_total = 0u64;
    for r in map.values() {
        upload_total = upload_total.saturating_add(r.upload);
        download_total = download_total.saturating_add(r.download);
    }
    ConnectionSnapshot {
        upload_total,
        download_total,
        connections: map.values().cloned().collect(),
    }
}

fn parse_proxy_providers(v: &Value) -> Vec<ProxyProvider> {
    v.get("providers")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter(|p| p.get("type").and_then(|t| t.as_str()) == Some("proxy"))
                .map(|p| ProxyProvider {
                    name: p
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_owned(),
                    vehicle_type: p
                        .get("vehicleType")
                        .and_then(|x| x.as_str())
                        .unwrap_or("HTTP")
                        .to_owned(),
                    updated_at: p
                        .get("updatedAt")
                        .and_then(|x| x.as_i64())
                        .map(|ms| crate::views::format_unix_date(ms / 1000)),
                    proxy_count: p.get("count").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
                    subscription_info: p.get("subscriptionInfo").and_then(|s| {
                        if s.is_null() {
                            return None;
                        }
                        Some(SubscriptionUserinfo {
                            upload: s.get("upload").and_then(|x| x.as_u64()).unwrap_or(0),
                            download: s.get("download").and_then(|x| x.as_u64()).unwrap_or(0),
                            total: s.get("total").and_then(|x| x.as_u64()).unwrap_or(0),
                            expire: s.get("expire").and_then(|x| x.as_i64()),
                        })
                    }),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_rule_providers(v: &Value) -> Vec<RuleProvider> {
    v.get("providers")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter(|p| p.get("type").and_then(|t| t.as_str()) == Some("rule"))
                .map(|p| RuleProvider {
                    name: p
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_owned(),
                    vehicle_type: p
                        .get("vehicleType")
                        .and_then(|x| x.as_str())
                        .unwrap_or("HTTP")
                        .to_owned(),
                    behavior: p
                        .get("behavior")
                        .and_then(|x| x.as_str())
                        .unwrap_or("domain")
                        .to_owned(),
                    updated_at: p
                        .get("updatedAt")
                        .and_then(|x| x.as_i64())
                        .map(|ms| crate::views::format_unix_date(ms / 1000)),
                    rule_count: p.get("count").and_then(|x| x.as_u64()).unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// AndroidRpcBackend
// ---------------------------------------------------------------------------

const FANOUT_QUEUE: usize = 32;

struct Fanout<T: Clone> {
    senders: Mutex<Vec<tokio::sync::mpsc::Sender<T>>>,
}

impl<T: Clone> Fanout<T> {
    fn new() -> Self {
        Self {
            senders: Mutex::new(Vec::new()),
        }
    }

    fn add(&self, tx: tokio::sync::mpsc::Sender<T>) {
        if let Ok(mut list) = self.senders.lock() {
            list.retain(|s| !s.is_closed());
            list.push(tx);
        }
    }

    fn emit(&self, item: T) {
        if let Ok(mut list) = self.senders.lock() {
            list.retain(|tx| tx.try_send(item.clone()).is_ok());
        }
    }
}

pub struct AndroidRpcBackend {
    rpc: Arc<RpcClient>,
    rt: Option<Arc<tokio::runtime::Runtime>>,
    alive: Arc<AtomicBool>,

    version: String,
    traffic: Arc<Fanout<TrafficSample>>,
    memory: Arc<Fanout<MemorySample>>,
    conns: Arc<Fanout<ConnectionSnapshot>>,
    total_up: Arc<std::sync::atomic::AtomicU64>,
    total_down: Arc<std::sync::atomic::AtomicU64>,
    logs: Arc<Fanout<LogEntry>>,
    log_level_gate: Arc<std::sync::atomic::AtomicU8>,
    log_paused: Arc<AtomicBool>,
    proxy_events: tokio::sync::broadcast::Sender<()>,
}

impl AndroidRpcBackend {
    pub fn start(_test_url: String) -> Result<Self, CoreError> {
        ensure_core().map_err(rpc_err)?;
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("rclash-concord-rpc")
                .enable_all()
                .build()
                .map_err(|e| rpc_err(format!("build RPC runtime: {e}")))?,
        );
        let handle = rt.handle().clone();
        let rpc = RpcClient::open(&handle)?;

        let version = handle.block_on(async {
            rpc.call("core.capabilities", json!({}))
                .await
                .ok()
                .and_then(|v| v.get("version").and_then(|x| x.as_str()).map(str::to_owned))
                .unwrap_or_else(|| "Concord".to_owned())
        });

        let proxy_events = tokio::sync::broadcast::channel(64).0;
        let traffic = Arc::new(Fanout::new());
        let memory = Arc::new(Fanout::new());
        let conns = Arc::new(Fanout::new());
        let logs = Arc::new(Fanout::new());
        let conn_map: Arc<Mutex<HashMap<String, ConnectionRecord>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let total_up = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let total_down = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let alive = Arc::new(AtomicBool::new(true));

        {
            let traf_fan = Arc::clone(&traffic);
            let mem_fan = Arc::clone(&memory);
            let rpc_c = Arc::clone(&rpc);
            let total_up_c = Arc::clone(&total_up);
            let total_down_c = Arc::clone(&total_down);
            spawn_persistent_stream(
                &handle,
                &rpc,
                "traffic.watch",
                json!({"intervalMs": 1000, "credit": 32, "maxBatchMs": 200}),
                Arc::clone(&alive),
                move |items, _snap, _| {
                    let mut last_up = 0i64;
                    let mut last_down = 0i64;
                    let mut cum_up = 0i64;
                    let mut cum_down = 0i64;
                    for item in items {
                        last_up = item.get("up").and_then(|x| x.as_i64()).unwrap_or(0);
                        last_down = item.get("down").and_then(|x| x.as_i64()).unwrap_or(0);
                        cum_up = item.get("totalUp").and_then(|x| x.as_i64()).unwrap_or(0);
                        cum_down = item.get("totalDown").and_then(|x| x.as_i64()).unwrap_or(0);
                    }
                    if !items.is_empty() {
                        let _ = total_up_c.store(cum_up.max(0) as u64, Ordering::Relaxed);
                        let _ = total_down_c.store(cum_down.max(0) as u64, Ordering::Relaxed);
                        traf_fan.emit(TrafficSample {
                            up: last_up.max(0) as u64,
                            down: last_down.max(0) as u64,
                            timestamp_secs: now_secs(),
                        });
                        // Memory follows traffic activity (and 1s cadence while traffic flows).
                        let rpc_m = Arc::clone(&rpc_c);
                        let mem_fan_c = Arc::clone(&mem_fan);
                        tokio::spawn(async move {
                            if let Ok(stats) = rpc_m.call("core.stats", json!({})).await {
                                let rss = stats.get("rss").and_then(|x| x.as_u64()).unwrap_or(0);
                                if rss > 0 {
                                    mem_fan_c.emit(MemorySample {
                                        inuse: rss,
                                        oslimit: 0,
                                    });
                                }
                            }
                        });
                    }
                },
            );
        }

        // 2) Logs push stream (level MUST be lowercase: Concord LogLevel serde uses lowercase).
        // Honors `log_gate_level` (Silent = 4 pauses the upstream subscription entirely, saving
        // serialization, IPC and memory) and `log_pause_flag` (log page Pause button).
        let log_gate_level = Arc::new(std::sync::atomic::AtomicU8::new(1)); // Info
        let log_pause_flag = Arc::new(AtomicBool::new(false));
        {
            let log_fan = Arc::clone(&logs);
            let rpc_log = Arc::clone(&rpc);
            let alive_log = Arc::clone(&alive);
            let lvl = Arc::clone(&log_gate_level);
            let paused = Arc::clone(&log_pause_flag);
            let (wake_tx, mut wake_rx) = mpsc::unbounded_channel::<()>();
            log_wake_tx_set(wake_tx);
            handle.spawn(async move {
                let mut backoff_ms = 200u64;
                loop {
                    // Wait while paused or Silent (event-driven: woken on setting change).
                    while paused.load(Ordering::SeqCst) || lvl.load(Ordering::SeqCst) >= 4 {
                        match wake_rx.recv().await {
                            Some(()) => continue,
                            None => return,
                        }
                    }
                    if !alive_log.load(Ordering::SeqCst) || rpc_log.inner.closed.load(Ordering::SeqCst) {
                        return;
                    }
                    let level_str = match lvl.load(Ordering::SeqCst) {
                        0 => "debug",
                        1 => "info",
                        2 => "warning",
                        3 => "error",
                        _ => return,
                    };
                    // `ignoreLogLevel: true` lets the UI's chosen level control the upstream
                    // gate (Concord's LogGate.floor), independent of the profile's log-level.
                    let params = json!({
                        "level": level_str,
                        "ignoreLogLevel": true,
                        "credit": 32,
                        "maxBatchMs": 100
                    });
                    let opened = rpc_log.open_sub("log.watch", params).await;
                    let Ok((handle, mut rx)) = opened else {
                        if !alive_log.load(Ordering::SeqCst) { return; }
                        tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                        backoff_ms = (backoff_ms * 2).min(5000);
                        continue;
                    };
                    backoff_ms = 200;
                    let mut reopen = false;
                    loop {
                        tokio::select! {
                            wake = wake_rx.recv() => {
                                match wake {
                                    Some(()) => break,
                                    // Channel closed: stop the task, never spin on wake_rx.
                                    None => {
                                        drop(handle);
                                        return;
                                    }
                                }
                            }
                            msg = rx.recv() => {
                                let Some(msg) = msg else { reopen = true; break };
                                if msg.get("__snapshot").is_some() { continue; }
                                rpc_log.send_notification("$/credit", json!({"sub": handle.sub_id, "n": 1}));
                                if msg.get("resync").and_then(|b| b.as_bool()).unwrap_or(false) {
                                    reopen = true;
                                    break;
                                }
                                if paused.load(Ordering::SeqCst) {
                                    break;
                                }
                                if let Some(items) = msg.get("data").and_then(|d| d.as_array()) {
                                    for item in items {
                                        let level = parse_log_level(
                                            item.get("level").and_then(|x| x.as_str()).unwrap_or("info"),
                                        );
                                        let payload = item.get("text").and_then(|x| x.as_str()).unwrap_or("").to_owned();
                                        let time_ms = item.get("time").and_then(|x| x.as_i64()).unwrap_or(0);
                                        let ts = if time_ms > 10_000_000_000 { (time_ms / 1000) as u64 } else { time_ms.max(0) as u64 };
                                        log_fan.emit(LogEntry {
                                            level,
                                            payload,
                                            timestamp_secs: if ts > 0 { ts } else { now_secs() },
                                        });
                                    }
                                }
                            }
                        }
                    }
                    drop(handle);
                    if !alive_log.load(Ordering::SeqCst) || !reopen { return; }
                }
            });
        }

        // 3) Connections push stream (snapshot + deltas applied per Concord ordering rules).
        {
            let conn_fan = Arc::clone(&conns);
            let map_c = Arc::clone(&conn_map);
            let total_up_c = Arc::clone(&total_up);
            let total_down_c = Arc::clone(&total_down);
            spawn_persistent_stream(
                &handle,
                &rpc,
                "connection.watch",
                json!({"counters": true, "credit": 32, "maxBatchMs": 500, "maxBatchBytes": 51200}),
                Arc::clone(&alive),
                move |items, snap, _| {
                    if let Ok(mut map) = map_c.lock() {
                        if let Some(snap) = snap {
                            map.clear();
                            if let Some(arr) = snap.get("connections").and_then(|c| c.as_array()) {
                                for c in arr {
                                    let r = parse_conn_record(c);
                                    map.insert(r.id.clone(), r);
                                }
                            }
                        }
                        for item in items {
                            apply_conn_delta(&mut map, item);
                        }
                        let mut snap = conn_snapshot_from(&map);
                        snap.upload_total = total_up_c.load(Ordering::Relaxed);
                        snap.download_total = total_down_c.load(Ordering::Relaxed);
                        conn_fan.emit(snap);
                    }
                },
            );
        }

        // 4) Proxy g
        let (dirty_tx, mut dirty_rx) = mpsc::unbounded_channel::<()>();
        // 4) Proxy groups/nodes push stream + coalesced refresh worker (purely event-driven).
        {
            let rpc_c = Arc::clone(&rpc);
            let alive_c = Arc::clone(&alive);
            let ptx = proxy_events.clone();
            handle.spawn(async move {
                while dirty_rx.recv().await.is_some() {
                    if !alive_c.load(Ordering::SeqCst) || rpc_c.inner.closed.load(Ordering::SeqCst)
                    {
                        break;
                    }
                    while dirty_rx.try_recv().is_ok() {}
                    let _ = ptx.send(());
                }
            });
        }
        {
            let dirty_tx_stream = dirty_tx.clone();
            spawn_persistent_stream(
                &handle,
                &rpc,
                "proxy.watch",
                json!({"credit": 64}),
                Arc::clone(&alive),
                move |_, _, _| {
                    let _ = dirty_tx_stream.send(());
                },
            );
        }

        Ok(AndroidRpcBackend {
            rpc,
            rt: Some(rt),
            alive,
            version,
            traffic,
            memory,
            conns,
            total_up,
            total_down,
            logs,
            log_level_gate: log_gate_level,
            log_paused: log_pause_flag,
            proxy_events,
        })
    }
}

impl Drop for AndroidRpcBackend {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        self.rpc.inner.closed.store(true, Ordering::SeqCst);
        concord_close(self.rpc.raw);
        // Drop all sender handles so every pending rx.recv()/oneshot::Receiver resolves immediately
        // with EOF and background stream tasks exit without holding an Arc<RpcClient> reference cycle.
        if let Ok(mut subs) = self.rpc.inner.subs.lock() {
            subs.clear();
        }
        if let Ok(mut pending) = self.rpc.inner.pending.lock() {
            pending.clear();
        }
        if let Ok(mut reqs) = self.rpc.inner.stream_reqs.lock() {
            reqs.clear();
        }
        // Dropping a Tokio runtime from inside a Tokio worker panics; move drop to a plain thread.
        if let Some(rt) = self.rt.take() {
            std::thread::spawn(move || drop(rt));
        }
    }
}

fn fanout_stream<T: Send + 'static>(
    rx: tokio::sync::mpsc::Receiver<T>,
) -> BoxStream<'static, Result<T, CoreError>> {
    Box::pin(futures::stream::unfold(rx, |mut rx| async move {
        match rx.recv().await {
            Some(item) => Some((Ok(item), rx)),
            None => None,
        }
    }))
}

impl CoreBackend for AndroidRpcBackend {
    fn capabilities(&self) -> BackendCapabilities {
        let mut c = BackendCapabilities::managed();
        c.is_managed = false;
        c.can_control_sysproxy = false;
        c.can_control_tun = true;
        // The embedded FFI exposes Concord's DNS and provider methods; rule disable has no RPC.
        c.apply_engine_features("concord");
        c.can_disable_rules = false;
        c.can_manage_tailscale = true;
        c
    }

    fn endpoint(&self) -> Option<&CoreEndpoint> {
        None
    }

    fn get_version(&self) -> BoxFuture<'_, Result<CoreVersion, CoreError>> {
        let ver = self.version.clone();
        Box::pin(async move {
            Ok(CoreVersion {
                meta: false,
                version: ver,
            })
        })
    }

    fn get_configs(&self) -> BoxFuture<'_, Result<CoreConfig, CoreError>> {
        Box::pin(async move {
            let v = self.rpc.call("config.general", json!({})).await?;
            Ok(core_config_from(&v))
        })
    }

    fn patch_configs(&self, patch: CoreConfigPatch) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            let mut p = serde_json::Map::new();
            if let Some(m) = patch.mode {
                p.insert("mode".into(), json!(mode_str(m)));
            }
            if let Some(v) = patch.allow_lan {
                p.insert("allowLan".into(), json!(v));
            }
            if let Some(v) = patch.ipv6 {
                p.insert("ipv6".into(), json!(v));
            }
            if let Some(l) = patch.log_level {
                p.insert("logLevel".into(), json!(log_level_str(l)));
                let code = match l {
                    LogLevel::Debug => 0,
                    LogLevel::Info => 1,
                    LogLevel::Warning => 2,
                    LogLevel::Error => 3,
                    LogLevel::Silent => 4,
                };
                self.log_level_gate.store(code, Ordering::SeqCst);
                notify_log_gate_changed();
            }
            if let Some(mp) = patch.mixed_port {
                p.insert("mixedPort".into(), json!(mp));
            }
            if let Some(fpm) = patch.find_process_mode {
                p.insert("findProcessMode".into(), json!(fpm));
            }
            if !p.is_empty() {
                self.rpc.call("config.patch", Value::Object(p)).await?;
            }
            Ok(())
        })
    }

    fn get_proxies(&self) -> BoxFuture<'_, Result<ProxiesSnapshot, CoreError>> {
        Box::pin(async move {
            let groups = self.rpc.call("proxy.groups", json!({})).await?;
            let states = self.rpc.call("proxy.states", json!({})).await?;
            Ok(build_proxies_snapshot(&groups, &states))
        })
    }

    fn select_proxy(&self, group: String, node: String) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            self.rpc
                .call("proxy.select", json!({"group": group, "proxy": node}))
                .await?;
            // Push stream (`proxy.watch`) will also notify; trigger immediate refresh for snappy UI.
            let _ = self.invalidate_proxy_cache().await;
            Ok(())
        })
    }

    fn test_group_delay(
        &self,
        group: String,
        url: String,
        timeout_ms: u32,
    ) -> BoxFuture<'_, Result<BTreeMap<String, u32>, CoreError>> {
        Box::pin(async move {
            // Concord `delay.run` accepts `proxies: [groupName]` (DelayTarget::Named resolves group members).
            self.run_delay_stream(vec![group], url, timeout_ms).await
        })
    }

    fn test_proxy_delay(
        &self,
        name: String,
        url: String,
        timeout_ms: u32,
    ) -> BoxFuture<'_, Result<u32, CoreError>> {
        Box::pin(async move {
            let v = self
                .rpc
                .call_timeout(
                    "delay.test",
                    json!({"proxy": name, "url": url, "timeout": timeout_ms}),
                    Duration::from_millis(timeout_ms as u64 + 5000),
                )
                .await?;
            let value = v.get("value").and_then(|x| x.as_i64()).unwrap_or(-2);
            if value > 0 {
                Ok(value as u32)
            } else {
                Err(rpc_err(if value == -1 {
                    "节点测速超时".to_owned()
                } else {
                    "节点连接失败".to_owned()
                }))
            }
        })
    }

    fn get_proxy_providers(&self) -> BoxFuture<'_, Result<Vec<ProxyProvider>, CoreError>> {
        Box::pin(async move {
            let v = self.rpc.call("provider.list", json!({})).await?;
            Ok(parse_proxy_providers(&v))
        })
    }

    fn refresh_proxy_provider(&self, name: String) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            self.rpc
                .call("provider.update", json!({"name": name}))
                .await?;
            Ok(())
        })
    }

    fn get_connections(&self) -> BoxFuture<'_, Result<ConnectionSnapshot, CoreError>> {
        Box::pin(async move {
            let (handle, mut rx) = self.rpc.open_sub("connection.watch", json!({})).await?;
            let mut map = HashMap::new();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match tokio::time::timeout(remaining, rx.recv()).await {
                    Ok(Some(msg)) => {
                        if let Some(snap) = msg.get("__snapshot") {
                            if let Some(arr) = snap.get("connections").and_then(|c| c.as_array()) {
                                for c in arr {
                                    let r = parse_conn_record(c);
                                    map.insert(r.id.clone(), r);
                                }
                            }
                            break;
                        }
                    }
                    _ => break,
                }
            }
            drop(handle);
            let mut snap = conn_snapshot_from(&map);
            snap.upload_total = self.total_up.load(Ordering::Relaxed);
            snap.download_total = self.total_down.load(Ordering::Relaxed);
            Ok(snap)
        })
    }

    fn close_connection(&self, id: String) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            if let Ok(num) = id.parse::<u64>() {
                self.rpc
                    .call("connection.close", json!({"ids": [num]}))
                    .await?;
            }
            Ok(())
        })
    }

    fn close_all_connections(&self) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            self.rpc
                .call("connection.close", json!({"all": true}))
                .await?;
            Ok(())
        })
    }

    fn get_rules(&self) -> BoxFuture<'_, Result<Vec<RuleEntry>, CoreError>> {
        Box::pin(async move {
            let v = self.rpc.call("rule.list", json!({})).await?;
            let arr = v
                .get("rules")
                .and_then(|r| r.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(arr
                .iter()
                .enumerate()
                .map(|(i, r)| RuleEntry {
                    // Concord's RPC names the rule kind `kind`; the Clash HTTP API calls it `type`.
                    rule_type: r
                        .get("kind")
                        .or_else(|| r.get("type"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .into(),
                    payload: (r.get("payload").and_then(|x| x.as_str()).unwrap_or("")).into(),
                    proxy: (r.get("target").and_then(|x| x.as_str()).unwrap_or("")).into(),
                    size: None,
                    index: Some(i),
                    extra: None,
                })
                .collect())
        })
    }

    fn flush_dns_cache(&self) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            self.rpc.call("dns.clearCache", json!({})).await?;
            Ok(())
        })
    }

    fn flush_fake_ip_cache(&self) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            self.rpc.call("dns.flushFakeIp", json!({})).await?;
            Ok(())
        })
    }

    fn query_dns(
        &self,
        name: &str,
        qtype: &str,
    ) -> BoxFuture<'_, Result<Vec<DnsRecord>, CoreError>> {
        let name = name.to_owned();
        let qtype = if qtype.trim().is_empty() {
            "A".to_owned()
        } else {
            qtype.trim().to_owned()
        };
        Box::pin(async move {
            let v = self
                .rpc
                .call("dns.query", json!({"name": name, "qtype": qtype}))
                .await?;
            let answers = v
                .get("answers")
                .and_then(|a| a.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(answers
                .iter()
                .map(|a| DnsRecord {
                    name: a
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_owned(),
                    rtype: a.get("rtype").and_then(|x| x.as_u64()).unwrap_or(1) as u16,
                    ttl: a.get("ttl").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
                    data: a
                        .get("data")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_owned(),
                })
                .collect())
        })
    }

    fn tailscale_status(
        &self,
    ) -> BoxFuture<'_, Result<rclash_core::config::TailscaleStatus, CoreError>> {
        self.tailscale_status_inner()
    }

    fn tailscale_watch(&self) -> BoxStream<'static, rclash_core::config::TailscaleStatus> {
        let rpc = Arc::clone(&self.rpc);
        Box::pin(
            futures::stream::once(futures::future::ready(())).flat_map(move |_| {
                let rpc = Arc::clone(&rpc);
                let (out_tx, out_rx) = tokio::sync::mpsc::unbounded_channel();
                tokio::spawn(async move {
                    let Ok((_guard, mut rx)) = rpc
                        .open_sub(
                            "mesh.watch",
                            json!({"network": "tailscale"}),
                        )
                        .await
                    else {
                        let mut itv = tokio::time::interval(Duration::from_secs(3));
                        loop {
                            itv.tick().await;
                            if let Ok(v) = rpc
                                .call("mesh.status", json!({"network": "tailscale"}))
                                .await
                            {
                                if out_tx.send(ts_status_from_value(&v)).is_err() {
                                    break;
                                }
                            }
                        }
                        return;
                    };
                    while let Some(v) = rx.recv().await {
                        if let Some(snap) = v.get("__snapshot") {
                            if out_tx.send(ts_status_from_value(snap)).is_err() {
                                break;
                            }
                        } else if let Some(data) = v
                            .get("data")
                            .and_then(|d| d.as_array())
                            .and_then(|a| a.last())
                        {
                            if out_tx.send(ts_status_from_value(data)).is_err() {
                                break;
                            }
                        } else if v.get("network").is_some() {
                            if out_tx.send(ts_status_from_value(&v)).is_err() {
                                break;
                            }
                        }
                    }
                });
                futures::stream::unfold(
                    out_rx,
                    |mut rx| async move { rx.recv().await.map(|v| (v, rx)) },
                )
            }),
        )
    }

    fn tailscale_login(&self) -> BoxFuture<'_, Result<(), CoreError>> {
        self.tailscale_action_inner("mesh.login")
    }
    fn tailscale_logout(&self) -> BoxFuture<'_, Result<(), CoreError>> {
        self.tailscale_action_inner("mesh.logout")
    }
    fn tailscale_ping(
        &self,
        addr: String,
    ) -> BoxFuture<'_, Result<(u64, String, String), CoreError>> {
        self.tailscale_ping_inner(addr)
    }
    fn tailscale_apply_prefs(
        &self,
        prefs: rclash_core::config::TailscalePreferences,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        self.tailscale_apply_inner(prefs)
    }

    fn healthcheck_provider(&self, name: String) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            self.rpc
                .call("provider.healthCheck", json!({"name": name}))
                .await?;
            Ok(())
        })
    }

    fn get_rule_providers(&self) -> BoxFuture<'_, Result<Vec<RuleProvider>, CoreError>> {
        Box::pin(async move {
            let v = self.rpc.call("provider.list", json!({})).await?;
            Ok(parse_rule_providers(&v))
        })
    }

    fn refresh_rule_provider(&self, name: String) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            self.rpc
                .call("provider.update", json!({"name": name}))
                .await?;
            Ok(())
        })
    }

    fn subscribe_traffic(&self) -> BoxStream<'static, Result<TrafficSample, CoreError>> {
        let (tx, rx) = tokio::sync::mpsc::channel(FANOUT_QUEUE);
        self.traffic.add(tx);
        fanout_stream(rx)
    }

    fn subscribe_memory(&self) -> BoxStream<'static, Result<MemorySample, CoreError>> {
        let (tx, rx) = tokio::sync::mpsc::channel(FANOUT_QUEUE);
        self.memory.add(tx);
        fanout_stream(rx)
    }

    fn subscribe_connections(&self) -> BoxStream<'static, Result<ConnectionSnapshot, CoreError>> {
        let (tx, rx) = tokio::sync::mpsc::channel(FANOUT_QUEUE);
        self.conns.add(tx);
        fanout_stream(rx)
    }

    fn subscribe_logs(&self, _level: LogLevel) -> BoxStream<'static, Result<LogEntry, CoreError>> {
        let (tx, rx) = tokio::sync::mpsc::channel(FANOUT_QUEUE);
        self.logs.add(tx);
        fanout_stream(rx)
    }

    fn set_log_stream_paused(&self, paused: bool) {
        self.log_paused.store(paused, Ordering::SeqCst);
        notify_log_gate_changed();
    }

    fn subscribe_proxy_updates(&self) -> BoxStream<'static, ()> {
        let rx = self.proxy_events.subscribe();
        Box::pin(futures::stream::unfold(
            rx,
            move |mut rx: tokio::sync::broadcast::Receiver<()>| async move {
                loop {
                    match rx.recv().await {
                        Ok(()) => return Some(((), rx)),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    }
                }
            },
        ))
    }
}

impl AndroidRpcBackend {
    async fn invalidate_proxy_cache(&self) -> Result<(), CoreError> {
        let _ = self.proxy_events.send(());
        Ok(())
    }

    /// Consumes `delay.run` events strictly until `{"type":"done"}` (never a sleep guess).
    async fn run_delay_stream(
        &self,
        proxies: Vec<String>,
        url: String,
        timeout_ms: u32,
    ) -> Result<BTreeMap<String, u32>, CoreError> {
        let mut req = json!({"proxies": proxies, "timeout": timeout_ms});
        if !url.is_empty() {
            req["url"] = json!(url);
        }
        let (handle, mut rx) = self.rpc.open_sub("delay.run", req).await?;
        let mut out = BTreeMap::new();
        let deadline =
            tokio::time::Instant::now() + Duration::from_millis(timeout_ms as u64 + 15_000);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Some(msg)) => {
                    if msg.get("__snapshot").is_some() {
                        continue;
                    }
                    self.rpc
                        .send_notification("$/credit", json!({"sub": handle.sub_id, "n": 1}));
                    if let Some(arr) = msg.get("data").and_then(|d| d.as_array()) {
                        for item in arr {
                            match item.get("type").and_then(|t| t.as_str()) {
                                Some("result") => {
                                    if let Some(name) = item.get("name").and_then(|n| n.as_str()) {
                                        if let Some(v) = item
                                            .get("value")
                                            .and_then(|v| v.as_i64())
                                            .filter(|&v| v > 0)
                                        {
                                            out.insert(name.to_owned(), v as u32);
                                        }
                                    }
                                }
                                Some("done") => {
                                    drop(handle);
                                    return Ok(out);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                _ => break,
            }
        }
        drop(handle);
        Ok(out)
    }
}

static LOG_WAKE_TX: Mutex<Option<mpsc::UnboundedSender<()>>> = Mutex::new(None);

fn log_wake_tx_set(tx: mpsc::UnboundedSender<()>) {
    if let Ok(mut slot) = LOG_WAKE_TX.lock() {
        *slot = Some(tx);
    }
}

fn notify_log_gate_changed() {
    let tx = LOG_WAKE_TX.lock().ok().and_then(|slot| slot.clone());
    if let Some(tx) = tx {
        let _ = tx.send(());
    }
}

impl AndroidRpcBackend {
    pub(crate) fn tailscale_status_inner(
        &self,
    ) -> BoxFuture<'_, Result<rclash_core::config::TailscaleStatus, CoreError>> {
        Box::pin(async move {
            let v = self
                .rpc
                .call("mesh.status", json!({"network": "tailscale"}))
                .await?;
            Ok(crate::android_rpc_backend::ts_status_from_value(&v))
        })
    }

    pub(crate) fn tailscale_action_inner(
        &self,
        method: &'static str,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            self.rpc
                .call(method, json!({"network": "tailscale"}))
                .await?;
            Ok(())
        })
    }

    pub(crate) fn tailscale_ping_inner(
        &self,
        addr: String,
    ) -> BoxFuture<'_, Result<(u64, String, String), CoreError>> {
        Box::pin(async move {
            let v = self
                .rpc
                .call_timeout(
                    "mesh.ping",
                    json!({"network": "tailscale", "addr": addr, "timeoutMs": 5000}),
                    Duration::from_secs(10),
                )
                .await?;
            let us = v.get("latencyUs").and_then(|x| x.as_u64()).unwrap_or(0);
            let path = match v.get("path").and_then(|x| x.as_str()).unwrap_or("direct") {
                "relay" => "DERP",
                "peer" => "Peer",
                _ => "Direct",
            }
            .to_owned();
            let via = v
                .get("via")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned();
            Ok((us / 1000, path, via))
        })
    }

    pub(crate) fn tailscale_apply_inner(
        &self,
        prefs: rclash_core::config::TailscalePreferences,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                crate::android_vpn::apply_tailscale_settings(&prefs)
            })
            .await
            .map_err(|e| rpc_err(format!("task join: {e}")))?
            .map_err(CoreError::Transport)?;
            Ok(())
        })
    }
}

pub(crate) fn ts_status_from_value(v: &Value) -> rclash_core::config::TailscaleStatus {
    use rclash_core::config::{TailscalePeer, TailscaleStatus};
    let login = v.get("login").cloned().unwrap_or(Value::Null);
    let peer = |p: &Value| TailscalePeer {
        id: p.get("id").and_then(|x| x.as_str()).unwrap_or("").into(),
        name: p.get("name").and_then(|x| x.as_str()).unwrap_or("").into(),
        dns_name: p
            .get("dnsName")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim_end_matches('.')
            .into(),
        addrs: p
            .get("addrs")
            .and_then(|x| x.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        os: p.get("os").and_then(|x| x.as_str()).unwrap_or("").into(),
        online: p.get("online").and_then(|x| x.as_bool()).unwrap_or(false),
        exit_option: p
            .get("exitOption")
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
        last_seen: p.get("lastSeen").and_then(|x| x.as_i64()).unwrap_or(0),
        routes: p
            .get("routes")
            .and_then(|x| x.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        rx: p.get("rx").and_then(|x| x.as_u64()).unwrap_or(0),
        tx: p.get("tx").and_then(|x| x.as_u64()).unwrap_or(0),
    };
    let own = v.get("own").filter(|x| !x.is_null());
    TailscaleStatus {
        state: v
            .get("state")
            .and_then(|s| s.as_str())
            .unwrap_or("stopped")
            .into(),
        login_state: login
            .get("state")
            .and_then(|s| s.as_str())
            .unwrap_or("idle")
            .into(),
        login_url: login
            .get("url")
            .and_then(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        login_error: login
            .get("error")
            .and_then(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        error: v.get("error").and_then(|s| s.as_str()).unwrap_or("").into(),
        tailnet_name: v.get("name").and_then(|s| s.as_str()).unwrap_or("").into(),
        own_ip: own
            .and_then(|p| p.get("addrs"))
            .and_then(|a| a.get(0))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .into(),
        own_name: own
            .and_then(|p| p.get("name"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .into(),
        own_hostname: own
            .and_then(|p| p.get("dnsName"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim_end_matches('.')
            .into(),
        exit_node: v
            .get("exitNode")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .into(),
        peers: v
            .get("peers")
            .and_then(|a| a.as_array())
            .map(|arr| arr.iter().map(peer).collect())
            .unwrap_or_default(),
    }
}

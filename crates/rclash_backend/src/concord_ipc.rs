//! Concord desktop embedded-host IPC channel (`concord <loopback_port>`).
//!
//! In this mode the core dials the loopback listener we open, performs the
//! `concord-ipc/1` HMAC handshake (token is sent over stdin, never on the wire), and serves
//! both the Clash HTTP controller and Concord's native JSON-RPC methods (`config.apply`,
//! `mesh.status`, `mesh.watch`, `mesh.login`, `mesh.logout`, `mesh.ping`).
//!
//! Reference: Concord `bins/desktop/src/main.rs`, `crates/ipc/src/{auth,frame}.rs`.

#![allow(dead_code)]

use hmac::{Hmac, KeyInit, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};

const NONCE_LEN: usize = 16;
const PROOF_LEN: usize = 32;
const LABEL: &[u8] = b"concord-ipc/1";

fn mac_proof(token_hex: &str, role: u8, initiator: &[u8], responder: &[u8]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(token_hex.as_bytes())
        .expect("hmac accepts any key length");
    mac.update(LABEL);
    mac.update(&[role]);
    mac.update(initiator);
    mac.update(responder);
    mac.finalize().into_bytes().into()
}

fn random_bytes_16() -> [u8; 16] {
    use std::io::Read as _;
    let mut b = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut b);
        return b;
    }
    // Fallback mixing high-res clock and process id on Windows where /dev/urandom is absent.
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut x = t ^ ((std::process::id() as u128) << 64);
    for slot in &mut b {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *slot = (x & 0xff) as u8;
    }
    b
}

/// Generates the 32-character lowercase hex token (16 random bytes) required by
/// `concord_ipc::Token::parse` (`TOKEN_LEN = 32`). Longer strings make Concord exit with `malformed`.
pub fn generate_token() -> String {
    let b = random_bytes_16();
    b.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn sha256_hex(s: &str) -> String {
    use sha2::Digest;
    let d = Sha256::digest(s.as_bytes());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

async fn read_frame<R>(r: &mut R) -> std::io::Result<Vec<u8>>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut hdr = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(30), r.read_exact(&mut hdr))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "frame header timeout"))??;
    let len = u32::from_le_bytes(hdr) as usize;
    if len > 64 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "IPC frame too large",
        ));
    }
    let mut buf = vec![0u8; len];
    tokio::time::timeout(Duration::from_secs(30), r.read_exact(&mut buf))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "frame body timeout"))??;
    Ok(buf)
}

async fn write_frame<W>(w: &mut W, body: &[u8]) -> std::io::Result<()>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    w.write_all(&(body.len() as u32).to_le_bytes()).await?;
    w.write_all(body).await?;
    w.flush().await
}

/// Accepts one connection from `concord <port>` and performs the responder handshake.
pub async fn accept_and_handshake(
    listener: &TcpListener,
    token_hex: &str,
) -> std::io::Result<TcpStream> {
    let (mut stream, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
        .await
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "core did not dial IPC")
        })??;
    tokio::time::timeout(Duration::from_secs(15), async {
        // Core speaks first with its 16-byte nonce framed by u32 LE.
        let theirs = read_frame(&mut stream).await?;
        if theirs.len() != NONCE_LEN {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "bad initiator nonce length",
            ));
        }
        let ours = random_bytes_16();
        let mut reply = ours.to_vec();
        reply.extend_from_slice(&mac_proof(token_hex, 2, &theirs, &ours));
        write_frame(&mut stream, &reply).await?;
        let claimed = read_frame(&mut stream).await?;
        let expected = mac_proof(token_hex, 1, &theirs, &ours);
        if claimed.len() != PROOF_LEN
            || !claimed
                .iter()
                .zip(expected.iter())
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                .eq(&0)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "IPC session token mismatch",
            ));
        }
        Ok(())
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "IPC handshake timed out"))??;
    Ok(stream)
}

struct PendingReply(oneshot::Sender<Result<Value, String>>);

struct OpenSub {
    reply: oneshot::Sender<Result<Value, String>>,
    events: mpsc::UnboundedSender<Value>,
}

struct Inner {
    outbox: mpsc::UnboundedSender<Vec<u8>>,
    pending: Mutex<HashMap<u64, PendingReply>>,
    stream_reqs: Mutex<HashMap<u64, OpenSub>>,
    subs: Mutex<HashMap<u64, mpsc::UnboundedSender<Value>>>,
    next_id: std::sync::atomic::AtomicU64,
    closed: std::sync::atomic::AtomicBool,
}

pub struct ConcordIpcClient {
    inner: Arc<Inner>,
}

impl Drop for ConcordIpcClient {
    fn drop(&mut self) {
        self.inner
            .closed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Ok(mut p) = self.inner.pending.lock() {
            p.clear();
        }
        if let Ok(mut p) = self.inner.stream_reqs.lock() {
            p.clear();
        }
        if let Ok(mut p) = self.inner.subs.lock() {
            p.clear();
        }
    }
}

pub struct SubGuard {
    inner: Arc<Inner>,
    req_id: u64,
    sub_id: u64,
}

impl Drop for SubGuard {
    fn drop(&mut self) {
        if let Ok(mut m) = self.inner.subs.lock() {
            m.remove(&self.sub_id);
        }
        let body = json!({"jsonrpc": "2.0", "method": "$/cancel", "params": {"id": self.req_id}})
            .to_string()
            .into_bytes();
        let _ = self.inner.outbox.send(body);
    }
}

impl ConcordIpcClient {
    pub fn connect(stream: TcpStream) -> Arc<Self> {
        let (reader, writer) = tokio::io::split(stream);
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let inner = Arc::new(Inner {
            outbox: out_tx,
            pending: Mutex::new(HashMap::new()),
            stream_reqs: Mutex::new(HashMap::new()),
            subs: Mutex::new(HashMap::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
            closed: std::sync::atomic::AtomicBool::new(false),
        });
        let inner_writer = Arc::clone(&inner);
        tokio::spawn(async move {
            let mut writer = writer;
            while let Some(bytes) = out_rx.recv().await {
                if write_frame(&mut writer, &bytes).await.is_err() {
                    break;
                }
            }
            inner_writer
                .closed
                .store(true, std::sync::atomic::Ordering::SeqCst);
        });

        let inner_reader = Arc::clone(&inner);
        tokio::spawn(async move {
            let mut reader = reader;
            loop {
                match read_frame(&mut reader).await {
                    Ok(bytes) => {
                        let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
                            continue;
                        };
                        dispatch_incoming(&inner_reader, val);
                    }
                    Err(_) => break,
                }
            }
            inner_reader
                .closed
                .store(true, std::sync::atomic::Ordering::SeqCst);
            if let Ok(mut m) = inner_reader.pending.lock() {
                for (_, p) in m.drain() {
                    let _ = p.0.send(Err("Concord IPC closed".into()));
                }
            }
            if let Ok(mut m) = inner_reader.stream_reqs.lock() {
                for (_, p) in m.drain() {
                    let _ = p.reply.send(Err("Concord IPC closed".into()));
                }
            }
        });

        let client = Arc::new(Self { inner });
        client
    }

    /// Performs `core.hello` synchronously — Concord refuses ALL non-hello methods with
    /// `hello_required` until `core.hello` has completed on this session.
    pub async fn hello(&self) -> Result<Value, String> {
        self.call_timeout(
            "core.hello",
            json!({
                "protocol": {"min": 1, "max": 1},
                "client": {"name": "rclash-cpui", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": [],
            }),
            Duration::from_secs(10),
        )
        .await
    }

    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.call_timeout(method, params, Duration::from_secs(45))
            .await
    }

    pub async fn call_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        if self.is_closed() {
            return Err("Concord IPC session is closed".into());
        }
        let id = self
            .inner
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .map_err(|_| "pending lock poisoned".to_owned())?
            .insert(id, PendingReply(tx));
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
            .to_string()
            .into_bytes();
        if self.inner.outbox.send(body).is_err() {
            if let Ok(mut p) = self.inner.pending.lock() {
                p.remove(&id);
            }
            return Err(format!("IPC outbox closed sending {method}"));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(format!("IPC reply channel dropped for {method}")),
            Err(_) => {
                if let Ok(mut p) = self.inner.pending.lock() {
                    p.remove(&id);
                }
                Err(format!("IPC timeout: {method}"))
            }
        }
    }

    pub fn send_credit(&self, sub_id: u64, n: u64) {
        let body = json!({"jsonrpc": "2.0", "method": "$/credit", "params": {"sub": sub_id, "n": n}})
            .to_string()
            .into_bytes();
        let _ = self.inner.outbox.send(body);
    }

    pub async fn open_sub(
        self: &Arc<Self>,
        method: &str,
        params: Value,
    ) -> Result<(SubGuard, mpsc::UnboundedReceiver<Value>), String> {
        let id = self
            .inner
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (reply_tx, reply_rx) = oneshot::channel();
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        self.inner
            .stream_reqs
            .lock()
            .map_err(|_| "stream_reqs lock poisoned".to_owned())?
            .insert(
                id,
                OpenSub {
                    reply: reply_tx,
                    events: events_tx,
                },
            );
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
            .to_string()
            .into_bytes();
        self.inner
            .outbox
            .send(body)
            .map_err(|_| "IPC outbox closed".to_owned())?;
        let reply = tokio::time::timeout(Duration::from_secs(30), reply_rx)
            .await
            .map_err(|_| format!("subscription timeout: {method}"))?
            .map_err(|_| format!("subscription reply dropped: {method}"))??;
        let sub_id = reply
            .get("sub")
            .and_then(|s| s.as_u64())
            .ok_or_else(|| format!("missing sub id in {method} reply"))?;
        // Pull-stream credit protocol: the core emits nothing until granted credit via $/credit.
        self.send_credit(sub_id, 64);
        Ok((
            SubGuard {
                inner: Arc::clone(&self.inner),
                req_id: id,
                sub_id,
            },
            events_rx,
        ))
    }
}

fn dispatch_incoming(inner: &Arc<Inner>, val: Value) {
    if let Some(id) = val.get("id").and_then(|v| v.as_u64()) {
        let result: Result<Value, String> = if let Some(err) = val.get("error") {
            Err(err
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("RPC error")
                .to_owned())
        } else {
            Ok(val.get("result").cloned().unwrap_or(Value::Null))
        };
        if let Ok(mut p) = inner.pending.lock() {
            if let Some(entry) = p.remove(&id) {
                let _ = entry.0.send(result);
                return;
            }
        }
        if let Ok(mut reqs) = inner.stream_reqs.lock() {
            if let Some(req) = reqs.remove(&id) {
                if let Ok(v) = &result {
                    if let Some(sub_id) = v.get("sub").and_then(|s| s.as_u64()) {
                        if let Some(snap) = v.get("snapshot") {
                            let _ = req.events.send(json!({"__snapshot": snap}));
                        }
                        if let Ok(mut subs) = inner.subs.lock() {
                            subs.insert(sub_id, req.events.clone());
                        }
                    }
                }
                let _ = req.reply.send(result);
            }
        }
        return;
    }
    if val.get("method").and_then(|m| m.as_str()) == Some("$/event") {
        if let Some(params) = val.get("params") {
            let sub_id = params.get("sub").and_then(|s| s.as_u64()).unwrap_or(0);
            let is_resync = params.get("resync").and_then(|b| b.as_bool()).unwrap_or(false);
            let count = params
                .get("data")
                .and_then(|d| d.as_array())
                .map(|a| a.len() as u64)
                .unwrap_or(0);
            if !is_resync {
                if let Ok(subs) = inner.subs.lock() {
                    if let Some(tx) = subs.get(&sub_id) {
                        // Forward the full event batch (with a local marker so watch consumer knows batch format).
                        let _ = tx.send(json!({"__events": params.get("data").cloned().unwrap_or(Value::Array(vec![]))}));
                    }
                }
            }
            // Always replenish credit for consumed events (minimum 1 to keep Latest stream flowing).
            let body = json!({"jsonrpc": "2.0", "method": "$/credit", "params": {"sub": sub_id, "n": count.max(1)}})
                .to_string()
                .into_bytes();
            let _ = inner.outbox.send(body);
        }
    }
}

pub fn status_from_rpc(v: &Value) -> rclash_core::config::TailscaleStatus {
    use rclash_core::config::{TailscalePeer, TailscaleStatus};
    let login = v.get("login").cloned().unwrap_or(Value::Null);
    let login_state = login
        .get("state")
        .and_then(|s| s.as_str())
        .unwrap_or("idle")
        .to_owned();
    let peer_from = |p: &Value| -> TailscalePeer {
        TailscalePeer {
            id: p
                .get("id")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned(),
            name: p
                .get("name")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned(),
            dns_name: p
                .get("dnsName")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim_end_matches('.')
                .to_owned(),
            addrs: p
                .get("addrs")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
            os: p
                .get("os")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned(),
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
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
            rx: p.get("rx").and_then(|x| x.as_u64()).unwrap_or(0),
            tx: p.get("tx").and_then(|x| x.as_u64()).unwrap_or(0),
        }
    };
    let own = v.get("own").filter(|x| !x.is_null());
    TailscaleStatus {
        state: v
            .get("state")
            .and_then(|s| s.as_str())
            .unwrap_or("stopped")
            .to_owned(),
        login_state,
        login_url: login
            .get("url")
            .and_then(|u| u.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        login_error: login
            .get("error")
            .and_then(|u| u.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        error: v
            .get("error")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_owned(),
        tailnet_name: v
            .get("name")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_owned(),
        own_ip: own
            .and_then(|p| p.get("addrs"))
            .and_then(|a| a.get(0))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_owned(),
        own_name: own
            .and_then(|p| p.get("name"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_owned(),
        own_hostname: own
            .and_then(|p| p.get("dnsName"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim_end_matches('.')
            .to_owned(),
        exit_node: v
            .get("exitNode")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_owned(),
        peers: v
            .get("peers")
            .and_then(|a| a.as_array())
            .map(|arr| arr.iter().map(peer_from).collect())
            .unwrap_or_default(),
    }
}

/// Applies runtime YAML via Concord's `config.apply` (`source.whole`) over IPC.
/// Writes to a separate `applied_profile.yaml` (never mutating `runtime_config.yaml` on disk)
/// and passes the live HTTP controller address/secret via `host` so telemetry stays intact.
pub async fn apply_yaml_via_ipc(
    ipc: &Arc<ConcordIpcClient>,
    path: &std::path::Path,
    endpoint: &rclash_core::models::CoreEndpoint,
) -> Result<(), rclash_core::CoreError> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| rclash_core::CoreError::Transport(format!("read runtime config: {e}")))?;
    apply_yaml_text_via_ipc(ipc, path, &raw, endpoint).await
}

pub async fn apply_yaml_text_via_ipc(
    ipc: &Arc<ConcordIpcClient>,
    path: &std::path::Path,
    yaml: &str,
    endpoint: &rclash_core::models::CoreEndpoint,
) -> Result<(), rclash_core::CoreError> {
    let mut value: serde_json::Value = serde_yaml_ng::from_str(yaml)
        .map_err(|e| rclash_core::CoreError::Validation(format!("invalid YAML: {e}")))?;
    let mut host_obj = serde_json::Map::new();
    let options_obj = serde_json::Map::new();
    let mut tailscale_inbound = serde_json::json!({"tcp": [], "udp": []});

    if let Some(map) = value.as_object_mut() {
        if let Some(ec) = map.remove("external-controller").and_then(|v| v.as_str().map(str::to_owned)) {
            host_obj.insert("externalController".into(), json!(ec));
        }
        if let Some(sec) = map.remove("secret").and_then(|v| v.as_str().map(str::to_owned)) {
            host_obj.insert("secret".into(), json!(sec));
        }
        // A core that a host drives takes tailnet peer ports from `tailscaleInbound` only.
        if let Some(inb) = map
            .get_mut("mesh")
            .and_then(|m| m.get_mut("tailscale"))
            .and_then(|t| t.as_object_mut())
            .and_then(|t| t.remove("inbound"))
        {
            tailscale_inbound = json!({
                "tcp": inb.get("tcp").cloned().unwrap_or(json!([])),
                "udp": inb.get("udp").cloned().unwrap_or(json!([])),
            });
        }
    }

    if let rclash_core::models::EndpointTransport::Http { base_url, .. } = &endpoint.transport {
        if !host_obj.contains_key("externalController") {
            host_obj.insert(
                "externalController".into(),
                json!(base_url.trim_start_matches("http://")),
            );
        }
    }
    if !host_obj.contains_key("secret") {
        if let Some(sec) = &endpoint.secret {
            host_obj.insert("secret".into(), json!(sec));
        }
    }

    let clean_yaml = serde_yaml_ng::to_string(&value)
        .map_err(|e| rclash_core::CoreError::Serialization(e.to_string()))?;
    let apply_file = if path.file_name().and_then(|s| s.to_str()) == Some("applied_profile.yaml") {
        path.to_path_buf()
    } else {
        match path.parent() {
            Some(dir) => dir.join("applied_profile.yaml"),
            None => std::env::temp_dir().join("rclash_applied_profile.yaml"),
        }
    };
    std::fs::write(&apply_file, clean_yaml.as_bytes()).map_err(|e| {
        rclash_core::CoreError::Transport(format!("write applied_profile.yaml: {e}"))
    })?;
    ipc.call(
        "config.apply",
        json!({
            "source": {
                "whole": {
                    "path": apply_file.to_string_lossy(),
                    "options": Value::Object(options_obj),
                    "host": Value::Object(host_obj),
                    "tailscaleInbound": tailscale_inbound,
                }
            }
        }),
    )
    .await
    .map_err(|e| {
        if e.to_ascii_lowercase().contains("unsupported") || e.contains("host owns") {
            rclash_core::CoreError::Unsupported(e)
        } else {
            rclash_core::CoreError::Transport(e)
        }
    })?;
    Ok(())
}

/// Event-driven `mesh.watch` stream: subscribes to Concord's push notifications and emits a
/// normalized `TailscaleStatus` per snapshot/event. Cancels on drop via `SubGuard`.
pub fn spawn_tailscale_watch(
    client: Option<Arc<ConcordIpcClient>>,
) -> futures::stream::BoxStream<'static, rclash_core::config::TailscaleStatus> {
    use futures::StreamExt as _;
    let Some(ipc) = client else {
        return Box::pin(futures::stream::empty());
    };
    let stream =
        futures::stream::once(async move {
            // Keep the IPC handle alive inside the stream item task wrapper.
            ipc
        })
        .flat_map(|ipc| {
            let ipc2 = Arc::clone(&ipc);
            let (out_tx, out_rx) = tokio::sync::mpsc::unbounded_channel();
            tokio::spawn(async move {
                let params = json!({"network": "tailscale"});
                let Ok((_guard, mut rx)) = ipc2.open_sub("mesh.watch", params).await else {
                    // Fallback: light polling only when mesh.watch is refused.
                    let mut itv = tokio::time::interval(Duration::from_secs(3));
                    loop {
                        itv.tick().await;
                        if ipc2.is_closed() {
                            break;
                        }
                        if let Ok(v) = ipc2
                            .call("mesh.status", json!({"network": "tailscale"}))
                            .await
                        {
                            if out_tx.send(status_from_rpc(&v)).is_err() {
                                break;
                            }
                        }
                    }
                    return;
                };
                while let Some(v) = rx.recv().await {
                    if ipc2.is_closed() {
                        break;
                    }
                    if let Some(snap) = v.get("__snapshot") {
                        if out_tx.send(status_from_rpc(snap)).is_err() {
                            break;
                        }
                    } else if let Some(arr) = v.get("__events").and_then(|d| d.as_array()) {
                        if let Some(last) = arr.last() {
                            if out_tx.send(status_from_rpc(last)).is_err() {
                                break;
                            }
                        }
                    } else if let Some(data) = v.get("data") {
                        if let Some(last) = data.as_array().and_then(|a| a.last()) {
                            if out_tx.send(status_from_rpc(last)).is_err() {
                                break;
                            }
                        }
                    } else if v.get("network").is_some() {
                        if out_tx.send(status_from_rpc(&v)).is_err() {
                            break;
                        }
                    }
                }
                drop(ipc);
            });
            let s = futures::stream::unfold(out_rx, |mut rx| async move {
                rx.recv().await.map(|v| (v, rx))
            });
            s.boxed()
        });
    Box::pin(stream)
}

/// Applies `yaml` via `config.apply` using an explicit controller addr/secret override.
pub async fn apply_yaml_with_ctrl(
    ipc: &Arc<ConcordIpcClient>,
    apply_file: &std::path::Path,
    yaml: &str,
    ctrl_addr: &str,
    secret: &str,
) -> Result<(), rclash_core::CoreError> {
    let mut value: serde_json::Value = serde_yaml_ng::from_str(yaml)
        .map_err(|e| rclash_core::CoreError::Validation(format!("invalid YAML: {e}")))?;
    let mut host_obj = serde_json::Map::new();
    let options_obj = serde_json::Map::new();
    if let Some(map) = value.as_object_mut() {
        map.remove("external-controller");
        map.remove("secret");
    }
    host_obj.insert("externalController".into(), json!(ctrl_addr));
    if !secret.is_empty() {
        host_obj.insert("secret".into(), json!(secret));
    }
    let tailscale_inbound = value
        .get_mut("mesh")
        .and_then(|m| m.get_mut("tailscale"))
        .and_then(|t| t.as_object_mut())
        .and_then(|t| t.remove("inbound"))
        .map(|inb| json!({
            "tcp": inb.get("tcp").cloned().unwrap_or(json!([])),
            "udp": inb.get("udp").cloned().unwrap_or(json!([])),
        }))
        .unwrap_or_else(|| json!({"tcp": [], "udp": []}));
    let clean_yaml = serde_yaml_ng::to_string(&value)
        .map_err(|e| rclash_core::CoreError::Serialization(e.to_string()))?;
    std::fs::write(apply_file, clean_yaml.as_bytes()).map_err(|e| {
        rclash_core::CoreError::Transport(format!("write applied_profile.yaml: {e}"))
    })?;
    ipc.call(
        "config.apply",
        json!({
            "source": {
                "whole": {
                    "path": apply_file.to_string_lossy(),
                    "options": Value::Object(options_obj),
                    "host": Value::Object(host_obj),
                    "tailscaleInbound": tailscale_inbound,
                }
            }
        }),
    )
    .await
    .map_err(|e| {
        if e.to_ascii_lowercase().contains("unsupported") || e.contains("host owns") {
            rclash_core::CoreError::Unsupported(e)
        } else {
            rclash_core::CoreError::Transport(e)
        }
    })?;
    Ok(())
}

/// Applies a profile file that ALREADY EXISTS on disk and is readable by the core (e.g. written
/// by the privileged service into its isolated dir). Never writes to `path` from the App.
pub async fn apply_existing_file_via_ipc(
    ipc: &Arc<ConcordIpcClient>,
    path: &std::path::Path,
    endpoint: &rclash_core::models::CoreEndpoint,
) -> Result<(), rclash_core::CoreError> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| rclash_core::CoreError::Transport(format!("read runtime config: {e}")))?;
    let value: serde_json::Value = serde_yaml_ng::from_str(&raw)
        .map_err(|e| rclash_core::CoreError::Validation(format!("invalid YAML: {e}")))?;
    let mut options_obj = serde_json::Map::new();
    if let Some(map) = value.as_object() {
        if let Some(lan) = map.get("allow-lan").and_then(|v| v.as_bool()) {
            options_obj.insert("allowLan".into(), json!(lan));
        }
        if let Some(mp) = map.get("mixed-port").and_then(|v| v.as_u64()) {
            options_obj.insert("mixedPort".into(), json!(mp));
        }
        if let Some(lv) = map.get("log-level").and_then(|v| v.as_str()) {
            let lv_clean = match lv {
                "warn" => "warning",
                other => other,
            };
            options_obj.insert("logLevel".into(), json!(lv_clean));
        }
        if let Some(ipv6) = map.get("ipv6").and_then(|v| v.as_bool()) {
            options_obj.insert("ipv6".into(), json!(ipv6));
        }
        if let Some(md) = map.get("mode").and_then(|v| v.as_str()) {
            options_obj.insert("mode".into(), json!(md));
        }
    }
    let mut host_obj = serde_json::Map::new();
    if let rclash_core::models::EndpointTransport::Http { base_url, .. } = &endpoint.transport {
        host_obj.insert(
            "externalController".into(),
            json!(base_url.trim_start_matches("http://")),
        );
    }
    if let Some(sec) = &endpoint.secret {
        host_obj.insert("secret".into(), json!(sec));
    }
    ipc.call(
        "config.apply",
        json!({
            "source": {
                "whole": {
                    "path": path.to_string_lossy(),
                    "options": Value::Object(options_obj),
                    "host": Value::Object(host_obj),
                }
            }
        }),
    )
    .await
    .map_err(|e| {
        if e.to_ascii_lowercase().contains("unsupported") || e.contains("host owns") {
            rclash_core::CoreError::Unsupported(e)
        } else {
            rclash_core::CoreError::Transport(e)
        }
    })?;
    Ok(())
}

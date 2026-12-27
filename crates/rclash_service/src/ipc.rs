use crate::recovery::{CrashRecoveryHandler, PeerIdentity};
use crate::security::{
    prepare_isolated_runtime_dir, sanitize_runtime_config, spawn_verified_core, BinaryPolicy,
    ServiceControllerOverride,
};
use rclash_core::config::{write_atomic_secure, CoreEngine, CONCORD_TUN_SERVICE_PROTOCOL};
use rclash_core::CoreError;
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Child;
use tokio::sync::Mutex;

pub const IPC_PROTOCOL_VERSION: u32 = CONCORD_TUN_SERVICE_PROTOCOL;
pub use rclash_core::service_ipc::{
    ServiceRequest, ServiceResponse, DEFAULT_UNIX_SOCKET, DEFAULT_WINDOWS_PIPE, MAX_FRAME_BYTES,
};

pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
) -> Result<(), CoreError> {
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(CoreError::Transport(format!(
            "IPC frame exceeds max size ({} > {MAX_FRAME_BYTES})",
            bytes.len()
        )));
    }
    let len = bytes.len() as u32;
    writer.write_all(&len.to_le_bytes()).await?;
    writer.write_all(bytes).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Option<Vec<u8>>, CoreError> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(CoreError::Io(e)),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(CoreError::Transport(format!(
            "invalid IPC frame length: {len}"
        )));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(Some(buf))
}

const STDERR_TAIL_LIMIT: usize = 4096;
#[cfg(windows)]
const WINDOWS_FORCED_TUN_COOLDOWN: Duration = Duration::from_millis(500);

type StderrTail = Arc<std::sync::Mutex<VecDeque<u8>>>;

fn push_stderr_tail(buf: &StderrTail, chunk: &[u8]) {
    if let Ok(mut guard) = buf.lock() {
        for &b in chunk {
            if guard.len() >= STDERR_TAIL_LIMIT {
                guard.pop_front();
            }
            guard.push_back(b);
        }
    }
}

fn read_stderr_tail(buf: &StderrTail) -> String {
    let Ok(guard) = buf.lock() else {
        return String::new();
    };
    let bytes: Vec<u8> = guard.iter().copied().collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

fn yaml_tun_enabled(yaml: &str) -> bool {
    serde_yaml_ng::from_str::<serde_yaml_ng::Value>(yaml)
        .ok()
        .and_then(|v| {
            v.get("tun")
                .and_then(|tun| tun.get("enable"))
                .and_then(|en| en.as_bool())
        })
        .unwrap_or(false)
}

async fn drain_exit_error(
    engine: CoreEngine,
    status: std::process::ExitStatus,
    stderr_tail: &StderrTail,
    stderr_drain_task: Option<tokio::task::JoinHandle<()>>,
) -> String {
    if let Some(task) = stderr_drain_task {
        let _ = tokio::time::timeout(Duration::from_millis(150), task).await;
    }
    let tail = read_stderr_tail(stderr_tail);
    if tail.is_empty() {
        format!("{} exited prematurely with {status}", engine.display_name())
    } else {
        format!(
            "{} exited prematurely with {status}: {tail}",
            engine.display_name()
        )
    }
}

#[cfg(any(windows, test))]
async fn send_controller_disable_tun(addr: &str, secret: &str) -> Result<(), CoreError> {
    let body = r#"{"tun":{"enable":false}}"#;
    let req = format!(
        "PATCH /configs HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {secret}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );

    tokio::time::timeout(Duration::from_secs(3), async {
        let mut stream = tokio::time::timeout(
            Duration::from_millis(300),
            tokio::net::TcpStream::connect(addr),
        )
        .await
        .map_err(|_| CoreError::Transport(format!("controller connect timed out ({addr})")))?
        .map_err(|e| CoreError::Transport(format!("controller connect failed ({addr}): {e}")))?;
        stream.write_all(req.as_bytes()).await?;
        stream.flush().await?;

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).await?;
        let code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        if !(200..300).contains(&code) {
            return Err(CoreError::Transport(format!(
                "controller disable tun returned HTTP {code}: {}",
                status_line.trim()
            )));
        }
        Ok(())
    })
    .await
    .map_err(|_| CoreError::Transport("timed out waiting for controller tun disable".into()))?
}

struct ActiveSession {
    session_id: u64,
    owner: PeerIdentity,
    child: Child,
    _process_guard: Option<rclash_core::process_guard::CoreProcessGuard>,
    engine: CoreEngine,
    #[cfg_attr(not(windows), allow(dead_code))]
    tun_enabled: bool,
    isolated_runtime_dir: PathBuf,
    config_file: PathBuf,
    controller_addr: String,
    controller_secret: String,
    sysproxy_backup_json: Option<String>,
    stderr_tail: StderrTail,
    concord_ipc_mode: bool,
    stderr_drain_task: Option<tokio::task::JoinHandle<()>>,
}

impl ActiveSession {
    /// Stops the child process and returns `true` if a Windows TUN session required a forced kill
    /// without completing graceful teardown.
    async fn stop(&mut self) -> bool {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            if let Some(task) = self.stderr_drain_task.take() {
                task.abort();
            }
            return false;
        }
        #[cfg(unix)]
        if self.engine == CoreEngine::Concord {
            if let Some(pid) = self.child.id() {
                // Let Concord remove its TUN routes before terminating the process.
                let signaled = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) == 0 };
                if signaled
                    && matches!(
                        tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await,
                        Ok(Ok(_))
                    )
                {
                    if let Some(task) = self.stderr_drain_task.take() {
                        task.abort();
                    }
                    return false;
                }
            }
        }
        #[cfg(windows)]
        let forced_tun_kill = if self.tun_enabled {
            // Ask the controller to close the Wintun adapter and restore routes/DNS synchronously
            // before TerminateProcess touches the core.
            let graceful =
                send_controller_disable_tun(&self.controller_addr, &self.controller_secret)
                    .await
                    .is_ok();
            !graceful
        } else {
            false
        };
        #[cfg(not(windows))]
        let forced_tun_kill = false;

        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
        if let Some(task) = self.stderr_drain_task.take() {
            task.abort();
        }
        forced_tun_kill
    }
}

fn allocate_loopback_controller_addr() -> Result<String, CoreError> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    Ok(addr.to_string())
}

fn generate_controller_secret() -> Result<String, CoreError> {
    let rng = SystemRandom::new();
    let mut bytes = [0u8; 32];
    rng.fill(&mut bytes)
        .map_err(|_| CoreError::Privilege("failed to generate random controller secret".into()))?;
    Ok(hex::encode(bytes))
}

async fn send_controller_reload(
    addr: &str,
    secret: &str,
    config_file: &Path,
) -> Result<(), CoreError> {
    let body = serde_json::to_string(&serde_json::json!({
        "path": config_file.display().to_string(),
    }))
    .map_err(|e| CoreError::Serialization(e.to_string()))?;

    let req = format!(
        "PUT /configs?force=true HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {secret}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );

    tokio::time::timeout(Duration::from_secs(5), async {
        let mut stream = tokio::net::TcpStream::connect(addr).await.map_err(|e| {
            CoreError::Transport(format!("controller connect failed ({addr}): {e}"))
        })?;
        stream.write_all(req.as_bytes()).await?;
        stream.flush().await?;

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).await?;
        let code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        if !(200..300).contains(&code) {
            return Err(CoreError::Transport(format!(
                "controller reload returned HTTP {code}: {}",
                status_line.trim()
            )));
        }
        Ok(())
    })
    .await
    .map_err(|_| CoreError::Transport("timed out waiting for controller reload".into()))?
}

#[cfg(target_os = "macos")]
fn reclaim_memory() {
    extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    unsafe {
        let _ = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
}

#[cfg(not(target_os = "macos"))]
fn reclaim_memory() {}

/// Cross-platform privileged service daemon supervising `mihomo` for authenticated peers.
pub struct ServiceDaemon {
    policy: BinaryPolicy,
    runtime_root: PathBuf,
    recovery_handler: Arc<dyn CrashRecoveryHandler>,
    active: Arc<Mutex<Option<ActiveSession>>>,
    last_exit_error: Arc<Mutex<Option<(PeerIdentity, String)>>>,
    #[cfg(windows)]
    last_forced_tun_stop: Arc<Mutex<Option<tokio::time::Instant>>>,
    next_session_id: Arc<std::sync::atomic::AtomicU64>,
}

/// Returns whether the peer process that started the managed core is still running.
fn peer_process_alive(peer: &PeerIdentity) -> bool {
    let Some(pid) = peer.pid else { return false };
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{OpenProcess, GetExitCodeProcess};
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        unsafe {
            let h = OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                // Access denied means the process exists (and we simply lack query rights).
                return windows_sys::Win32::Foundation::GetLastError() == 5; // ERROR_ACCESS_DENIED
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(h, &mut code);
            windows_sys::Win32::Foundation::CloseHandle(h);
            // STILL_ACTIVE = 259
            ok != 0 && code == 259
        }
    }
    #[cfg(unix)]
    {
        unsafe { libc::kill(pid as i32, 0) == 0 || *libc::__errno_location() == libc::EPERM }
    }
}

impl ServiceDaemon {
    pub fn new(
        policy: BinaryPolicy,
        runtime_root: PathBuf,
        recovery_handler: Arc<dyn CrashRecoveryHandler>,
    ) -> Self {
        Self {
            policy,
            runtime_root,
            recovery_handler,
            active: Arc::new(Mutex::new(None)),
            last_exit_error: Arc::new(Mutex::new(None)),
            #[cfg(windows)]
            last_forced_tun_stop: Arc::new(Mutex::new(None)),
            next_session_id: Arc::new(std::sync::atomic::AtomicU64::new(1)),
        }
    }

    async fn clear_exit_error_for(&self, peer: &PeerIdentity) {
        let mut last_exit = self.last_exit_error.lock().await;
        if last_exit
            .as_ref()
            .is_some_and(|(owner, _)| owner.matches_owner(peer))
        {
            *last_exit = None;
        }
    }

    async fn exit_error_for(&self, peer: &PeerIdentity) -> Option<String> {
        let last_exit = self.last_exit_error.lock().await;
        last_exit
            .as_ref()
            .filter(|(owner, _)| owner.matches_owner(peer))
            .map(|(_, msg)| msg.clone())
    }

    #[cfg(windows)]
    async fn record_forced_tun_stop(&self, forced: bool) {
        if forced {
            *self.last_forced_tun_stop.lock().await = Some(tokio::time::Instant::now());
        }
    }

    #[cfg(not(windows))]
    async fn record_forced_tun_stop(&self, _forced: bool) {}

    pub async fn handle_connection<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: S,
        peer: PeerIdentity,
    ) {
        self.handle_connection_inner(stream, peer, None).await;
    }

    async fn handle_connection_inner<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        mut stream: S,
        peer: PeerIdentity,
        mut first_frame: Option<Vec<u8>>,
    ) {
        let mut owned_session_id: Option<u64> = None;

        loop {
            let frame = match first_frame.take() {
                Some(f) => f,
                None => match read_frame(&mut stream).await {
                    Ok(Some(f)) => f,
                    _ => break,
                },
            };
            let (resp, should_reclaim) = match serde_json::from_slice::<ServiceRequest>(&frame) {
                Ok(req) => {
                    let should_reclaim = matches!(
                        req,
                        ServiceRequest::StartCore { .. }
                            | ServiceRequest::ReloadConfig { .. }
                            | ServiceRequest::StopCore
                    );
                    (
                        self.dispatch_request(req, &peer, &mut owned_session_id)
                            .await,
                        should_reclaim,
                    )
                }
                Err(e) => (
                    ServiceResponse::Error {
                        code: "BAD_REQUEST".into(),
                        message: format!("invalid JSON request: {e}"),
                    },
                    false,
                ),
            };

            let Ok(bytes) = serde_json::to_vec(&resp) else {
                break;
            };
            drop(frame);
            drop(resp);
            let write_res = write_frame(&mut stream, &bytes).await;
            drop(bytes);
            if should_reclaim {
                reclaim_memory();
            }
            if write_res.is_err() {
                break;
            }
        }

        // Persistent IPC EOF: if this connection owned the active core session,
        // immediately terminate the core and invoke OS-exact crash proxy recovery.
        if let Some(sid) = owned_session_id {
            self.cleanup_on_eof(sid).await;
        }
    }

    async fn dispatch_request(
        &self,
        req: ServiceRequest,
        peer: &PeerIdentity,
        owned_session_id: &mut Option<u64>,
    ) -> ServiceResponse {
        match req {
            ServiceRequest::Ping => ServiceResponse::Pong {
                version: env!("CARGO_PKG_VERSION").to_string(),
                protocol_version: IPC_PROTOCOL_VERSION,
            },
            ServiceRequest::Status => {
                let exited = {
                    let mut guard = self.active.lock().await;
                    if let Some(sess) = guard.as_mut() {
                        match sess.child.try_wait() {
                            Ok(Some(status)) => {
                                let sess = guard.take().expect("active session present");
                                Some((sess, status))
                            }
                            _ => {
                                return ServiceResponse::Status {
                                    running: true,
                                    pid: sess.child.id(),
                                    owner_key: Some(sess.owner.owner_key()),
                                    isolated_runtime_dir: Some(sess.isolated_runtime_dir.clone()),
                                    last_exit_error: None,
                                };
                            }
                        }
                    } else {
                        None
                    }
                };
                if let Some((mut sess, status)) = exited {
                    let msg = drain_exit_error(
                        sess.engine,
                        status,
                        &sess.stderr_tail,
                        sess.stderr_drain_task.take(),
                    )
                    .await;
                    let visible = sess.owner.matches_owner(peer).then(|| msg.clone());
                    *self.last_exit_error.lock().await = Some((sess.owner, msg));
                    return ServiceResponse::Status {
                        running: false,
                        pid: None,
                        owner_key: None,
                        isolated_runtime_dir: None,
                        last_exit_error: visible,
                    };
                }
                ServiceResponse::Status {
                    running: false,
                    pid: None,
                    owner_key: None,
                    isolated_runtime_dir: None,
                    last_exit_error: self.exit_error_for(peer).await,
                }
            }
            ServiceRequest::StartCore {
                binary_path,
                expected_sha256,
                config_yaml,
                geodb_sources,
                sysproxy_backup_json,
                controller_addr,
                concord_ipc,
                concord_tsnet_lib,
                engine: explicit_engine,
            } => {
                let mut guard = self.active.lock().await;
                if let Some(existing) = guard.as_mut() {
                    if !existing.owner.matches_owner(peer) {
                        return ServiceResponse::Error {
                            code: "FORBIDDEN".into(),
                            message: "core session is owned by another user".into(),
                        };
                    }
                    if matches!(existing.child.try_wait(), Ok(None)) {
                        let forced = existing.stop().await;
                        self.record_forced_tun_stop(forced).await;
                    } else if let Some(task) = existing.stderr_drain_task.take() {
                        task.abort();
                    }
                    *guard = None;
                }
                self.clear_exit_error_for(peer).await;

                let verified = match self
                    .policy
                    .verify_core_binary(&binary_path, expected_sha256.as_deref())
                {
                    Ok(v) => v,
                    Err(e) => {
                        return ServiceResponse::Error {
                            code: "SECURITY_REJECTED".into(),
                            message: e.to_string(),
                        };
                    }
                };

                let resolved_addr = match controller_addr
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                {
                    Some(addr) => addr,
                    None => match allocate_loopback_controller_addr() {
                        Ok(addr) => addr,
                        Err(e) => {
                            return ServiceResponse::Error {
                                code: "CONTROLLER_ALLOC_FAILED".into(),
                                message: e.to_string(),
                            };
                        }
                    },
                };
                let resolved_secret = match generate_controller_secret() {
                    Ok(s) => s,
                    Err(e) => {
                        return ServiceResponse::Error {
                            code: "SECRET_GEN_FAILED".into(),
                            message: e.to_string(),
                        };
                    }
                };

                let ctrl_ov = ServiceControllerOverride {
                    external_controller: Some(resolved_addr.clone()),
                    external_controller_unix: None,
                    external_controller_pipe: None,
                    secret: Some(resolved_secret.clone()),
                };
                let sanitized_yaml = match sanitize_runtime_config(&config_yaml, Some(&ctrl_ov)) {
                    Ok(y) => y,
                    Err(e) => {
                        return ServiceResponse::Error {
                            code: "YAML_REJECTED".into(),
                            message: e.to_string(),
                        };
                    }
                };

                let (isolated_dir, config_file) = match prepare_isolated_runtime_dir(
                    &self.runtime_root,
                    &peer.owner_key(),
                    &sanitized_yaml,
                    &geodb_sources,
                ) {
                    Ok(paths) => paths,
                    Err(e) => {
                        return ServiceResponse::Error {
                            code: "RUNTIME_DIR_ERROR".into(),
                            message: e.to_string(),
                        };
                    }
                };

                let tun_enabled = yaml_tun_enabled(&sanitized_yaml);
                #[cfg(windows)]
                if tun_enabled {
                    let wait_for = self
                        .last_forced_tun_stop
                        .lock()
                        .await
                        .take()
                        .and_then(|at| WINDOWS_FORCED_TUN_COOLDOWN.checked_sub(at.elapsed()));
                    if let Some(delay) = wait_for {
                        tokio::time::sleep(delay).await;
                    }
                }

                let effective_engine = explicit_engine.unwrap_or_else(|| verified.engine());
                let concord_ipc_active =
                    effective_engine == CoreEngine::Concord && concord_ipc.is_some();
                let mut child = match spawn_verified_core(
                    &verified,
                    &isolated_dir,
                    &config_file,
                    concord_ipc.as_ref(),
                    concord_tsnet_lib.as_deref(),
                    Some(effective_engine),
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        return ServiceResponse::Error {
                            code: "SPAWN_FAILED".into(),
                            message: e.to_string(),
                        };
                    }
                };

                let child_pid = child.id().unwrap_or(0);
                let process_guard = rclash_core::process_guard::CoreProcessGuard::attach_pid(child_pid);
                rclash_core::process_guard::disable_power_throttling_pid(child_pid);
                let stderr_tail: StderrTail = Arc::new(std::sync::Mutex::new(
                    VecDeque::with_capacity(STDERR_TAIL_LIMIT),
                ));
                let stderr_drain_task = child.stderr.take().map(|mut stderr| {
                    let tail = stderr_tail.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 2048];
                        while let Ok(n) = stderr.read(&mut buf).await {
                            if n == 0 {
                                break;
                            }
                            push_stderr_tail(&tail, &buf[..n]);
                            let text = String::from_utf8_lossy(&buf[..n]);
                            for line in text.lines() {
                                if !line.trim().is_empty() {
                                    eprintln!("[rclash_service core] {line}");
                                }
                            }
                        }
                    })
                });

                if concord_ipc_active {
                    if let (Some(mut stdin), Some(info)) =
                        (child.stdin.take(), concord_ipc.as_ref())
                    {
                        use tokio::io::AsyncWriteExt;
                        let _ = stdin
                            .write_all(
                                format!(
                                    "{}
",
                                    info.token
                                )
                                .as_bytes(),
                            )
                            .await;
                        let _ = stdin.shutdown().await;
                        drop(stdin);
                    }
                }
                let pid = child.id().unwrap_or(0);
                let sid = self
                    .next_session_id
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                *owned_session_id = Some(sid);
                *guard = Some(ActiveSession {
                    session_id: sid,
                    owner: peer.clone(),
                    child,
                    _process_guard: process_guard,
                    engine: effective_engine,
                    tun_enabled,
                    isolated_runtime_dir: isolated_dir.clone(),
                    config_file,
                    controller_addr: resolved_addr.clone(),
                    controller_secret: resolved_secret.clone(),
                    sysproxy_backup_json,
                    stderr_tail,
                    stderr_drain_task,
                    concord_ipc_mode: concord_ipc_active,
                });

                ServiceResponse::Started {
                    pid,
                    isolated_runtime_dir: isolated_dir,
                    controller_addr: Some(resolved_addr),
                    controller_secret: Some(resolved_secret),
                }
            }
            ServiceRequest::ReloadConfig { config_yaml } => {
                let (ctrl_addr, ctrl_secret, config_file) = {
                    let mut guard = self.active.lock().await;
                    let Some(sess) = guard.as_mut() else {
                        return ServiceResponse::Error {
                            code: "NOT_RUNNING".into(),
                            message: "no active core session".into(),
                        };
                    };
                    if !sess.owner.matches_owner(peer) {
                        return ServiceResponse::Error {
                            code: "FORBIDDEN".into(),
                            message: "cannot reload another user's core session".into(),
                        };
                    }
                    let ctrl_ov = ServiceControllerOverride {
                        external_controller: Some(sess.controller_addr.clone()),
                        external_controller_unix: None,
                        external_controller_pipe: None,
                        secret: Some(sess.controller_secret.clone()),
                    };
                    let sanitized = match sanitize_runtime_config(&config_yaml, Some(&ctrl_ov)) {
                        Ok(y) => y,
                        Err(e) => {
                            return ServiceResponse::Error {
                                code: "YAML_REJECTED".into(),
                                message: e.to_string(),
                            };
                        }
                    };
                    if let Err(e) = write_atomic_secure(&sess.config_file, sanitized.as_bytes()) {
                        return ServiceResponse::Error {
                            code: "IO_ERROR".into(),
                            message: e.to_string(),
                        };
                    }
                    if sess.concord_ipc_mode {
                        // The host applies via Concord IPC `config.apply` itself; skip HTTP PUT.
                        return ServiceResponse::Reloaded;
                    }
                    (
                        sess.controller_addr.clone(),
                        sess.controller_secret.clone(),
                        sess.config_file.clone(),
                    )
                };

                if let Err(e) = send_controller_reload(&ctrl_addr, &ctrl_secret, &config_file).await
                {
                    return ServiceResponse::Error {
                        code: "RELOAD_FAILED".into(),
                        message: e.to_string(),
                    };
                }
                ServiceResponse::Reloaded
            }
            ServiceRequest::StopCore => {
                let mut guard = self.active.lock().await;
                let Some(sess) = guard.as_ref() else {
                    *owned_session_id = None;
                    return ServiceResponse::Stopped;
                };
                if !sess.owner.matches_owner(peer) {
                    return ServiceResponse::Error {
                        code: "FORBIDDEN".into(),
                        message: "cannot stop another user's core session".into(),
                    };
                }
                if *owned_session_id != Some(sess.session_id) {
                    *owned_session_id = None;
                    return ServiceResponse::Stopped;
                }
                if let Some(mut owned) = guard.take() {
                    let forced = owned.stop().await;
                    self.record_forced_tun_stop(forced).await;
                    self.clear_exit_error_for(peer).await;
                    *owned_session_id = None;
                }
                ServiceResponse::Stopped
            }
        }
    }

    async fn cleanup_on_eof(&self, session_id: u64) {
        // CRITICAL: Only reap the managed core when its owner process is genuinely GONE.
        // Never kill a healthy proxy just because one short-lived IPC connection (e.g. status
        // probe, reload request, or Tailscale control) disconnected while the App is running.
        let owner_alive = {
            let guard = self.active.lock().await;
            match guard.as_ref() {
                Some(s) if s.session_id == session_id => peer_process_alive(&s.owner),
                _ => return,
            }
        };
        if owner_alive {
            return;
        }
        let maybe_session = {
            let mut guard = self.active.lock().await;
            if guard.as_ref().is_some_and(|s| s.session_id == session_id) {
                guard.take()
            } else {
                None
            }
        };

        let cleaned = {
            if let Some(mut sess) = maybe_session {
                let forced = sess.stop().await;
                self.record_forced_tun_stop(forced).await;
                let _ = self
                    .recovery_handler
                    .restore_sysproxy_on_eof(&sess.owner, sess.sysproxy_backup_json.as_deref());
                true
            } else {
                false
            }
        };
        if cleaned {
            reclaim_memory();
        }
    }

    pub async fn shutdown_all(&self) {
        let mut guard = self.active.lock().await;
        if let Some(mut sess) = guard.take() {
            let forced = sess.stop().await;
            self.record_forced_tun_stop(forced).await;
        }
    }

    /// Runs the Unix Domain Socket listener loop until cancelled.
    #[cfg(unix)]
    pub async fn serve_unix(self: Arc<Self>, socket_path: &Path) -> Result<(), CoreError> {
        if let Some(parent) = socket_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if socket_path.exists() {
            let _ = std::fs::remove_file(socket_path);
        }
        let listener = tokio::net::UnixListener::bind(socket_path)?;
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o666));
        }

        loop {
            let (stream, _) = listener.accept().await?;
            let peer = extract_unix_peer_identity(&stream).unwrap_or_default();
            let daemon = self.clone();
            tokio::spawn(async move {
                daemon.handle_connection(stream, peer).await;
            });
        }
    }

    /// Runs the Windows Named Pipe listener loop until `shutdown_rx` signals stop.
    #[cfg(windows)]
    pub async fn serve_windows_pipe(
        self: Arc<Self>,
        pipe_name: &str,
        shutdown_rx: tokio::sync::watch::Receiver<bool>,
    ) -> Result<(), CoreError> {
        self.serve_windows_pipe_with_ready(pipe_name, shutdown_rx, None)
            .await
    }

    /// Runs the Windows Named Pipe listener loop and invokes `on_ready` once the first pipe instance is bound.
    #[cfg(windows)]
    pub async fn serve_windows_pipe_with_ready(
        self: Arc<Self>,
        pipe_name: &str,
        mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
        on_ready: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<(), CoreError> {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

        struct OwnedSd(PSECURITY_DESCRIPTOR);
        impl Drop for OwnedSd {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        LocalFree(self.0.cast());
                    }
                }
            }
        }

        fn create_pipe_instance(
            pipe_name: &str,
            first: bool,
            sd: PSECURITY_DESCRIPTOR,
        ) -> Result<NamedPipeServer, CoreError> {
            let mut sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            let mut opts = ServerOptions::new();
            opts.first_pipe_instance(first).reject_remote_clients(true);
            unsafe {
                opts.create_with_security_attributes_raw(
                    pipe_name,
                    (&mut sa as *mut SECURITY_ATTRIBUTES).cast(),
                )
            }
            .map_err(CoreError::Io)
        }

        let sddl: Vec<u16> = OsStr::new("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;AU)")
            .encode_wide()
            .chain(Some(0))
            .collect();
        let mut raw_sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut raw_sd,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(CoreError::Io(std::io::Error::last_os_error()));
        }
        let sd = OwnedSd(raw_sd);

        let mut server = create_pipe_instance(pipe_name, true, sd.0)?;
        if let Some(ready) = on_ready {
            ready();
        }
        loop {
            tokio::select! {
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                res = server.connect() => {
                    // Critical resilience: NEVER let a single client disconnect or transient pipe
                    // error terminate the service's pipe server. Recreate the listening instance and keep serving.
                    let mut connected = server;
                    loop {
                        match create_pipe_instance(pipe_name, false, sd.0) {
                            Ok(srv) => { server = srv; break; }
                            Err(e) => {
                                eprintln!("[rclash_service] create_pipe_instance failed: {e}");
                                tokio::time::sleep(Duration::from_millis(200)).await;
                            }
                        }
                    }
                    if let Err(ce) = res {
                        eprintln!("[rclash_service] pipe connect() error (client disconnected early): {ce}");
                        continue;
                    }
                    let daemon = self.clone();
                    match extract_windows_pipe_peer_identity_by_pid(&connected) {
                        Ok(peer) => {
                            tokio::spawn(async move {
                                daemon.handle_connection(connected, peer).await;
                            });
                        }
                        Err(pid_err) => {
                            tokio::spawn(async move {
                                match read_frame(&mut connected).await {
                                    Ok(Some(first_frame)) => {
                                        match extract_windows_pipe_peer_identity_impersonate(&connected) {
                                            Ok(peer) => {
                                                daemon
                                                    .handle_connection_inner(
                                                        connected,
                                                        peer,
                                                        Some(first_frame),
                                                    )
                                                    .await;
                                            }
                                            Err(imp_err) => {
                                                eprintln!(
                                                    "[rclash_service] rejected pipe client (pid={pid_err}; impersonate={imp_err})"
                                                );
                                            }
                                        }
                                    }
                                    Ok(None) => {}
                                    Err(err) => {
                                        eprintln!(
                                            "[rclash_service] pipe client read before auth failed (pid={pid_err}; read={err})"
                                        );
                                    }
                                }
                            });
                        }
                    }
                }
            }
        }
        self.shutdown_all().await;
        Ok(())
    }
}

#[cfg(windows)]
struct OwnedWinHandle(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
impl Drop for OwnedWinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn extract_sid_from_token(
    token: windows_sys::Win32::Foundation::HANDLE,
) -> Result<String, CoreError> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_USER};

    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return Err(CoreError::Privilege(format!(
            "GetTokenInformation size failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    let mut buf = vec![0u8; needed as usize];
    if unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    } == 0
    {
        return Err(CoreError::Privilege(format!(
            "GetTokenInformation failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    let token_user = unsafe { &*(buf.as_ptr().cast::<TOKEN_USER>()) };
    let mut sid_wstr: windows_sys::core::PWSTR = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(token_user.User.Sid, &mut sid_wstr) } == 0
        || sid_wstr.is_null()
    {
        return Err(CoreError::Privilege(format!(
            "ConvertSidToStringSidW failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    let sid = unsafe {
        let mut len = 0usize;
        while *sid_wstr.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(sid_wstr, len));
        LocalFree(sid_wstr.cast());
        s
    };
    Ok(sid)
}

#[cfg(windows)]
fn extract_windows_pipe_peer_identity_by_pid(
    pipe: &tokio::net::windows::named_pipe::NamedPipeServer,
) -> Result<PeerIdentity, CoreError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Security::TOKEN_QUERY;
    use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let handle = pipe.as_raw_handle() as HANDLE;
    let mut pid = 0u32;
    if unsafe { GetNamedPipeClientProcessId(handle, &mut pid) } == 0 || pid == 0 {
        return Err(CoreError::Privilege(format!(
            "GetNamedPipeClientProcessId failed: {}",
            std::io::Error::last_os_error()
        )));
    }

    let proc_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if proc_handle.is_null() {
        return Err(CoreError::Privilege(format!(
            "OpenProcess({pid}) failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    let _proc_guard = OwnedWinHandle(proc_handle);

    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(proc_handle, TOKEN_QUERY, &mut token) } == 0 || token.is_null() {
        return Err(CoreError::Privilege(format!(
            "OpenProcessToken({pid}) failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    let _token_guard = OwnedWinHandle(token);
    let sid = extract_sid_from_token(token)?;

    Ok(PeerIdentity {
        uid: None,
        gid: None,
        pid: Some(pid),
        windows_sid: Some(sid),
    })
}

#[cfg(windows)]
fn extract_windows_pipe_peer_identity_impersonate(
    pipe: &tokio::net::windows::named_pipe::NamedPipeServer,
) -> Result<PeerIdentity, CoreError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Security::{RevertToSelf, TOKEN_QUERY};
    use windows_sys::Win32::System::Pipes::{
        GetNamedPipeClientProcessId, ImpersonateNamedPipeClient,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

    let handle = pipe.as_raw_handle() as HANDLE;
    let mut pid = 0u32;
    unsafe {
        let _ = GetNamedPipeClientProcessId(handle, &mut pid);
    }

    if unsafe { ImpersonateNamedPipeClient(handle) } == 0 {
        return Err(CoreError::Privilege(format!(
            "ImpersonateNamedPipeClient failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    let mut token: HANDLE = std::ptr::null_mut();
    let open_ok = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) };
    unsafe {
        let _ = RevertToSelf();
    }
    if open_ok == 0 || token.is_null() {
        return Err(CoreError::Privilege(format!(
            "OpenThreadToken failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    let _token_guard = OwnedWinHandle(token);
    let sid = extract_sid_from_token(token)?;

    Ok(PeerIdentity {
        uid: None,
        gid: None,
        pid: (pid > 0).then_some(pid),
        windows_sid: Some(sid),
    })
}

#[cfg(unix)]
pub fn extract_unix_peer_identity(
    stream: &tokio::net::UnixStream,
) -> Result<PeerIdentity, CoreError> {
    use std::os::unix::io::AsRawFd;
    let fd = stream.as_raw_fd();

    #[cfg(target_os = "linux")]
    {
        let mut cred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(CoreError::Io(std::io::Error::last_os_error()));
        }
        Ok(PeerIdentity {
            uid: Some(cred.uid),
            gid: Some(cred.gid),
            pid: Some(cred.pid as u32),
            windows_sid: None,
        })
    }

    #[cfg(target_os = "macos")]
    {
        let mut uid: libc::uid_t = 0;
        let mut gid: libc::gid_t = 0;
        let rc = unsafe { libc::getpeereid(fd, &mut uid, &mut gid) };
        if rc != 0 {
            return Err(CoreError::Io(std::io::Error::last_os_error()));
        }
        let mut pid: libc::pid_t = 0;
        let mut pid_len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
        const SOL_LOCAL: libc::c_int = 0;
        const LOCAL_PEERPID: libc::c_int = 0x002;
        let pid_rc = unsafe {
            libc::getsockopt(
                fd,
                SOL_LOCAL,
                LOCAL_PEERPID,
                (&mut pid as *mut libc::pid_t).cast(),
                &mut pid_len,
            )
        };
        Ok(PeerIdentity {
            uid: Some(uid),
            gid: Some(gid),
            pid: (pid_rc == 0 && pid > 0).then_some(pid as u32),
            windows_sid: None,
        })
    }

    #[cfg(all(not(target_os = "linux"), not(target_os = "macos")))]
    {
        let _ = fd;
        Ok(PeerIdentity::default())
    }
}

#[cfg(test)]
mod tests {
    use super::{send_controller_disable_tun, yaml_tun_enabled};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn yaml_tun_enabled_reads_nested_enable_flag() {
        assert!(yaml_tun_enabled("mixed-port: 7890\ntun:\n  enable: true\n"));
        assert!(!yaml_tun_enabled(
            "mixed-port: 7890\ntun:\n  enable: false\n"
        ));
        assert!(!yaml_tun_enabled("mixed-port: 7890\nmode: rule\n"));
    }

    #[tokio::test]
    async fn send_controller_disable_tun_patches_configs() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            sock.write_all(
                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
            req
        });

        send_controller_disable_tun(&addr, "test-secret")
            .await
            .unwrap();
        let req = server.await.unwrap();
        assert!(req.starts_with("PATCH /configs HTTP/1.1"));
        assert!(req.contains("Authorization: Bearer test-secret"));
        assert!(req.ends_with(r#"{"tun":{"enable":false}}"#));
    }
}

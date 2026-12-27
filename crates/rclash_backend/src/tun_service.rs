use rclash_core::config::{CoreEngine, TunPrivilegeTrack, CONCORD_TUN_SERVICE_PROTOCOL};
#[cfg(windows)]
use rclash_core::service_ipc::DEFAULT_WINDOWS_PIPE;
use rclash_core::service_ipc::{
    ServiceRequest, ServiceResponse, DEFAULT_UNIX_SOCKET, MAX_FRAME_BYTES,
};
use rclash_core::CoreError;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const LINUX_MIHOMO_CAPS: &str = "cap_net_admin,cap_net_bind_service,cap_net_raw=+ep";

trait AsyncIpcStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncIpcStream for T {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceStatusInfo {
    pub running: bool,
    pub pid: Option<u32>,
    pub last_exit_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceStartedSession {
    pub pid: u32,
    pub isolated_runtime_dir: PathBuf,
    pub controller_addr: Option<String>,
    pub controller_secret: Option<String>,
}

/// Persistent IPC client connected to `rclash_service`.
/// Dropping this client closes the IPC socket, immediately triggering EOF core shutdown
/// and OS-level System Proxy crash recovery in `rclash_service`.
pub struct ServiceIpcClient {
    stream: Box<dyn AsyncIpcStream>,
}

impl ServiceIpcClient {
    #[cfg(unix)]
    pub async fn connect_unix(socket_path: &Path) -> Result<Self, CoreError> {
        let stream = tokio::net::UnixStream::connect(socket_path)
            .await
            .map_err(|e| {
                CoreError::Transport(format!(
                    "failed to connect to rclash_service ({}): {e}",
                    socket_path.display()
                ))
            })?;
        Ok(Self {
            stream: Box::new(stream),
        })
    }

    #[cfg(windows)]
    pub async fn connect_pipe(pipe_name: &str) -> Result<Self, CoreError> {
        use tokio::net::windows::named_pipe::ClientOptions;
        let client =
            crate::retry::retry_on_pipe_busy(
                || async move { ClientOptions::new().open(pipe_name) },
            )
            .await
            .map_err(|e| CoreError::Transport(format!("failed to open pipe {pipe_name}: {e}")))?;
        Ok(Self {
            stream: Box::new(client),
        })
    }

    pub async fn connect_default() -> Result<Self, CoreError> {
        #[cfg(unix)]
        {
            Self::connect_unix(Path::new(DEFAULT_UNIX_SOCKET)).await
        }
        #[cfg(windows)]
        {
            Self::connect_pipe(DEFAULT_WINDOWS_PIPE).await
        }
    }

    pub async fn send_request(
        &mut self,
        req: &ServiceRequest,
    ) -> Result<ServiceResponse, CoreError> {
        let bytes = serde_json::to_vec(req).map_err(|e| CoreError::Serialization(e.to_string()))?;
        if bytes.len() > MAX_FRAME_BYTES {
            return Err(CoreError::Transport("IPC request too large".into()));
        }
        let len = bytes.len() as u32;
        self.stream.write_all(&len.to_le_bytes()).await?;
        self.stream.write_all(&bytes).await?;
        self.stream.flush().await?;

        let mut len_buf = [0u8; 4];
        self.stream.read_exact(&mut len_buf).await?;
        let resp_len = u32::from_le_bytes(len_buf) as usize;
        if resp_len == 0 || resp_len > MAX_FRAME_BYTES {
            return Err(CoreError::Transport(format!(
                "invalid IPC response length: {resp_len}"
            )));
        }
        let mut resp_buf = vec![0u8; resp_len];
        self.stream.read_exact(&mut resp_buf).await?;
        serde_json::from_slice(&resp_buf).map_err(|e| CoreError::Serialization(e.to_string()))
    }

    pub async fn ping(&mut self) -> Result<(String, u32), CoreError> {
        match self.send_request(&ServiceRequest::Ping).await? {
            ServiceResponse::Pong {
                version,
                protocol_version,
            } => Ok((version, protocol_version)),
            ServiceResponse::Error { code, message } => {
                Err(CoreError::Privilege(format!("{code}: {message}")))
            }
            other => Err(CoreError::Transport(format!(
                "unexpected Ping response: {other:?}"
            ))),
        }
    }

    pub async fn status(&mut self) -> Result<(bool, Option<u32>), CoreError> {
        let info = self.status_detail().await?;
        Ok((info.running, info.pid))
    }

    pub async fn status_detail(&mut self) -> Result<ServiceStatusInfo, CoreError> {
        match self.send_request(&ServiceRequest::Status).await? {
            ServiceResponse::Status {
                running,
                pid,
                last_exit_error,
                ..
            } => Ok(ServiceStatusInfo {
                running,
                pid,
                last_exit_error,
            }),
            ServiceResponse::Error { code, message } => {
                Err(CoreError::Privilege(format!("{code}: {message}")))
            }
            other => Err(CoreError::Transport(format!(
                "unexpected Status response: {other:?}"
            ))),
        }
    }

    pub async fn start_core(
        &mut self,
        binary_path: PathBuf,
        expected_sha256: Option<String>,
        config_yaml: String,
        geodb_sources: Vec<(String, PathBuf)>,
        sysproxy_backup_json: Option<String>,
        controller_addr: Option<String>,
        concord_ipc: Option<rclash_core::service_ipc::ConcordIpcLaunch>,
        concord_tsnet_lib: Option<PathBuf>,
        engine: Option<CoreEngine>,
    ) -> Result<ServiceStartedSession, CoreError> {
        let req = ServiceRequest::StartCore {
            binary_path,
            expected_sha256,
            engine,
            config_yaml,
            geodb_sources,
            sysproxy_backup_json,
            controller_addr,
            concord_ipc,
            concord_tsnet_lib,
        };
        match self.send_request(&req).await? {
            ServiceResponse::Started {
                pid,
                isolated_runtime_dir,
                controller_addr,
                controller_secret,
            } => Ok(ServiceStartedSession {
                pid,
                isolated_runtime_dir,
                controller_addr,
                controller_secret,
            }),
            ServiceResponse::Error { code, message } => {
                Err(CoreError::Privilege(format!("{code}: {message}")))
            }
            other => Err(CoreError::Transport(format!(
                "unexpected StartCore response: {other:?}"
            ))),
        }
    }

    pub async fn reload_config(&mut self, config_yaml: String) -> Result<(), CoreError> {
        match self
            .send_request(&ServiceRequest::ReloadConfig { config_yaml })
            .await?
        {
            ServiceResponse::Reloaded => Ok(()),
            ServiceResponse::Error { code, message } => {
                Err(CoreError::Privilege(format!("{code}: {message}")))
            }
            other => Err(CoreError::Transport(format!(
                "unexpected ReloadConfig response: {other:?}"
            ))),
        }
    }

    pub async fn stop_core(&mut self) -> Result<(), CoreError> {
        match self.send_request(&ServiceRequest::StopCore).await? {
            ServiceResponse::Stopped => Ok(()),
            ServiceResponse::Error { code, message } => {
                Err(CoreError::Privilege(format!("{code}: {message}")))
            }
            other => Err(CoreError::Transport(format!(
                "unexpected StopCore response: {other:?}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunTrackStatus {
    pub track: TunPrivilegeTrack,
    pub service_reachable: bool,
    pub protocol_version: Option<u32>,
    pub guidance: String,
}

impl TunTrackStatus {
    pub fn supports_engine(&self, engine: CoreEngine) -> bool {
        self.protocol_version.is_some_and(|version| {
            engine != CoreEngine::Concord || version >= CONCORD_TUN_SERVICE_PROTOCOL
        })
    }
}

/// Coordinates Dual-Track TUN privilege (`rclash_service` vs non-service fallback).
#[derive(Debug, Clone)]
pub struct DualTrackTunManager {
    pub socket_path: PathBuf,
}

impl Default for DualTrackTunManager {
    fn default() -> Self {
        Self {
            socket_path: PathBuf::from(DEFAULT_UNIX_SOCKET),
        }
    }
}

impl DualTrackTunManager {
    pub fn new(socket_path: PathBuf) -> Self {
        Self { socket_path }
    }

    pub async fn detect_available_track(&self) -> TunTrackStatus {
        #[cfg(unix)]
        let connected = ServiceIpcClient::connect_unix(&self.socket_path).await;
        #[cfg(windows)]
        let connected = ServiceIpcClient::connect_pipe(DEFAULT_WINDOWS_PIPE).await;

        if let Ok(mut client) = connected {
            if let Ok((_, version)) = client.ping().await {
                return TunTrackStatus {
                    track: TunPrivilegeTrack::Service,
                    service_reachable: true,
                    protocol_version: Some(version),
                    guidance: "rclash_service is active for passwordless TUN".into(),
                };
            }
        }

        TunTrackStatus {
            track: TunPrivilegeTrack::Fallback,
            service_reachable: false,
            protocol_version: None,
            guidance: fallback_guidance(),
        }
    }
}

fn fallback_guidance() -> String {
    #[cfg(target_os = "macos")]
    {
        "Install rclash_service (LaunchDaemon) to enable TUN mode.".into()
    }
    #[cfg(target_os = "windows")]
    {
        "Install rclash_service (Windows Service) to enable TUN mode.".into()
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        format!(
            "Install rclash_service (systemd) or grant capabilities with `pkexec setcap '{LINUX_MIHOMO_CAPS}' <mihomo>` (falls back to pkexec on nosuid mounts)."
        )
    }
}

/// Builds the Linux `pkexec setcap` command for non-service TUN fallback.
pub fn linux_setcap_command(mihomo_bin: &Path) -> Vec<String> {
    vec![
        "pkexec".into(),
        "setcap".into(),
        LINUX_MIHOMO_CAPS.into(),
        mihomo_bin.display().to_string(),
    ]
}

/// Parses `/proc/mounts` contents to check if `path` resides on a `nosuid` mount
/// (where file capabilities like `cap_net_admin` are ignored by the Linux kernel).
pub fn is_path_on_nosuid_mount(path: &Path, proc_mounts_content: &str) -> bool {
    let target = path.to_string_lossy();
    let mut best_mount_len = 0usize;
    let mut best_has_nosuid = false;

    for line in proc_mounts_content.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }
        let mount_point = parts[1].replace(r"\040", " ");
        let options = parts[3];

        let matches = if mount_point == "/" {
            target.starts_with('/')
        } else {
            target == mount_point || target.starts_with(&format!("{mount_point}/"))
        };
        if matches && mount_point.len() >= best_mount_len {
            best_mount_len = mount_point.len();
            best_has_nosuid = options.split(',').any(|opt| opt == "nosuid");
        }
    }

    best_has_nosuid
}

pub fn trusted_service_bin_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/Library/Application Support/Rclash/service/bin")
    }
    #[cfg(target_os = "windows")]
    {
        PathBuf::from(r"C:\ProgramData\Rclash\bin")
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        PathBuf::from("/usr/local/lib/rclash/bin")
    }
}

pub fn trusted_service_core_path(engine: CoreEngine) -> PathBuf {
    trusted_service_bin_dir().join(engine.executable_name())
}

pub fn trusted_service_mihomo_path() -> PathBuf {
    trusted_service_core_path(CoreEngine::Mihomo)
}

pub fn sh_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\"'\"'"))
}

pub fn applescript_escape(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

pub fn service_install_command(service_bin: &Path, mihomo_bin: Option<&Path>) -> Vec<String> {
    service_install_command_for_engine(service_bin, CoreEngine::Mihomo, mihomo_bin)
}

pub fn service_install_command_for_engine(
    service_bin: &Path,
    engine: CoreEngine,
    core_bin: Option<&Path>,
) -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        let app_support_dir = "/Library/Application Support/Rclash";
        let service_dir = "/Library/Application Support/Rclash/service";
        let bin_dir = "/Library/Application Support/Rclash/service/bin";
        let runtime_dir = "/Library/Application Support/Rclash/service/runtime";
        let installed_svc = "/Library/Application Support/Rclash/service/bin/rclash_service";
        let installed_core = trusted_service_core_path(engine).display().to_string();
        let plist = "/Library/LaunchDaemons/io.rclash.service.plist";
        let svc_src = sh_single_quote(&service_bin.display().to_string());

        let mut parts = vec![
            format!(
                "mkdir -p {} {}",
                sh_single_quote(bin_dir),
                sh_single_quote(runtime_dir)
            ),
            format!(
                "chown root:wheel {} {} {} {}",
                sh_single_quote(app_support_dir),
                sh_single_quote(service_dir),
                sh_single_quote(bin_dir),
                sh_single_quote(runtime_dir)
            ),
            format!(
                "chmod 755 {} {} {} {}",
                sh_single_quote(app_support_dir),
                sh_single_quote(service_dir),
                sh_single_quote(bin_dir),
                sh_single_quote(runtime_dir)
            ),
            format!("cp -f {svc_src} {}", sh_single_quote(installed_svc)),
            format!("chown root:wheel {}", sh_single_quote(installed_svc)),
            format!("chmod 755 {}", sh_single_quote(installed_svc)),
        ];
        if let Some(m_bin) = core_bin {
            let m_src = sh_single_quote(&m_bin.display().to_string());
            parts.push(format!(
                "cp -f {m_src} {}",
                sh_single_quote(&installed_core)
            ));
            parts.push(format!(
                "chown root:wheel {}",
                sh_single_quote(&installed_core)
            ));
            parts.push(format!("chmod 755 {}", sh_single_quote(&installed_core)));
        }
        parts.push(format!(
            "{} --print-install-unit > {}",
            sh_single_quote(installed_svc),
            sh_single_quote(plist)
        ));
        parts.push(format!("chown root:wheel {}", sh_single_quote(plist)));
        parts.push(format!("chmod 644 {}", sh_single_quote(plist)));
        parts.push(format!(
            "(launchctl bootout system {} 2>/dev/null || true; sleep 0.2)",
            sh_single_quote(plist)
        ));
        parts.push(format!(
            "launchctl bootstrap system {}",
            sh_single_quote(plist)
        ));

        let shell_cmd = parts.join(" && ");
        vec![
            "osascript".into(),
            "-e".into(),
            format!(
                "do shell script \"{}\" with administrator privileges",
                applescript_escape(&shell_cmd)
            ),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        let cmd = vec![
            service_bin.display().to_string(),
            "--install-service".into(),
            "--service-src".into(),
            service_bin.display().to_string(),
        ];
        // Cores always run from user directories; never copy core binaries into ProgramData.
        let _ = (engine, core_bin);
        cmd
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let bin_dir = "/usr/local/lib/rclash/bin";
        let installed_svc = "/usr/local/lib/rclash/bin/rclash_service";
        let installed_core = trusted_service_core_path(engine).display().to_string();
        let svc_src = sh_single_quote(&service_bin.display().to_string());
        let mut parts = vec![
            format!("mkdir -p {bin_dir}"),
            format!("cp -f {svc_src} {installed_svc}"),
            format!("chmod 755 {installed_svc}"),
        ];
        if let Some(m_bin) = core_bin {
            let m_src = sh_single_quote(&m_bin.display().to_string());
            parts.push(format!("cp -f {m_src} {installed_core}"));
            parts.push(format!("chmod 755 {installed_core}"));
        }
        parts.push(format!(
            "{installed_svc} --print-install-unit > /etc/systemd/system/rclash-service.service"
        ));
        parts.push("systemctl daemon-reload".into());
        parts.push("systemctl enable --now rclash-service".into());
        vec![
            "pkexec".into(),
            "sh".into(),
            "-c".into(),
            parts.join(" && "),
        ]
    }
}

pub fn service_sync_core_command(engine: CoreEngine, core_bin: &Path) -> Vec<String> {
    service_sync_core_slot_command(engine, core_bin, false)
}

pub fn trusted_core_slot(engine: CoreEngine, alternate: bool) -> PathBuf {
    if alternate {
        trusted_service_bin_dir()
            .join("alternate")
            .join(engine.executable_name())
    } else {
        trusted_service_core_path(engine)
    }
}

pub fn service_sync_core_slot_command(
    engine: CoreEngine,
    core_bin: &Path,
    alternate: bool,
) -> Vec<String> {
    let installed_core_path = trusted_core_slot(engine, alternate);
    let directory = installed_core_path.parent().unwrap().display().to_string();
    #[cfg(target_os = "macos")]
    {
        let bin_dir = directory.as_str();
        let installed_core = installed_core_path.display().to_string();
        let m_src = sh_single_quote(&core_bin.display().to_string());
        let shell_cmd = [
            format!("mkdir -p {}", sh_single_quote(bin_dir)),
            format!("chown root:wheel {}", sh_single_quote(bin_dir)),
            format!("chmod 755 {}", sh_single_quote(bin_dir)),
            format!("cp -f {m_src} {}", sh_single_quote(&installed_core)),
            format!("chown root:wheel {}", sh_single_quote(&installed_core)),
            format!("chmod 755 {}", sh_single_quote(&installed_core)),
        ]
        .join(" && ");
        vec![
            "osascript".into(),
            "-e".into(),
            format!(
                "do shell script \"{}\" with administrator privileges",
                applescript_escape(&shell_cmd)
            ),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        let _ = directory;
        let installed_svc = Path::new(r"C:\ProgramData\Rclash\bin\rclash_service.exe");
        let svc_exe = if installed_svc.is_file() {
            installed_svc.to_path_buf()
        } else {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("rclash_service.exe")))
                .filter(|p| p.is_file())
                .unwrap_or_else(|| installed_svc.to_path_buf())
        };
        vec![
            svc_exe.display().to_string(),
            "--sync-core".into(),
            "--core-src".into(),
            core_bin.display().to_string(),
            "--core-dst".into(),
            installed_core_path.display().to_string(),
        ]
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let installed_core = installed_core_path.display().to_string();
        let m_src = sh_single_quote(&core_bin.display().to_string());
        vec![
            "pkexec".into(),
            "sh".into(),
            "-c".into(),
            format!(
                "mkdir -p {directory} && cp -f {m_src} {installed_core} && chmod 755 {installed_core}"
            ),
        ]
    }
}

pub fn service_sync_mihomo_command(mihomo_bin: &Path) -> Vec<String> {
    service_sync_core_command(CoreEngine::Mihomo, mihomo_bin)
}

pub fn service_uninstall_command() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        vec![
            "osascript".into(),
            "-e".into(),
            "do shell script \"launchctl bootout system /Library/LaunchDaemons/io.rclash.service.plist || true; rm -f /Library/LaunchDaemons/io.rclash.service.plist\" with administrator privileges".into(),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        let installed_svc = Path::new(r"C:\ProgramData\Rclash\bin\rclash_service.exe");
        if installed_svc.is_file() {
            return vec![
                installed_svc.display().to_string(),
                "--uninstall-service".into(),
            ];
        }
        if let Some(sibling) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("rclash_service.exe")))
            .filter(|p| p.is_file())
        {
            return vec![sibling.display().to_string(), "--uninstall-service".into()];
        }
        vec![
            "cmd".into(),
            "/C".into(),
            "sc.exe stop RclashService >nul 2>&1 & sc.exe delete RclashService >nul 2>&1 & exit /b 0".into(),
        ]
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        vec![
            "pkexec".into(),
            "sh".into(),
            "-c".into(),
            "systemctl disable --now rclash-service || true; rm -f /etc/systemd/system/rclash-service.service && systemctl daemon-reload".into(),
        ]
    }
}

/// Helper readiness states, mirroring FlClash's `HelperReadiness` (helper_client.dart).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceReadiness {
    Ready,
    NotReady,
}

/// FlClash-style readiness check (`_readyFromOk` + `_installedCopyIsCurrent`):
/// 1. Service responds to `ping` over its IPC endpoint and speaks a compatible protocol;
/// 2. The installed service binary matches the packaged `rclash_service.exe` byte-for-byte
///    (so an outdated installed service is never trusted or allowed to reject new cores).
pub async fn service_readiness() -> ServiceReadiness {
    if let Ok(mut client) = ServiceIpcClient::connect_default().await {
        match client.ping().await {
            Ok((_, protocol_version)) => {
                if protocol_version != rclash_core::config::CONCORD_TUN_SERVICE_PROTOCOL {
                    return ServiceReadiness::NotReady;
                }
            }
            Err(_) => return ServiceReadiness::NotReady,
        }
    } else {
        return ServiceReadiness::NotReady;
    }

    #[cfg(target_os = "windows")]
    {
        let Some(packaged) = packaged_service_binary_path() else {
            return ServiceReadiness::NotReady;
        };
        let installed = PathBuf::from(r"C:\ProgramData\Rclash\bin\rclash_service.exe");
        if !installed_copy_is_current(&installed, &packaged) {
            return ServiceReadiness::NotReady;
        }
    }
    ServiceReadiness::Ready
}

/// Path to `rclash_service.exe` shipped beside the running desktop app executable.
pub fn packaged_service_binary_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let p = dir.join(if cfg!(windows) {
        "rclash_service.exe"
    } else {
        "rclash_service"
    });
    p.is_file().then_some(p)
}

#[cfg(target_os = "windows")]
fn installed_copy_is_current(installed: &std::path::Path, packaged: &std::path::Path) -> bool {
    match (std::fs::read(installed), std::fs::read(packaged)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

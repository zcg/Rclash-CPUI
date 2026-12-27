use crate::client::MihomoClient;
use crate::subscription::fetch_url;
use crate::tun_service::ServiceIpcClient;
use flate2::read::{DeflateDecoder, GzDecoder};
use rclash_core::config::{
    write_atomic_secure, AppPaths, CoreChannel, CoreEngine, SubscriptionProxyMode,
};
use rclash_core::models::{CoreEndpoint, EndpointTransport, TlsMode};
use rclash_core::traits::CoreBackend;
use rclash_core::{BackendCapabilities, CoreError};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{oneshot, watch, Mutex};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollisionKind {
    PortInUse { port: u16, suggested_port: u16 },
    ClashVergeRunning { endpoint_hint: String },
    TunInterfaceInUse { device: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CollisionReport {
    pub collisions: Vec<CollisionKind>,
    pub suggested_port: u16,
}

impl CollisionReport {
    pub fn has_collisions(&self) -> bool {
        !self.collisions.is_empty()
    }
}

/// Checks for mixed-port occupancy, active Clash Verge Rev controller sockets, and TUN conflicts.
pub fn detect_collisions(
    mixed_port: u16,
    allow_lan: bool,
    tun_enabled: bool,
    verge_socket_override: Option<&Path>,
) -> CollisionReport {
    let mut collisions = Vec::new();
    let mut suggested_port = mixed_port;

    if !is_port_available(mixed_port, allow_lan, tun_enabled) {
        suggested_port = find_available_port(mixed_port.saturating_add(1), allow_lan);
        collisions.push(CollisionKind::PortInUse {
            port: mixed_port,
            suggested_port,
        });
    }

    if let Some(hint) = detect_active_verge_controller(verge_socket_override) {
        collisions.push(CollisionKind::ClashVergeRunning {
            endpoint_hint: hint,
        });
    }

    if tun_enabled {
        if let Some(dev) = detect_active_tun_collision() {
            collisions.push(CollisionKind::TunInterfaceInUse { device: dev });
        }
    }

    CollisionReport {
        collisions,
        suggested_port,
    }
}

pub fn is_port_available(port: u16, allow_lan: bool, allow_cross_uid_time_wait: bool) -> bool {
    let ip = if allow_lan {
        [0, 0, 0, 0]
    } else {
        [127, 0, 0, 1]
    };
    let addr = SocketAddr::from((ip, port));

    // On macOS, an exclusive bind catches overlapping wildcard and loopback listeners.
    #[cfg(target_os = "macos")]
    let bind = macos_exclusive_bind(addr);
    #[cfg(not(target_os = "macos"))]
    let bind = TcpListener::bind(addr).map(drop);
    match bind {
        Ok(()) => return true,
        Err(err) if err.kind() == ErrorKind::AddrInUse => {}
        Err(_) => return false,
    }

    // A closed connection in TIME_WAIT can block bind even after the listener exits.
    if !(cfg!(target_os = "macos") || allow_cross_uid_time_wait)
        || !tcp_connection_refused(Ipv4Addr::LOCALHOST, port)
    {
        return false;
    }

    #[cfg(target_os = "macos")]
    if allow_lan {
        return macos_lan_connections_refused(port);
    }
    true
}

fn tcp_connection_refused(ip: Ipv4Addr, port: u16) -> bool {
    let addr = SocketAddr::from((ip, port));
    matches!(
        TcpStream::connect_timeout(&addr, Duration::from_millis(120)),
        Err(err) if err.kind() == ErrorKind::ConnectionRefused
    )
}

#[cfg(target_os = "macos")]
fn macos_exclusive_bind(addr: SocketAddr) -> std::io::Result<()> {
    tokio::net::TcpSocket::new_v4()?.bind(addr)
}

#[cfg(target_os = "macos")]
fn macos_lan_connections_refused(port: u16) -> bool {
    let mut interfaces = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut interfaces) } != 0 {
        return false;
    }

    let mut available = true;
    let mut next = interfaces;
    // getifaddrs provides valid links and socket addresses until freeifaddrs.
    while let Some(interface) = unsafe { next.as_ref() } {
        next = interface.ifa_next;
        let Some(addr) = (unsafe { interface.ifa_addr.as_ref() }) else {
            continue;
        };
        if i32::from(addr.sa_family) != libc::AF_INET {
            continue;
        }
        let addr = unsafe { &*interface.ifa_addr.cast::<libc::sockaddr_in>() };
        let ip = Ipv4Addr::from(addr.sin_addr.s_addr.to_ne_bytes());
        if ip == Ipv4Addr::LOCALHOST || ip.is_unspecified() {
            continue;
        }
        let bind = macos_exclusive_bind(SocketAddr::from((ip, port)));
        if bind.is_err_and(|err| err.kind() == ErrorKind::AddrInUse)
            && !tcp_connection_refused(ip, port)
        {
            available = false;
            break;
        }
    }
    unsafe { libc::freeifaddrs(interfaces) };
    available
}

fn find_available_port(start: u16, allow_lan: bool) -> u16 {
    let begin = start.max(1024);
    for candidate in begin..=65534 {
        if is_port_available(candidate, allow_lan, false) {
            return candidate;
        }
    }
    7891
}

#[cfg(unix)]
pub fn verge_controller_socket_candidates(uid: u32, tmpdir: Option<&str>) -> Vec<PathBuf> {
    let mut candidates = vec![
        PathBuf::from(format!(
            "/var/run/clash-verge-service/users/{uid}/verge-mihomo.sock"
        )),
        PathBuf::from(format!(
            "/run/clash-verge-service/users/{uid}/verge-mihomo.sock"
        )),
        PathBuf::from("/var/run/clash-verge-service/verge-mihomo.sock"),
        PathBuf::from("/tmp/verge/verge-mihomo.sock"),
        PathBuf::from("/tmp/verge-mihomo.sock"),
    ];
    if let Some(tmp) = tmpdir.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(tmp).join("verge/verge-mihomo.sock");
        if !candidates.contains(&p) {
            candidates.push(p);
        }
    }
    candidates
}

pub fn detect_active_verge_controller(verge_socket_override: Option<&Path>) -> Option<String> {
    if let Some(_custom_sock) = verge_socket_override {
        #[cfg(unix)]
        if std::os::unix::net::UnixStream::connect(custom_sock).is_ok() {
            return Some(custom_sock.display().to_string());
        }
        return None;
    }

    #[cfg(unix)]
    {
        let uid = unsafe { libc::geteuid() };
        let tmpdir = std::env::var("TMPDIR").ok();
        for sock in verge_controller_socket_candidates(uid, tmpdir.as_deref()) {
            if std::os::unix::net::UnixStream::connect(&sock).is_ok() {
                return Some(sock.display().to_string());
            }
        }
    }

    #[cfg(windows)]
    {
        if std::path::Path::new(r"\\.\pipe\verge-mihomo").exists() {
            return Some(r"\\.\pipe\verge-mihomo".to_string());
        }
    }

    None
}

pub fn detect_active_tun_collision() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        if Path::new("/sys/class/net/Meta").exists() {
            return Some("Meta".to_string());
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("/usr/sbin/netstat")
            .args(["-rn", "-f", "inet"])
            .output()
        {
            if out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                return parse_macos_tun_collision_from_netstat(&stdout);
            }
        }
    }
    None
}

/// Parses `netstat -rn -f inet` output on macOS to detect active Mihomo/Clash fake-ip TUN routes.
pub fn parse_macos_tun_collision_from_netstat(output: &str) -> Option<String> {
    for line in output.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 4 && cols[0].starts_with("198.18.") {
            if let Some(iface) = cols.iter().rev().find(|c| c.starts_with("utun")) {
                return Some((*iface).to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreBinarySource {
    EnvOverride,
    Custom,
    Downloaded(CoreChannel),
    Bundled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCoreBinary {
    pub path: PathBuf,
    pub source: CoreBinarySource,
}

fn engine_channel_file_name(engine: CoreEngine, channel: CoreChannel) -> String {
    let channel = match channel {
        CoreChannel::Stable => "stable",
        CoreChannel::Alpha => "alpha",
        CoreChannel::Custom => "custom",
    };
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    format!("{}-{channel}{suffix}", engine.binary_stem())
}

/// Pure helper resolving a core binary for `engine` with explicit env override & bundle search directories.
/// Priority: EnvOverride > Custom > Downloaded (cores_dir) > Bundled.
pub fn resolve_core_binary_with_context_for_engine(
    paths: &AppPaths,
    engine: CoreEngine,
    channel: CoreChannel,
    custom_path: Option<&Path>,
    env_override: Option<&Path>,
    bundled_search_dirs: &[PathBuf],
) -> Option<ResolvedCoreBinary> {
    if let Some(env_bin) = env_override {
        if env_bin.is_file() {
            return Some(ResolvedCoreBinary {
                path: env_bin.to_path_buf(),
                source: CoreBinarySource::EnvOverride,
            });
        }
    }

    if channel == CoreChannel::Custom {
        if let Some(custom) = custom_path {
            if custom.is_file() {
                return Some(ResolvedCoreBinary {
                    path: custom.to_path_buf(),
                    source: CoreBinarySource::Custom,
                });
            }
        }
        return None;
    }

    let exe_name = engine.executable_name();
    let channel_name = engine_channel_file_name(engine, channel);

    let channel_bin = paths.cores_dir().join(channel_name);
    if channel_bin.is_file() {
        return Some(ResolvedCoreBinary {
            path: channel_bin,
            source: CoreBinarySource::Downloaded(channel),
        });
    }

    let default_bin = paths.cores_dir().join(&exe_name);
    if default_bin.is_file() {
        return Some(ResolvedCoreBinary {
            path: default_bin,
            source: CoreBinarySource::Downloaded(channel),
        });
    }

    for ancestor in bundled_search_dirs {
        let direct = ancestor.join(&exe_name);
        if direct.is_file() {
            return Some(ResolvedCoreBinary {
                path: direct,
                source: CoreBinarySource::Bundled,
            });
        }
        let sidecar = ancestor.join("sidecar").join(&exe_name);
        if sidecar.is_file() {
            return Some(ResolvedCoreBinary {
                path: sidecar,
                source: CoreBinarySource::Bundled,
            });
        }
        let macos_resources = ancestor.join("Resources").join("sidecar").join(&exe_name);
        if macos_resources.is_file() {
            return Some(ResolvedCoreBinary {
                path: macos_resources,
                source: CoreBinarySource::Bundled,
            });
        }
    }

    None
}

/// Pure helper resolving `mihomo` binary with explicit env override & bundle search directories.
/// Priority: EnvOverride > Custom > Downloaded (cores_dir) > Bundled.
pub fn resolve_core_binary_with_context(
    paths: &AppPaths,
    channel: CoreChannel,
    custom_path: Option<&Path>,
    env_override: Option<&Path>,
    bundled_search_dirs: &[PathBuf],
) -> Option<ResolvedCoreBinary> {
    resolve_core_binary_with_context_for_engine(
        paths,
        CoreEngine::Mihomo,
        channel,
        custom_path,
        env_override,
        bundled_search_dirs,
    )
}

/// Resolves the active core binary path according to `CoreEngine`, `CoreChannel`, env overrides, and bundle paths.
pub fn resolve_core_binary_for_engine(
    paths: &AppPaths,
    engine: CoreEngine,
    channel: CoreChannel,
    custom_path: Option<&Path>,
) -> Option<ResolvedCoreBinary> {
    let env_bin = std::env::var_os(engine.env_override_var()).map(PathBuf::from);
    let bundled_dirs: Vec<PathBuf> = std::env::current_exe()
        .ok()
        .map(|exe| {
            exe.ancestors()
                .skip(1)
                .take(5)
                .map(Path::to_path_buf)
                .collect()
        })
        .unwrap_or_default();
    resolve_core_binary_with_context_for_engine(
        paths,
        engine,
        channel,
        custom_path,
        env_bin.as_deref(),
        &bundled_dirs,
    )
}

/// Resolves the `mihomo` binary path according to `CoreChannel`, env overrides, and bundle paths.
pub fn resolve_core_binary(
    paths: &AppPaths,
    channel: CoreChannel,
    custom_path: Option<&Path>,
) -> Option<ResolvedCoreBinary> {
    resolve_core_binary_for_engine(paths, CoreEngine::Mihomo, channel, custom_path)
}

pub fn sha256_file(path: &Path) -> Result<String, CoreError> {
    let mut file = File::open(path)?;
    let mut ctx = digest::Context::new(&digest::SHA256);
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(hex::encode(ctx.finish().as_ref()))
}

pub fn verify_sha256_file(path: &Path, expected_hex: &str) -> Result<(), CoreError> {
    let actual = sha256_file(path)?;
    let expected = expected_hex.trim().to_ascii_lowercase();
    if actual != expected {
        return Err(CoreError::Validation(format!(
            "SHA-256 mismatch for {}: expected {expected}, got {actual}",
            path.display()
        )));
    }
    Ok(())
}

pub fn install_core_binary_for_engine(
    paths: &AppPaths,
    engine: CoreEngine,
    channel: CoreChannel,
    bytes: &[u8],
    expected_sha256: Option<&str>,
) -> Result<PathBuf, CoreError> {
    if bytes.is_empty() {
        return Err(CoreError::Validation("core binary payload is empty".into()));
    }
    if let Some(expected) = expected_sha256 {
        let actual = hex::encode(digest::digest(&digest::SHA256, bytes).as_ref());
        let expected_norm = expected.trim().to_ascii_lowercase();
        if actual != expected_norm {
            return Err(CoreError::Validation(format!(
                "core binary SHA-256 mismatch: expected {expected_norm}, got {actual}"
            )));
        }
    }
    let name = engine_channel_file_name(engine, channel);
    let dest = paths.cores_dir().join(name);
    write_atomic_secure(&dest, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))?;
    }
    Ok(dest)
}

pub fn install_core_binary(
    paths: &AppPaths,
    channel: CoreChannel,
    bytes: &[u8],
    expected_sha256: Option<&str>,
) -> Result<PathBuf, CoreError> {
    install_core_binary_for_engine(paths, CoreEngine::Mihomo, channel, bytes, expected_sha256)
}

const STDERR_TAIL_LIMIT: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreReleaseAsset {
    pub version: String,
    pub channel: CoreChannel,
    pub asset_name: String,
    pub download_url: String,
    pub expected_sha256: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CoreReleaseManager {
    pub stable_manifest_url: String,
    pub alpha_manifest_url: String,
}

impl Default for CoreReleaseManager {
    fn default() -> Self {
        Self::for_engine(CoreEngine::Mihomo)
    }
}

impl CoreReleaseManager {
    pub fn for_engine(engine: CoreEngine) -> Self {
        match engine {
            CoreEngine::Mihomo => Self {
                stable_manifest_url:
                    "https://api.github.com/repos/MetaCubeX/mihomo/releases/latest".to_string(),
                alpha_manifest_url:
                    "https://api.github.com/repos/MetaCubeX/mihomo/releases/tags/Prerelease-Alpha"
                        .to_string(),
            },
            CoreEngine::Meow => Self {
                stable_manifest_url: "https://api.github.com/repos/meow-rs/meow-rs/releases/latest"
                    .to_string(),
                alpha_manifest_url:
                    "https://api.github.com/repos/meow-rs/meow-rs/releases/tags/Prerelease-Alpha"
                        .to_string(),
            },
            CoreEngine::ClashRs => Self {
                stable_manifest_url:
                    "https://api.github.com/repos/ibigbug/clash-rs/releases/tags/latest".to_string(),
                alpha_manifest_url:
                    "https://api.github.com/repos/ibigbug/clash-rs/releases/tags/latest".to_string(),
            },
            CoreEngine::Concord => Self {
                stable_manifest_url: String::new(),
                alpha_manifest_url: String::new(),
            },
        }
    }
}

pub fn current_target_os_arch() -> (&'static str, &'static str) {
    let os = if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" | "arm64" => "arm64",
        "x86_64" | "amd64" => "amd64",
        other => other,
    };
    (os, arch)
}

pub fn rust_target_triple_for_os_arch(os: &str, arch: &str) -> Result<&'static str, CoreError> {
    match (os, arch) {
        ("darwin", "arm64") => Ok("aarch64-apple-darwin"),
        ("darwin", "amd64") => Ok("x86_64-apple-darwin"),
        ("windows", "amd64") => Ok("x86_64-pc-windows-msvc"),
        ("windows", "arm64") => Ok("aarch64-pc-windows-msvc"),
        ("linux", "amd64") => Ok("x86_64-unknown-linux-musl"),
        ("linux", "arm64") => Ok("aarch64-unknown-linux-musl"),
        _ => Err(CoreError::Unsupported(format!(
            "unsupported target for meow-rs: {os}-{arch}"
        ))),
    }
}

/// Selects the matching release archive asset and optional checksum URL for `engine`.
pub fn select_release_asset_for_engine(
    manifest_json: &str,
    engine: CoreEngine,
    channel: CoreChannel,
    os: &str,
    arch: &str,
) -> Result<(CoreReleaseAsset, Option<String>), CoreError> {
    let root: serde_json::Value = serde_json::from_str(manifest_json)
        .map_err(|e| CoreError::Serialization(format!("invalid release manifest JSON: {e}")))?;
    let version = root
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let assets = root
        .get("assets")
        .and_then(|v| v.as_array())
        .ok_or_else(|| CoreError::Validation("release manifest missing assets array".into()))?;

    let chosen = match engine {
        CoreEngine::Mihomo => {
            let ext = if os == "windows" { ".zip" } else { ".gz" };
            let prefix = format!("mihomo-{os}-{arch}-");

            let mut matching: Vec<&serde_json::Value> = assets
                .iter()
                .filter(|a| {
                    let Some(name) = a.get("name").and_then(|v| v.as_str()) else {
                        return false;
                    };
                    name.starts_with(&prefix)
                        && name.ends_with(ext)
                        && !name.contains("-go")
                        && !name.contains("-compatible")
                })
                .collect();

            if matching.is_empty() {
                return Err(CoreError::NotFound(format!(
                    "no mihomo release asset found for {os}-{arch} ({ext}) in {version}"
                )));
            }

            matching.sort_by_key(|a| {
                let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
                if !name.contains("-v1-") && !name.contains("-v2-") && !name.contains("-v3-") {
                    0
                } else if name.contains("-v1-") {
                    1
                } else if name.contains("-v2-") {
                    2
                } else {
                    3
                }
            });
            matching[0]
        }
        CoreEngine::Meow => {
            let triple = rust_target_triple_for_os_arch(os, arch)?;
            let ext = if os == "windows" { ".zip" } else { ".tar.gz" };
            assets
                .iter()
                .find(|a| {
                    let Some(name) = a.get("name").and_then(|v| v.as_str()) else {
                        return false;
                    };
                    name.starts_with("meow-") && name.contains(triple) && name.ends_with(ext)
                })
                .ok_or_else(|| {
                    CoreError::NotFound(format!(
                        "no meow-rs release asset found for {triple} ({ext}) in {version}"
                    ))
                })?
        }
        CoreEngine::ClashRs => {
            let triple = rust_target_triple_for_os_arch(os, arch)?;
            let expected_name = if os == "windows" {
                format!("clash-rs-{triple}.exe")
            } else {
                format!("clash-rs-{triple}")
            };
            assets
                .iter()
                .find(|a| a.get("name").and_then(|v| v.as_str()) == Some(expected_name.as_str()))
                .ok_or_else(|| {
                    CoreError::NotFound(format!(
                        "no clash-rs release asset found for {expected_name} in {version}"
                    ))
                })?
        }
        CoreEngine::Concord => return Err(concord_release_unavailable()),
    };

    let asset_name = chosen
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CoreError::Validation("asset missing name".into()))?
        .to_string();
    let download_url = chosen
        .get("browser_download_url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CoreError::Validation("asset missing browser_download_url".into()))?
        .to_string();
    let expected_sha256 = chosen
        .get("digest")
        .and_then(|v| v.as_str())
        .map(|s| {
            s.trim()
                .strip_prefix("sha256:")
                .unwrap_or(s.trim())
                .to_ascii_lowercase()
        })
        .filter(|s| !s.is_empty());

    let checksums_url = match engine {
        CoreEngine::Mihomo => assets.iter().find_map(|a| {
            let name = a.get("name").and_then(|v| v.as_str())?;
            if name.eq_ignore_ascii_case("checksums.txt") {
                a.get("browser_download_url")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned)
            } else {
                None
            }
        }),
        CoreEngine::Meow => {
            let sha_name = format!("{asset_name}.sha256");
            assets.iter().find_map(|a| {
                let name = a.get("name").and_then(|v| v.as_str())?;
                if name == sha_name {
                    a.get("browser_download_url")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned)
                } else {
                    None
                }
            })
        }
        CoreEngine::ClashRs | CoreEngine::Concord => None,
    };

    Ok((
        CoreReleaseAsset {
            version,
            channel,
            asset_name,
            download_url,
            expected_sha256,
        },
        checksums_url,
    ))
}

/// Selects the matching Mihomo release archive asset and optional `checksums.txt` URL.
pub fn select_release_asset(
    manifest_json: &str,
    channel: CoreChannel,
    os: &str,
    arch: &str,
) -> Result<(CoreReleaseAsset, Option<String>), CoreError> {
    select_release_asset_for_engine(manifest_json, CoreEngine::Mihomo, channel, os, arch)
}

fn parse_checksum_for_asset(checksums_txt: &str, asset_name: &str) -> Option<String> {
    let lines: Vec<&str> = checksums_txt
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() == 1 {
        let mut parts = lines[0].split_whitespace();
        if let Some(hash) = parts.next() {
            if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                if let Some(file) = parts.next() {
                    let clean = file.trim_start_matches('*');
                    if clean == asset_name || clean.ends_with(asset_name) {
                        return Some(hash.to_ascii_lowercase());
                    }
                } else {
                    return Some(hash.to_ascii_lowercase());
                }
            }
        }
    }
    for line in lines {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(file) = parts.next() else {
            continue;
        };
        let clean = file.trim_start_matches('*');
        if clean == asset_name && hash.len() == 64 {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Verifies `archive_bytes` SHA-256 (when provided) and extracts the `engine` binary from `.tar.gz`, `.gz`, or `.zip`.
pub fn verify_and_extract_archive_for_engine(
    archive_name: &str,
    archive_bytes: &[u8],
    expected_sha256: Option<&str>,
    engine: CoreEngine,
) -> Result<Vec<u8>, CoreError> {
    if archive_bytes.is_empty() {
        return Err(CoreError::Validation(
            "downloaded core archive is empty".into(),
        ));
    }
    if let Some(expected) = expected_sha256 {
        let actual = hex::encode(digest::digest(&digest::SHA256, archive_bytes).as_ref());
        let expected_norm = expected.trim().to_ascii_lowercase();
        if actual != expected_norm {
            return Err(CoreError::Validation(format!(
                "archive SHA-256 mismatch for {archive_name}: expected {expected_norm}, got {actual}"
            )));
        }
    }

    if archive_name.ends_with(".tar.gz") || archive_name.ends_with(".tgz") {
        let mut decoder = GzDecoder::new(archive_bytes);
        let mut tar_bytes = Vec::new();
        decoder
            .read_to_end(&mut tar_bytes)
            .map_err(|e| CoreError::Validation(format!("failed to gunzip {archive_name}: {e}")))?;
        return extract_core_from_tar(&tar_bytes, engine);
    }

    if archive_name.ends_with(".gz") {
        let mut decoder = GzDecoder::new(archive_bytes);
        let mut out = Vec::new();
        decoder
            .read_to_end(&mut out)
            .map_err(|e| CoreError::Validation(format!("failed to gunzip {archive_name}: {e}")))?;
        if out.is_empty() {
            return Err(CoreError::Validation(format!(
                "gunzipped payload for {archive_name} is empty"
            )));
        }
        return Ok(out);
    }

    if archive_name.ends_with(".zip") {
        return extract_first_exe_from_zip_for_engine(archive_bytes, engine);
    }

    if engine == CoreEngine::ClashRs {
        return Ok(archive_bytes.to_vec());
    }

    Err(CoreError::Unsupported(format!(
        "unsupported core archive format: {archive_name}"
    )))
}

/// Verifies `archive_bytes` SHA-256 (when provided) and extracts the `mihomo` binary from `.gz` or `.zip`.
pub fn verify_and_extract_archive(
    archive_name: &str,
    archive_bytes: &[u8],
    expected_sha256: Option<&str>,
) -> Result<Vec<u8>, CoreError> {
    verify_and_extract_archive_for_engine(
        archive_name,
        archive_bytes,
        expected_sha256,
        CoreEngine::Mihomo,
    )
}

fn parse_tar_cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).to_string()
}

fn parse_tar_size(field: &[u8]) -> Result<usize, CoreError> {
    if field.first().is_some_and(|&b| (b & 0x80) != 0) {
        let mut acc: u128 = 0;
        for (idx, &b) in field.iter().enumerate() {
            let val = if idx == 0 { b & 0x7f } else { b };
            acc = (acc << 8) | u128::from(val);
        }
        return usize::try_from(acc)
            .map_err(|_| CoreError::Validation("tar entry size overflow".into()));
    }
    let s = parse_tar_cstr(field);
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    usize::from_str_radix(trimmed, 8)
        .map_err(|e| CoreError::Validation(format!("invalid tar size '{trimmed}': {e}")))
}

fn extract_core_from_tar(tar: &[u8], engine: CoreEngine) -> Result<Vec<u8>, CoreError> {
    let target_stem = engine.binary_stem();
    let target_exe = engine.executable_name();
    let mut offset = 0usize;

    while offset + 512 <= tar.len() {
        let hdr = &tar[offset..offset + 512];
        offset += 512;
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        let name = parse_tar_cstr(&hdr[0..100]);
        let prefix = parse_tar_cstr(&hdr[345..500]);
        let full_path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let typeflag = hdr[156];
        let size = parse_tar_size(&hdr[124..136])?;
        let data_end = offset.saturating_add(size);
        if data_end > tar.len() {
            return Err(CoreError::Validation("truncated tar entry payload".into()));
        }

        let is_regular = typeflag == b'0' || typeflag == 0;
        let basename = Path::new(&full_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if is_regular && (basename == target_exe || basename == target_stem) && size > 0 {
            return Ok(tar[offset..data_end].to_vec());
        }

        let padded = (size + 511) & !511;
        offset = offset.saturating_add(padded);
    }

    Err(CoreError::NotFound(format!(
        "no {target_stem} executable found inside tar archive"
    )))
}

fn extract_first_exe_from_zip_for_engine(
    data: &[u8],
    engine: CoreEngine,
) -> Result<Vec<u8>, CoreError> {
    // Locate End of Central Directory (0x06054b50) to reliably read entry sizes even with data descriptors.
    let eocd_sig = [0x50, 0x4b, 0x05, 0x06];
    let eocd_pos = data
        .windows(4)
        .rposition(|w| w == eocd_sig)
        .ok_or_else(|| CoreError::Validation("invalid ZIP archive: missing EOCD".into()))?;
    if eocd_pos + 22 > data.len() {
        return Err(CoreError::Validation("truncated ZIP EOCD".into()));
    }
    let cd_offset =
        u32::from_le_bytes(data[eocd_pos + 16..eocd_pos + 20].try_into().unwrap()) as usize;
    let cd_entries = u16::from_le_bytes(data[eocd_pos + 10..eocd_pos + 12].try_into().unwrap());

    let mut pos = cd_offset;
    for _ in 0..cd_entries {
        if pos + 46 > data.len() || &data[pos..pos + 4] != b"PK\x01\x02" {
            break;
        }
        let method = u16::from_le_bytes(data[pos + 10..pos + 12].try_into().unwrap());
        let comp_size = u32::from_le_bytes(data[pos + 20..pos + 24].try_into().unwrap()) as usize;
        let name_len = u16::from_le_bytes(data[pos + 28..pos + 30].try_into().unwrap()) as usize;
        let extra_len = u16::from_le_bytes(data[pos + 30..pos + 32].try_into().unwrap()) as usize;
        let comment_len = u16::from_le_bytes(data[pos + 32..pos + 34].try_into().unwrap()) as usize;
        let local_hdr_offset =
            u32::from_le_bytes(data[pos + 42..pos + 46].try_into().unwrap()) as usize;
        let name_start = pos + 46;
        let name_end = name_start + name_len;
        if name_end > data.len() {
            break;
        }
        let name = String::from_utf8_lossy(&data[name_start..name_end]);
        pos = name_end + extra_len + comment_len;

        let basename = Path::new(name.as_ref())
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let matches_engine = match engine {
            CoreEngine::Mihomo => name.ends_with(".exe") || name.contains("mihomo"),
            _ => basename.strip_suffix(".exe").unwrap_or(basename) == engine.binary_stem(),
        };
        if name.ends_with('/') || !matches_engine {
            continue;
        }
        if local_hdr_offset + 30 > data.len()
            || &data[local_hdr_offset..local_hdr_offset + 4] != b"PK\x03\x04"
        {
            continue;
        }
        let lh_name_len = u16::from_le_bytes(
            data[local_hdr_offset + 26..local_hdr_offset + 28]
                .try_into()
                .unwrap(),
        ) as usize;
        let lh_extra_len = u16::from_le_bytes(
            data[local_hdr_offset + 28..local_hdr_offset + 30]
                .try_into()
                .unwrap(),
        ) as usize;
        let payload_start = local_hdr_offset + 30 + lh_name_len + lh_extra_len;
        let payload_end = payload_start.saturating_add(comp_size);
        if payload_end > data.len() {
            return Err(CoreError::Validation("truncated ZIP entry payload".into()));
        }
        let compressed = &data[payload_start..payload_end];
        return match method {
            0 => Ok(compressed.to_vec()),
            8 => {
                let mut dec = DeflateDecoder::new(compressed);
                let mut out = Vec::new();
                dec.read_to_end(&mut out)
                    .map_err(|e| CoreError::Validation(format!("ZIP deflate failed: {e}")))?;
                Ok(out)
            }
            other => Err(CoreError::Unsupported(format!(
                "unsupported ZIP compression method: {other}"
            ))),
        };
    }
    Err(CoreError::NotFound(
        "no mihomo executable found inside ZIP archive".into(),
    ))
}

fn concord_release_unavailable() -> CoreError {
    CoreError::Unsupported("Concord is available as a bundled or custom core".into())
}

impl CoreReleaseManager {
    pub async fn fetch_latest_asset_for_engine(
        &self,
        engine: CoreEngine,
        channel: CoreChannel,
        proxy_addr: Option<&str>,
        proxy_mode: SubscriptionProxyMode,
    ) -> Result<CoreReleaseAsset, CoreError> {
        if !engine.supports_release_download() {
            return Err(concord_release_unavailable());
        }
        let manifest_url = match channel {
            CoreChannel::Stable => &self.stable_manifest_url,
            CoreChannel::Alpha => &self.alpha_manifest_url,
            CoreChannel::Custom => {
                return Err(CoreError::Unsupported(
                    "custom channel does not have an official release manifest".into(),
                ));
            }
        };
        let resp = fetch_url(manifest_url, "Rclash/1.0", proxy_mode, proxy_addr).await?;
        let manifest_json = String::from_utf8(resp.body)
            .map_err(|e| CoreError::Serialization(format!("release manifest is not UTF-8: {e}")))?;
        let (os, arch) = current_target_os_arch();
        let (mut asset, checksums_url) =
            select_release_asset_for_engine(&manifest_json, engine, channel, os, arch)?;

        if asset.expected_sha256.is_none() {
            if let Some(cs_url) = checksums_url {
                if let Ok(cs_resp) = fetch_url(&cs_url, "Rclash/1.0", proxy_mode, proxy_addr).await
                {
                    let cs_txt = String::from_utf8_lossy(&cs_resp.body);
                    asset.expected_sha256 = parse_checksum_for_asset(&cs_txt, &asset.asset_name);
                }
            }
        }
        Ok(asset)
    }

    pub async fn fetch_latest_asset(
        &self,
        channel: CoreChannel,
        proxy_addr: Option<&str>,
        proxy_mode: SubscriptionProxyMode,
    ) -> Result<CoreReleaseAsset, CoreError> {
        self.fetch_latest_asset_for_engine(CoreEngine::Mihomo, channel, proxy_addr, proxy_mode)
            .await
    }

    pub async fn download_and_install_for_engine(
        &self,
        paths: &AppPaths,
        engine: CoreEngine,
        channel: CoreChannel,
        proxy_addr: Option<&str>,
        proxy_mode: SubscriptionProxyMode,
    ) -> Result<(PathBuf, String), CoreError> {
        let asset = self
            .fetch_latest_asset_for_engine(engine, channel, proxy_addr, proxy_mode)
            .await?;
        let archive_resp =
            fetch_url(&asset.download_url, "Rclash/1.0", proxy_mode, proxy_addr).await?;
        let binary_bytes = verify_and_extract_archive_for_engine(
            &asset.asset_name,
            &archive_resp.body,
            asset.expected_sha256.as_deref(),
            engine,
        )?;
        let installed_path =
            install_core_binary_for_engine(paths, engine, channel, &binary_bytes, None)?;
        Ok((installed_path, asset.version))
    }

    pub async fn download_and_install(
        &self,
        paths: &AppPaths,
        channel: CoreChannel,
        proxy_addr: Option<&str>,
        proxy_mode: SubscriptionProxyMode,
    ) -> Result<(PathBuf, String), CoreError> {
        self.download_and_install_for_engine(
            paths,
            CoreEngine::Mihomo,
            channel,
            proxy_addr,
            proxy_mode,
        )
        .await
    }
}

#[derive(Debug, Clone)]
pub struct ManagedCoreConfig {
    pub engine: CoreEngine,
    pub paths: AppPaths,
    pub binary_path: PathBuf,
    pub runtime_config_path: PathBuf,
    pub controller_endpoint: CoreEndpoint,
}

pub fn managed_controller_endpoint(
    paths: &AppPaths,
    engine: CoreEngine,
) -> Result<CoreEndpoint, CoreError> {
    let (transport, secret) = if engine == CoreEngine::Concord {
        let addr = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let mut bytes = [0; 32];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| CoreError::Transport("failed to generate controller secret".into()))?;
        (
            EndpointTransport::Http {
                base_url: format!("http://{addr}"),
                tls_mode: TlsMode::SystemRoots,
            },
            Some(hex::encode(bytes)),
        )
    } else {
        #[cfg(unix)]
        let transport = EndpointTransport::UnixSocket {
            path: paths.managed_controller_socket(),
        };
        #[cfg(windows)]
        let transport = EndpointTransport::NamedPipe {
            path: paths.managed_controller_pipe(),
        };
        (transport, None)
    };
    Ok(CoreEndpoint {
        id: "managed-local".into(),
        name: "Rclash Managed Core".into(),
        transport,
        secret,
        is_auto_discovered: false,
        is_verge_managed: false,
        allow_runtime_config_patch: Some(true),
    })
}

fn push_stderr_tail(buf: &Arc<std::sync::Mutex<VecDeque<u8>>>, chunk: &[u8]) {
    if let Ok(mut guard) = buf.lock() {
        for &b in chunk {
            if guard.len() >= STDERR_TAIL_LIMIT {
                guard.pop_front();
            }
            guard.push_back(b);
        }
    }
}

fn read_stderr_tail(buf: &Arc<std::sync::Mutex<VecDeque<u8>>>) -> String {
    let Ok(guard) = buf.lock() else {
        return String::new();
    };
    let bytes: Vec<u8> = guard.iter().copied().collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

/// Supervises a local core child process owned by Rclash.
pub struct CoreSupervisor {
    config: ManagedCoreConfig,
    pid: Option<u32>,
    running: Arc<AtomicBool>,
    client: Arc<MihomoClient>,
    exit_rx: watch::Receiver<Option<String>>,
    stop_tx: Option<oneshot::Sender<()>>,
    done_rx: Option<oneshot::Receiver<()>>,
    pub(crate) concord_ipc: Option<Arc<crate::concord_ipc::ConcordIpcClient>>,
}

impl CoreSupervisor {
    pub async fn spawn_and_wait(
        config: ManagedCoreConfig,
        startup_timeout: Duration,
    ) -> Result<Self, CoreError> {
        let engine_name = config.engine.display_name();
        if !config.binary_path.is_file() {
            return Err(CoreError::NotFound(format!(
                "{engine_name} binary not found at {}",
                config.binary_path.display()
            )));
        }
        if !config.runtime_config_path.is_file() {
            return Err(CoreError::NotFound(format!(
                "runtime config not found at {}",
                config.runtime_config_path.display()
            )));
        }

        let client = Arc::new(MihomoClient::new(config.controller_endpoint.clone())?);

        // Concord embedded-host IPC mode exposes native `mesh.*` RPC and `config.apply`.
        let concord_ipc_requested = config.engine == CoreEngine::Concord;
        let mut ipc_listener = None;
        let mut ipc_token = None;
        if concord_ipc_requested {
            if let Ok(l) = tokio::net::TcpListener::bind("127.0.0.1:0").await {
                ipc_listener = Some(l);
                ipc_token = Some(crate::concord_ipc::generate_token());
            }
        }
        let use_ipc = ipc_listener.is_some();
        let mut cmd = Command::new(&config.binary_path);
        crate::hide_console_window(&mut cmd);
        if let (Some(l), Some(_)) = (&ipc_listener, &ipc_token) {
            let port = l.local_addr().map(|a| a.port()).unwrap_or(0);
            cmd.arg(port.to_string());
        } else {
            cmd.args(
                config
                    .engine
                    .run_args(&config.paths.runtime_dir(), &config.runtime_config_path),
            );
        }
        cmd.env("CLASH_RS_COMPATIBILITY_MODE", "1")
            .env_remove("HTTP_PROXY")
            .env_remove("HTTPS_PROXY")
            .env_remove("ALL_PROXY")
            .env_remove("http_proxy")
            .env_remove("https_proxy")
            .env_remove("all_proxy")
            .stdin(if use_ipc {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(dir) = config.binary_path.parent() {
            let lib = dir.join("concord_tsnet.dll");
            if lib.is_file() {
                cmd.env("CONCORD_TSNET_LIB", &lib);
            }
        }

        let mut child = cmd.spawn().map_err(|e| {
            CoreError::Transport(format!(
                "failed to spawn {engine_name} ({}): {e}",
                config.binary_path.display()
            ))
        })?;

        let stderr_tail = Arc::new(std::sync::Mutex::new(VecDeque::with_capacity(
            STDERR_TAIL_LIMIT,
        )));
        let mut stderr_drain_task = child.stderr.take().map(|mut stderr| {
            let tail = stderr_tail.clone();
            tokio::spawn(async move {
                let mut chunk = [0u8; 1024];
                loop {
                    match stderr.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => push_stderr_tail(&tail, &chunk[..n]),
                    }
                }
            })
        });

        let mut concord_ipc_client: Option<Arc<crate::concord_ipc::ConcordIpcClient>> = None;
        if use_ipc {
            if let (Some(listener), Some(token)) = (ipc_listener.take(), ipc_token.take()) {
                if let Some(mut stdin) = child.stdin.take() {
                    use tokio::io::AsyncWriteExt as _;
                    let _ = stdin
                        .write_all(
                            format!(
                                "{token}
"
                            )
                            .as_bytes(),
                        )
                        .await;
                    let _ = stdin.shutdown().await;
                    drop(stdin);
                }
                if let Ok(stream) =
                    crate::concord_ipc::accept_and_handshake(&listener, &token).await
                {
                    let ipc = crate::concord_ipc::ConcordIpcClient::connect(stream);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let home = config.paths.runtime_dir().to_string_lossy().to_string();
                    let ok_init = ipc
                        .call("core.init", serde_json::json!({"home": home}))
                        .await
                        .is_ok();
                    let ok_apply = ok_init
                        && crate::concord_ipc::apply_yaml_via_ipc(
                            &ipc,
                            &config.runtime_config_path,
                            client.endpoint(),
                        )
                        .await
                        .is_ok();
                    if ok_apply
                        && ipc
                            .call("engine.start", serde_json::json!({}))
                            .await
                            .is_ok()
                    {
                        concord_ipc_client = Some(ipc);
                    }
                }
            }
        }
        if concord_ipc_client.is_none() {
            // Embedded mode unavailable: fall back to `concord run` cleanly (write endpoint into config).
            let _ = child.kill().await;
            let _ = child.wait().await;
            if let Some(t) = stderr_drain_task.take() {
                t.abort();
            }
            let body = std::fs::read_to_string(&config.runtime_config_path).ok();
            if let Some(raw) = body {
                if let Ok(mut v) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&raw) {
                    if let Some(m) = v.as_mapping_mut() {
                        if let rclash_core::models::EndpointTransport::Http { base_url, .. } =
                            &client.endpoint().transport
                        {
                            m.insert(
                                serde_yaml_ng::Value::String("external-controller".into()),
                                serde_yaml_ng::Value::String(
                                    base_url.trim_start_matches("http://").into(),
                                ),
                            );
                        }
                        if let Some(sec) = &client.endpoint().secret {
                            m.insert(
                                serde_yaml_ng::Value::String("secret".into()),
                                serde_yaml_ng::Value::String(sec.clone()),
                            );
                        }
                    }
                    if let Ok(y) = serde_yaml_ng::to_string(&v) {
                        let _ = std::fs::write(&config.runtime_config_path, y);
                    }
                }
            }
            let mut cmd2 = Command::new(&config.binary_path);
            crate::hide_console_window(&mut cmd2);
            cmd2.args(
                config
                    .engine
                    .run_args(&config.paths.runtime_dir(), &config.runtime_config_path),
            )
            .env("CLASH_RS_COMPATIBILITY_MODE", "1")
            .env_remove("HTTP_PROXY")
            .env_remove("HTTPS_PROXY")
            .env_remove("ALL_PROXY")
            .env_remove("http_proxy")
            .env_remove("https_proxy")
            .env_remove("all_proxy")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
            if let Some(dir) = config.binary_path.parent() {
                let lib = dir.join("concord_tsnet.dll");
                if lib.is_file() {
                    cmd2.env("CONCORD_TSNET_LIB", &lib);
                }
            }
            child = cmd2.spawn().map_err(|e| {
                CoreError::Transport(format!("failed to spawn {engine_name} fallback: {e}"))
            })?;
            stderr_drain_task = child.stderr.take().map(|mut stderr| {
                let tail = stderr_tail.clone();
                tokio::spawn(async move {
                    let mut chunk = [0u8; 1024];
                    while let Ok(n) = stderr.read(&mut chunk).await {
                        if n == 0 {
                            break;
                        }
                        push_stderr_tail(&tail, &chunk[..n]);
                    }
                })
            });
        }

        let deadline = Instant::now() + startup_timeout;
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                if let Some(t) = stderr_drain_task {
                    let _ = tokio::time::timeout(Duration::from_millis(150), t).await;
                }
                let tail = read_stderr_tail(&stderr_tail);
                let detail = if tail.is_empty() {
                    format!("{engine_name} exited prematurely with {status}")
                } else {
                    format!("{engine_name} exited prematurely with {status}: {tail}")
                };
                return Err(CoreError::Transport(detail));
            }
            if client.get_version().await.is_ok() {
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill().await;
                let _ = child.wait().await;
                if let Some(t) = stderr_drain_task {
                    let _ = tokio::time::timeout(Duration::from_millis(150), t).await;
                }
                let tail = read_stderr_tail(&stderr_tail);
                let detail = if tail.is_empty() {
                    format!("timed out waiting for managed {engine_name} controller readiness")
                } else {
                    format!(
                        "timed out waiting for managed {engine_name} controller readiness: {tail}"
                    )
                };
                return Err(CoreError::Transport(detail));
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }

        let pid = child.id();
        let running = Arc::new(AtomicBool::new(true));
        let running_clone = running.clone();
        let (exit_tx, exit_rx) = watch::channel(None);
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let (done_tx, done_rx) = oneshot::channel::<()>();

        tokio::spawn(async move {
            tokio::select! {
                res = child.wait() => {
                    running_clone.store(false, Ordering::SeqCst);
                    if let Some(t) = stderr_drain_task {
                        let _ = tokio::time::timeout(Duration::from_millis(150), t).await;
                    }
                    let tail = read_stderr_tail(&stderr_tail);
                    let msg = match res {
                        Ok(st) if tail.is_empty() => format!("{engine_name} exited unexpectedly ({st})"),
                        Ok(st) => format!("{engine_name} exited unexpectedly ({st}): {tail}"),
                        Err(e) => format!("{engine_name} wait failed: {e}"),
                    };
                    let _ = exit_tx.send(Some(msg));
                }
                _ = stop_rx => {
                    running_clone.store(false, Ordering::SeqCst);
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    if let Some(t) = stderr_drain_task {
                        t.abort();
                    }
                    let _ = exit_tx.send(Some(String::new()));
                }
            }
            let _ = done_tx.send(());
        });

        Ok(Self {
            config,
            pid,
            running,
            client,
            exit_rx,
            stop_tx: Some(stop_tx),
            done_rx: Some(done_rx),
            concord_ipc: concord_ipc_client,
        })
    }

    pub fn client(&self) -> &Arc<MihomoClient> {
        &self.client
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn subscribe_exit(&self) -> watch::Receiver<Option<String>> {
        self.exit_rx.clone()
    }

    pub async fn reload_config(&self, config_path: &Path) -> Result<(), CoreError> {
        if let Some(ipc) = &self.concord_ipc {
            return crate::concord_ipc::apply_yaml_via_ipc(
                ipc,
                config_path,
                self.client.endpoint(),
            )
            .await;
        }
        let body = serde_json::json!({
            "path": config_path.display().to_string(),
        });
        let bytes =
            serde_json::to_vec(&body).map_err(|e| CoreError::Serialization(e.to_string()))?;
        self.client
            .transport()
            .request(hyper::Method::PUT, "/configs?force=true", Some(bytes))
            .await?;
        Ok(())
    }

    pub async fn stop(&mut self) -> Result<(), CoreError> {
        self.running.store(false, Ordering::SeqCst);
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(rx) = self.done_rx.take() {
            let _ = tokio::time::timeout(Duration::from_secs(4), rx).await;
        }
        Ok(())
    }

    pub fn config(&self) -> &ManagedCoreConfig {
        &self.config
    }
}

impl Drop for CoreSupervisor {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
    }
}

/// Active runtime handle for `ManagedCoreBackend` (unprivileged child process or elevated `rclash_service` IPC).
pub enum ManagedRuntimeHandle {
    Unprivileged(CoreSupervisor),
    ServiceElevated {
        ipc: ServiceIpcClient,
        binary_path: PathBuf,
        pid: u32,
        isolated_runtime_dir: PathBuf,
    },
}

/// Phase 2 `CoreBackend` implementation with full managed capabilities.
pub struct ManagedCoreBackend {
    client: Arc<MihomoClient>,
    capabilities: BackendCapabilities,
    runtime: Arc<Mutex<Option<ManagedRuntimeHandle>>>,
    elevated: bool,
    pub(crate) concord_ipc:
        Arc<std::sync::Mutex<Option<Arc<crate::concord_ipc::ConcordIpcClient>>>>,
    pub(crate) runtime_config_path: Arc<std::sync::Mutex<Option<PathBuf>>>,
    pub(crate) core_home_dir: Arc<std::sync::Mutex<Option<PathBuf>>>,
    pub(crate) user_runtime_config_path: Arc<std::sync::Mutex<Option<PathBuf>>>,
}

impl ManagedCoreBackend {
    pub fn from_supervisor(supervisor: CoreSupervisor) -> Self {
        let client = supervisor.client().clone();
        let cfg_path = Some(supervisor.config().runtime_config_path.clone());
        let ipc = supervisor.concord_ipc.clone();
        Self {
            client,
            capabilities: BackendCapabilities::managed(),
            runtime: Arc::new(Mutex::new(Some(ManagedRuntimeHandle::Unprivileged(
                supervisor,
            )))),
            elevated: false,
            concord_ipc: Arc::new(std::sync::Mutex::new(ipc)),
            runtime_config_path: Arc::new(std::sync::Mutex::new(cfg_path.clone())),
            core_home_dir: Arc::new(std::sync::Mutex::new(
                cfg_path.clone().and_then(|p| p.parent().map(PathBuf::from)),
            )),
            user_runtime_config_path: Arc::new(std::sync::Mutex::new(cfg_path)),
        }
    }

    pub fn with_concord_ipc(
        self,
        ipc: Option<Arc<crate::concord_ipc::ConcordIpcClient>>,
        runtime_config_path: Option<PathBuf>,
    ) -> Self {
        if let Ok(mut slot) = self.concord_ipc.lock() {
            *slot = ipc;
        }
        if let Some(p) = runtime_config_path.clone() {
            if let Ok(mut slot) = self.user_runtime_config_path.lock() {
                *slot = Some(p.clone());
            }
            if let Ok(mut slot) = self.core_home_dir.lock() {
                if slot.is_none() {
                    *slot = p.parent().map(PathBuf::from);
                }
            }
            if let Ok(mut slot) = self.runtime_config_path.lock() {
                *slot = Some(p);
            }
        }
        self
    }

    pub fn concord_ipc_client(&self) -> Option<Arc<crate::concord_ipc::ConcordIpcClient>> {
        self.concord_ipc
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .filter(|c| !c.is_closed())
    }

    pub fn from_client_for_managed(
        client: Arc<MihomoClient>,
        supervisor: Option<CoreSupervisor>,
    ) -> Self {
        Self {
            client,
            capabilities: BackendCapabilities::managed(),
            runtime: Arc::new(Mutex::new(
                supervisor.map(ManagedRuntimeHandle::Unprivileged),
            )),
            elevated: false,
            concord_ipc: Arc::new(std::sync::Mutex::new(None)),
            runtime_config_path: Arc::new(std::sync::Mutex::new(None)),
            core_home_dir: Arc::new(std::sync::Mutex::new(None)),
            user_runtime_config_path: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    pub fn from_service_elevated(
        client: Arc<MihomoClient>,
        ipc: ServiceIpcClient,
        binary_path: PathBuf,
        pid: u32,
        isolated_runtime_dir: PathBuf,
    ) -> Self {
        let apply_file = isolated_runtime_dir.join("applied_profile.yaml");
        let user_rt = isolated_runtime_dir
            .parent()
            .and_then(|p| p.parent())
            .map(|p| p.join("runtime_config.yaml"));
        Self {
            client,
            capabilities: BackendCapabilities::managed(),
            runtime: Arc::new(Mutex::new(Some(ManagedRuntimeHandle::ServiceElevated {
                ipc,
                binary_path,
                pid,
                isolated_runtime_dir: isolated_runtime_dir.clone(),
            }))),
            elevated: true,
            concord_ipc: Arc::new(std::sync::Mutex::new(None)),
            runtime_config_path: Arc::new(std::sync::Mutex::new(Some(apply_file))),
            core_home_dir: Arc::new(std::sync::Mutex::new(Some(isolated_runtime_dir))),
            user_runtime_config_path: Arc::new(std::sync::Mutex::new(user_rt)),
        }
    }

    pub fn is_service_elevated(&self) -> bool {
        self.elevated
    }

    pub async fn running_binary_path(&self) -> Option<PathBuf> {
        match self.runtime.lock().await.as_ref()? {
            ManagedRuntimeHandle::Unprivileged(supervisor) => {
                Some(supervisor.config().binary_path.clone())
            }
            ManagedRuntimeHandle::ServiceElevated { binary_path, .. } => Some(binary_path.clone()),
        }
    }

    /// Polls the privileged service for whether its owned core is still alive.
    /// Returns `None` for unprivileged/supervisor-owned cores.
    pub async fn service_core_alive(&self) -> Option<bool> {
        let mut guard = self.runtime.lock().await;
        match guard.as_mut() {
            Some(ManagedRuntimeHandle::ServiceElevated { ipc, .. }) => {
                match ipc.status_detail().await {
                    Ok(info) => Some(info.running),
                    Err(_) => Some(false),
                }
            }
            _ => None,
        }
    }

    pub async fn subscribe_exit(&self) -> Option<watch::Receiver<Option<String>>> {
        let guard = self.runtime.lock().await;
        match guard.as_ref() {
            Some(ManagedRuntimeHandle::Unprivileged(sup)) => Some(sup.subscribe_exit()),
            _ => None,
        }
    }

    pub fn client(&self) -> &Arc<MihomoClient> {
        &self.client
    }

    pub async fn wait_for_mixed_port(&self, port: u16) -> Result<(), CoreError> {
        let ready = async {
            loop {
                if self
                    .get_configs()
                    .await
                    .is_ok_and(|cfg| cfg.mixed_port == port)
                    && tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                        .await
                        .is_ok()
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(6), ready)
            .await
            .map_err(|_| CoreError::Transport(format!("Mixed port 127.0.0.1:{port} is not ready")))
    }

    pub async fn reload_runtime(&self, yaml: &str) -> Result<(), CoreError> {
        if let Some(ipc) = self.concord_ipc_client() {
            if self.elevated {
                // Elevated core runs from a SYSTEM-owned isolated dir: let rclash_service write
                // `runtime_config.yaml` into that dir (as SYSTEM), then apply it via IPC.
                let mut svc = ServiceIpcClient::connect_default().await?;
                svc.reload_config(yaml.to_owned()).await?;
                // reload_config's service handler skips HTTP PUT in IPC mode; locate the file.
                let dir = self.core_home_dir.lock().ok().and_then(|g| g.clone());
                if let Some(d) = dir {
                    let path_in_home = d.join("runtime_config.yaml");
                    return crate::concord_ipc::apply_existing_file_via_ipc(
                        &ipc,
                        &path_in_home,
                        self.client.endpoint(),
                    )
                    .await;
                }
            }
            let p = self
                .user_runtime_config_path
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .and_then(|p| p.parent().map(|d| d.join("applied_profile.yaml")))
                .unwrap_or_else(|| std::env::temp_dir().join("applied_profile.yaml"));
            return crate::concord_ipc::apply_yaml_text_via_ipc(
                &ipc,
                &p,
                yaml,
                self.client.endpoint(),
            )
            .await;
        }
        let mut guard = self.runtime.lock().await;
        match guard.as_mut() {
            Some(ManagedRuntimeHandle::ServiceElevated { ipc, .. }) => {
                // Service writes atomically into the isolated runtime dir and preserves controller override.
                ipc.reload_config(yaml.to_owned()).await
            }
            Some(ManagedRuntimeHandle::Unprivileged(sup)) => {
                let target = &sup.config().runtime_config_path;
                let parent = target
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(std::env::temp_dir);
                let tmp = parent.join(format!(".runtime_reload_{}.tmp", std::process::id()));
                std::fs::write(&tmp, yaml)?;
                std::fs::rename(&tmp, target)?;
                sup.reload_config(target).await
            }
            None => {
                let body = serde_json::json!({ "payload": yaml });
                // Fallback: send raw YAML body (mihomo supports raw YAML in PUT /configs body).
                let raw = body["payload"].as_str().unwrap_or("").as_bytes().to_vec();
                let tmp = std::env::temp_dir().join(format!(
                    "rclash_fallback_reload_{}.yaml",
                    std::process::id()
                ));
                std::fs::write(&tmp, &raw)?;
                let b =
                    serde_json::to_vec(&serde_json::json!({ "path": tmp.display().to_string() }))
                        .map_err(|e| CoreError::Serialization(e.to_string()))?;
                let res = self
                    .client
                    .transport()
                    .request(hyper::Method::PUT, "/configs?force=true", Some(b))
                    .await;
                let _ = std::fs::remove_file(&tmp);
                res.map(|_| ())
            }
        }
    }

    pub async fn reload_runtime_config(&self, path: &Path) -> Result<(), CoreError> {
        let mut guard = self.runtime.lock().await;
        match guard.as_mut() {
            Some(ManagedRuntimeHandle::Unprivileged(sup)) => sup.reload_config(path).await,
            Some(ManagedRuntimeHandle::ServiceElevated { ipc, .. }) => {
                let yaml = fs::read_to_string(path)?;
                ipc.reload_config(yaml).await
            }
            None => {
                let body = serde_json::json!({ "path": path.display().to_string() });
                let bytes = serde_json::to_vec(&body)
                    .map_err(|e| CoreError::Serialization(e.to_string()))?;
                self.client
                    .transport()
                    .request(hyper::Method::PUT, "/configs?force=true", Some(bytes))
                    .await?;
                Ok(())
            }
        }
    }

    pub async fn stop_managed(&self) -> Result<(), CoreError> {
        if let Ok(mut slot) = self.concord_ipc.lock() {
            *slot = None;
        }
        let mut guard = self.runtime.lock().await;
        match guard.take() {
            Some(ManagedRuntimeHandle::Unprivileged(mut sup)) => sup.stop().await,
            Some(ManagedRuntimeHandle::ServiceElevated { mut ipc, .. }) => ipc.stop_core().await,
            None => Ok(()),
        }
    }
}

crate::external_backend::forward_core_backend!(ManagedCoreBackend, ts_managed);

impl ManagedCoreBackend {
    fn ts_status_inner(
        &self,
    ) -> futures::future::BoxFuture<'_, Result<rclash_core::config::TailscaleStatus, CoreError>>
    {
        Box::pin(async move {
            if let Some(ipc) = self.concord_ipc_client() {
                let v = ipc
                    .call("mesh.status", serde_json::json!({"network": "tailscale"}))
                    .await
                    .map_err(CoreError::Transport)?;
                return Ok(crate::concord_ipc::status_from_rpc(&v));
            }
            Err(CoreError::Unsupported(
                "Tailscale status requires Concord in embedded IPC mode (currently HTTP-only / elevated non-IPC mode)".into(),
            ))
        })
    }

    fn ts_simple_action(
        &self,
        method: &'static str,
    ) -> futures::future::BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            let ipc = self.concord_ipc_client().ok_or_else(|| {
                CoreError::Unsupported("Tailscale control requires Concord IPC mode".into())
            })?;
            ipc.call(method, serde_json::json!({"network": "tailscale"}))
                .await
                .map_err(CoreError::Transport)?;
            Ok(())
        })
    }

    fn ts_ping_inner(
        &self,
        addr: String,
    ) -> futures::future::BoxFuture<'_, Result<(u64, String, String), CoreError>> {
        Box::pin(async move {
            let ipc = self.concord_ipc_client().ok_or_else(|| {
                CoreError::Unsupported("Tailscale ping requires Concord IPC mode".into())
            })?;
            let v = ipc
                .call(
                    "mesh.ping",
                    serde_json::json!({"network": "tailscale", "addr": addr, "timeoutMs": 5000}),
                )
                .await
                .map_err(CoreError::Transport)?;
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

    fn ts_apply_prefs_inner(
        &self,
        prefs: rclash_core::config::TailscalePreferences,
    ) -> futures::future::BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            // Read base YAML from App-writable runtime_config.yaml first (always fresh & writable by App).
            let user_rt = self
                .user_runtime_config_path
                .lock()
                .ok()
                .and_then(|g| g.clone());
            let mut bases: Vec<PathBuf> = Vec::new();
            if let Some(u) = &user_rt {
                bases.push(u.clone());
            }
            if let Ok(g) = self.runtime_config_path.lock() {
                if let Some(p) = g.as_ref() {
                    bases.push(p.clone());
                }
            }
            let base_path = bases
                .into_iter()
                .find(|p| p.is_file())
                .ok_or_else(|| CoreError::Transport("runtime config path unknown".into()))?;
            let raw = std::fs::read_to_string(&base_path)
                .map_err(|e| CoreError::Transport(format!("read runtime config: {e}")))?;
            let mut doc: serde_yaml_ng::Value =
                serde_yaml_ng::from_str(&raw).map_err(|e| CoreError::Validation(e.to_string()))?;
            inject_ts_yaml(&mut doc, &prefs);
            let yaml = serde_yaml_ng::to_string(&doc)
                .map_err(|e| CoreError::Serialization(e.to_string()))?;

            self.reload_runtime(&yaml).await?;
            Ok(())
        })
    }
}

fn inject_ts_yaml(doc: &mut serde_yaml_ng::Value, ts: &rclash_core::config::TailscalePreferences) {
    let Some(map) = doc.as_mapping_mut() else {
        return;
    };
    if !ts.enable {
        map.remove(serde_yaml_ng::Value::String("mesh".into()));
        return;
    }
    let mut ts_map = serde_yaml_ng::Mapping::new();
    let ins = |m: &mut serde_yaml_ng::Mapping, k: &str, v: serde_yaml_ng::Value| {
        m.insert(serde_yaml_ng::Value::String(k.into()), v);
    };
    ins(&mut ts_map, "enable", serde_yaml_ng::Value::Bool(true));
    for (k, v) in [
        ("hostname", &ts.hostname),
        ("auth-key", &ts.auth_key),
        ("control-url", &ts.control_url),
        ("exit-node", &ts.exit_node),
        ("dialer-proxy", &ts.dialer_proxy),
    ] {
        if !v.trim().is_empty() {
            ins(
                &mut ts_map,
                k,
                serde_yaml_ng::Value::String(v.trim().into()),
            );
        }
    }
    ins(
        &mut ts_map,
        "ephemeral",
        serde_yaml_ng::Value::Bool(ts.ephemeral),
    );
    ins(
        &mut ts_map,
        "accept-routes",
        serde_yaml_ng::Value::Bool(ts.accept_routes),
    );
    ins(
        &mut ts_map,
        "exit-node-allow-lan-access",
        serde_yaml_ng::Value::Bool(ts.exit_node_allow_lan_access),
    );
    let seq = |ports: &[u16]| {
        serde_yaml_ng::Value::Sequence(
            ports
                .iter()
                .map(|p| serde_yaml_ng::Value::Number(u64::from(*p).into()))
                .collect(),
        )
    };
    let mut inb = serde_yaml_ng::Mapping::new();
    ins(&mut inb, "tcp", seq(&ts.inbound_tcp));
    ins(&mut inb, "udp", seq(&ts.inbound_udp));
    ins(&mut ts_map, "inbound", serde_yaml_ng::Value::Mapping(inb));
    let mut mesh = serde_yaml_ng::Mapping::new();
    ins(
        &mut mesh,
        "tailscale",
        serde_yaml_ng::Value::Mapping(ts_map),
    );
    ins(map, "mesh", serde_yaml_ng::Value::Mapping(mesh));
}

impl ManagedCoreBackend {
    pub(crate) fn ts_watch_stream(
        &self,
    ) -> futures::stream::BoxStream<'static, rclash_core::config::TailscaleStatus> {
        crate::concord_ipc::spawn_tailscale_watch(self.concord_ipc_client())
    }
}

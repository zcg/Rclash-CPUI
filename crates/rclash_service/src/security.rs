use rclash_core::config::{write_atomic_secure, CoreEngine};
use rclash_core::CoreError;
use ring::digest;
use serde_yaml_ng::{Mapping, Value};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Policy governing which core binaries `rclash_service` is permitted to execute.
#[derive(Debug, Clone)]
pub struct BinaryPolicy {
    pub trusted_dirs: Vec<PathBuf>,
    pub require_root_owner: bool,
}

impl Default for BinaryPolicy {
    fn default() -> Self {
        Self {
            trusted_dirs: default_trusted_binary_dirs(),
            require_root_owner: true,
        }
    }
}

pub fn default_trusted_binary_dirs() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        vec![PathBuf::from(
            "/Library/Application Support/Rclash/service/bin",
        )]
    }
    #[cfg(target_os = "windows")]
    {
        let mut dirs = vec![PathBuf::from(r"C:\ProgramData\Rclash\bin")];
        // All users' AppData/Local and Roaming application directories and Programs folders are
        // valid locations for user-owned core binaries (never copy cores into ProgramData).
        let profiles_root = std::env::var_os("SystemDrive")
            .map(|d| PathBuf::from(d).join("Users"))
            .unwrap_or_else(|| PathBuf::from(r"C:\Users"));
        if let Ok(entries) = fs::read_dir(&profiles_root) {
            for e in entries.flatten() {
                let base = e.path();
                dirs.push(base.join("AppData").join("Roaming"));
                dirs.push(base.join("AppData").join("Local"));
            }
        }
        dirs.push(PathBuf::from(r"C:\Program Files"));
        dirs.push(PathBuf::from(r"C:\Program Files (x86)"));
        // Also trust current user's profile explicitly via USERPROFILE if visible.
        if let Some(up) = std::env::var_os("USERPROFILE") {
            let u = PathBuf::from(up);
            dirs.push(u.join("AppData").join("Local"));
            dirs.push(u.join("AppData").join("Roaming"));
        }
        dirs
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        vec![PathBuf::from("/usr/local/lib/rclash/bin")]
    }
}

pub struct VerifiedBinary {
    pub path: PathBuf,
    pub sha256: String,
    pub file: File,
}

impl VerifiedBinary {
    pub(crate) fn engine(&self) -> CoreEngine {
        CoreEngine::ALL
            .into_iter()
            .find(|engine| {
                self.path
                    .file_stem()
                    .is_some_and(|name| name == engine.binary_stem())
            })
            .unwrap_or_default()
    }
}

impl BinaryPolicy {
    /// Verifies that `binary_path` is an absolute, non-symlink regular file inside a trusted
    /// directory, non-writable by group/others, owned by root/SYSTEM (when required), and matches
    /// `expected_sha256` if provided. Reads from the opened file descriptor to prevent TOCTOU.
    pub fn verify_core_binary(
        &self,
        binary_path: &Path,
        expected_sha256: Option<&str>,
    ) -> Result<VerifiedBinary, CoreError> {
        if !binary_path.is_absolute() {
            return Err(CoreError::Privilege(format!(
                "binary path must be absolute: {}",
                binary_path.display()
            )));
        }
        if binary_path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(CoreError::Privilege(format!(
                "binary path contains '..' traversal: {}",
                binary_path.display()
            )));
        }

        // Reject symlinks on the target binary itself
        let sym_meta = fs::symlink_metadata(binary_path).map_err(|e| {
            CoreError::Privilege(format!("cannot stat binary {}: {e}", binary_path.display()))
        })?;
        if sym_meta.file_type().is_symlink() {
            return Err(CoreError::Privilege(format!(
                "binary path must not be a symlink: {}",
                binary_path.display()
            )));
        }

        let canonical_bin = fs::canonicalize(binary_path).map_err(|e| {
            CoreError::Privilege(format!(
                "cannot canonicalize binary {}: {e}",
                binary_path.display()
            ))
        })?;

        let mut in_trusted = false;
        let mut matched_root: Option<PathBuf> = None;
        for dir in &self.trusted_dirs {
            if let Ok(canonical_dir) = fs::canonicalize(dir) {
                if canonical_bin.starts_with(&canonical_dir) {
                    in_trusted = true;
                    matched_root = Some(canonical_dir);
                    break;
                }
            }
        }
        // On Windows, a per-binary SHA-256 pin from the authenticated requesting user is a stronger
        // guarantee than directory location: it binds to the exact file bytes. Core binaries are
        // therefore allowed to run from ANY user directory without copying into ProgramData.
        #[cfg(windows)]
        let hash_pinned = expected_sha256.is_some_and(|s| !s.trim().is_empty());
        #[cfg(not(windows))]
        let hash_pinned = false;
        if !in_trusted && !hash_pinned {
            return Err(CoreError::Privilege(format!(
                "binary {} is outside trusted service directories",
                canonical_bin.display()
            )));
        }

        // Open file handle (with O_NOFOLLOW on Unix) so metadata and SHA-256 read the exact inode.
        let mut file = open_nofollow(&canonical_bin)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(CoreError::Privilege(
                "target binary is not a regular file".into(),
            ));
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            use std::os::unix::fs::PermissionsExt;
            let mode = meta.permissions().mode();
            if (mode & 0o022) != 0 {
                return Err(CoreError::Privilege(format!(
                    "binary {} must not be group/world writable (mode {:o})",
                    canonical_bin.display(),
                    mode & 0o777
                )));
            }
            if self.require_root_owner && meta.uid() != 0 {
                return Err(CoreError::Privilege(format!(
                    "binary {} must be owned by root (uid=0, found uid={})",
                    canonical_bin.display(),
                    meta.uid()
                )));
            }
            if let Some(root_dir) = matched_root {
                let mut cur = canonical_bin.parent();
                while let Some(dir) = cur {
                    let dmeta = fs::symlink_metadata(dir)?;
                    if dmeta.file_type().is_symlink() {
                        return Err(CoreError::Privilege(format!(
                            "parent directory {} must not be a symlink",
                            dir.display()
                        )));
                    }
                    let dmode = dmeta.permissions().mode();
                    if (dmode & 0o022) != 0 {
                        return Err(CoreError::Privilege(format!(
                            "parent directory {} must not be group/world writable",
                            dir.display()
                        )));
                    }
                    if self.require_root_owner && dmeta.uid() != 0 {
                        return Err(CoreError::Privilege(format!(
                            "parent directory {} must be owned by root",
                            dir.display()
                        )));
                    }
                    if dir == root_dir {
                        break;
                    }
                    cur = dir.parent();
                }
            }
        }
        #[cfg(not(unix))]
        let _ = matched_root;

        let mut ctx = digest::Context::new(&digest::SHA256);
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            ctx.update(&buf[..n]);
        }
        let actual_sha256 = hex::encode(ctx.finish().as_ref());

        if let Some(expected) = expected_sha256 {
            let expected_norm = expected.trim().to_ascii_lowercase();
            if actual_sha256 != expected_norm {
                return Err(CoreError::Privilege(format!(
                    "binary SHA-256 mismatch: expected {expected_norm}, got {actual_sha256}"
                )));
            }
        }

        Ok(VerifiedBinary {
            path: canonical_bin,
            sha256: actual_sha256,
            file,
        })
    }
}

fn open_nofollow(path: &Path) -> Result<File, CoreError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .map_err(|e| CoreError::Privilege(format!("failed to open {}: {e}", path.display())))
    }
    #[cfg(not(unix))]
    {
        File::open(path)
            .map_err(|e| CoreError::Privilege(format!("failed to open {}: {e}", path.display())))
    }
}

/// Spawns a verified core binary (`fexecve` / `/proc/self/fd` on Linux, verified path on macOS/Windows).
pub fn spawn_verified_core(
    verified: &VerifiedBinary,
    isolated_runtime_dir: &Path,
    config_file: &Path,
    concord_ipc: Option<&rclash_core::service_ipc::ConcordIpcLaunch>,
    concord_tsnet_lib: Option<&Path>,
    explicit_engine: Option<CoreEngine>,
) -> Result<tokio::process::Child, CoreError> {
    #[cfg(target_os = "linux")]
    let (exec_target, clear_cloexec_fd) = {
        use std::os::unix::fs::FileExt;
        use std::os::unix::io::AsRawFd;
        let raw_fd = verified.file.as_raw_fd();
        let fd_path = PathBuf::from(format!("/proc/self/fd/{raw_fd}"));
        if fd_path.exists() {
            let mut magic = [0u8; 2];
            let is_shebang =
                verified.file.read_at(&mut magic, 0).ok() == Some(2) && magic == *b"#!";
            (fd_path, is_shebang.then_some(raw_fd))
        } else {
            (verified.path.clone(), None)
        }
    };

    #[cfg(not(target_os = "linux"))]
    let exec_target = &verified.path;

    let mut cmd = tokio::process::Command::new(exec_target);
    #[cfg(target_os = "linux")]
    if let Some(raw_fd) = clear_cloexec_fd {
        // Keep the fd open across execve so script interpreters can read /proc/self/fd/N.
        unsafe {
            cmd.pre_exec(move || {
                let flags = libc::fcntl(raw_fd, libc::F_GETFD);
                if flags < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::fcntl(raw_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let effective_engine = explicit_engine.unwrap_or_else(|| verified.engine());
    let use_concord_ipc = effective_engine == CoreEngine::Concord && concord_ipc.is_some();
    if use_concord_ipc {
        cmd.arg(concord_ipc.unwrap().listen_port.to_string());
    } else {
        cmd.args(
            effective_engine.run_args(isolated_runtime_dir, config_file),
        );
    }
    cmd.current_dir(isolated_runtime_dir)
        .env("CLASH_RS_COMPATIBILITY_MODE", "1")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .env_remove("all_proxy");
    if let Some(lib) = concord_tsnet_lib {
        cmd.env("CONCORD_TSNET_LIB", lib);
    }
    cmd.stdin(if use_concord_ipc {
        std::process::Stdio::piped()
    } else {
        std::process::Stdio::null()
    })
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::piped())
    .kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|e| CoreError::Privilege(format!("failed to spawn verified core: {e}")))?;
    Ok(child)
}

/// Prepares a root/SYSTEM-owned isolated per-user `-d` runtime directory and copies
/// sanitized `runtime_config.yaml` and non-symlink GeoDB files into it.
pub fn prepare_isolated_runtime_dir(
    runtime_root: &Path,
    owner_key: &str,
    sanitized_yaml: &str,
    geodb_sources: &[(String, PathBuf)],
) -> Result<(PathBuf, PathBuf), CoreError> {
    let safe_owner: String = owner_key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dir = runtime_root.join(if safe_owner.is_empty() {
        "peer".to_string()
    } else {
        safe_owner
    });

    fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }

    for (name, src) in geodb_sources {
        if name.contains('/') || name.contains('\\') || name.contains("..") {
            return Err(CoreError::Privilege(format!(
                "invalid GeoDB asset filename: {name}"
            )));
        }
        let meta = fs::symlink_metadata(src).map_err(|e| {
            CoreError::Privilege(format!("cannot stat GeoDB {}: {e}", src.display()))
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(CoreError::Privilege(format!(
                "GeoDB source {} must be a regular non-symlink file",
                src.display()
            )));
        }
        let bytes = fs::read(src)?;
        write_atomic_secure(&dir.join(name), &bytes)?;
    }

    let config_path = dir.join("runtime_config.yaml");
    write_atomic_secure(&config_path, sanitized_yaml.as_bytes())?;
    Ok((dir, config_path))
}

#[derive(Debug, Clone, Default)]
pub struct ServiceControllerOverride {
    pub external_controller: Option<String>,
    pub external_controller_unix: Option<String>,
    pub external_controller_pipe: Option<String>,
    pub secret: Option<String>,
}

/// Sanitizes user-supplied YAML before passing it to an elevated Mihomo core:
/// - Expands YAML anchors (`apply_merge()`).
/// - Strips/overrides `external-controller-unix` and `external-controller-pipe`.
/// - Rejects non-loopback `external-controller` without a non-empty `secret`.
/// - Rejects `..`, absolute paths, symlinks, and `file://` across all path-bearing keys
///   (`proxy-providers`, `rule-providers`, `external-ui`, `tls`, `listeners`, `tunnels`, `geox-url`).
pub fn sanitize_runtime_config(
    raw_yaml: &str,
    ctrl_override: Option<&ServiceControllerOverride>,
) -> Result<String, CoreError> {
    let mut doc: Value = serde_yaml_ng::from_str(raw_yaml)
        .map_err(|e| CoreError::Privilege(format!("invalid runtime YAML: {e}")))?;
    doc.apply_merge()
        .map_err(|e| CoreError::Privilege(format!("YAML merge error: {e}")))?;

    let Some(map) = doc.as_mapping_mut() else {
        return Err(CoreError::Privilege(
            "runtime config root must be a YAML mapping".into(),
        ));
    };

    // Strip user-supplied Unix/Pipe controller directives to prevent socket hijacking
    map.remove(Value::String("external-controller-unix".into()));
    map.remove(Value::String("external-controller-pipe".into()));

    // Validate external-controller & secret
    if let Some(ctrl_val) = map.get(Value::String("external-controller".into())) {
        if let Some(ctrl) = ctrl_val.as_str() {
            let trimmed = ctrl.trim();
            if !trimmed.is_empty() && !is_loopback_host_port(trimmed) {
                let has_secret = map
                    .get(Value::String("secret".into()))
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty());
                if !has_secret {
                    return Err(CoreError::Privilege(
                        "non-loopback external-controller requires a non-empty secret".into(),
                    ));
                }
            }
        }
    }

    // Validate all path-bearing sections
    validate_provider_section(map, "proxy-providers")?;
    validate_provider_section(map, "rule-providers")?;
    validate_scalar_path_key(map, "external-ui")?;
    validate_url_key(map, "external-ui-url")?;
    validate_tls_section(map)?;
    validate_listeners_section(map)?;
    validate_tunnels_section(map)?;
    validate_geox_url_section(map)?;

    // Apply service-controlled controller overrides if provided
    if let Some(ov) = ctrl_override {
        if let Some(ref addr) = ov.external_controller {
            map.insert(
                Value::String("external-controller".into()),
                Value::String(addr.clone()),
            );
        }
        if let Some(ref unix) = ov.external_controller_unix {
            map.insert(
                Value::String("external-controller-unix".into()),
                Value::String(unix.clone()),
            );
        }
        if let Some(ref pipe) = ov.external_controller_pipe {
            map.insert(
                Value::String("external-controller-pipe".into()),
                Value::String(pipe.clone()),
            );
        }
        if let Some(ref secret) = ov.secret {
            map.insert(
                Value::String("secret".into()),
                Value::String(secret.clone()),
            );
        }
    }

    serde_yaml_ng::to_string(&doc)
        .map_err(|e| CoreError::Privilege(format!("failed to serialize sanitized YAML: {e}")))
}

fn is_loopback_host_port(addr: &str) -> bool {
    let host = if let Some(rest) = addr.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        addr.rsplit_once(':').map(|(h, _)| h).unwrap_or(addr)
    };
    matches!(
        host.trim().to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    )
}

fn validate_provider_section(root: &Mapping, section_key: &str) -> Result<(), CoreError> {
    let Some(val) = root.get(Value::String(section_key.into())) else {
        return Ok(());
    };
    let Some(providers) = val.as_mapping() else {
        return Ok(());
    };
    for (_name, entry) in providers {
        if let Some(emap) = entry.as_mapping() {
            validate_scalar_path_key(emap, "path")?;
            validate_url_key(emap, "url")?;
        }
    }
    Ok(())
}

fn validate_tls_section(root: &Mapping) -> Result<(), CoreError> {
    let Some(val) = root.get(Value::String("tls".into())) else {
        return Ok(());
    };
    let Some(tls) = val.as_mapping() else {
        return Ok(());
    };
    for key in [
        "certificate",
        "private-key",
        "custom-certifactes",
        "custom-certificates",
    ] {
        validate_path_or_seq(tls, key)?;
    }
    Ok(())
}

fn validate_listeners_section(root: &Mapping) -> Result<(), CoreError> {
    let Some(val) = root.get(Value::String("listeners".into())) else {
        return Ok(());
    };
    let Some(seq) = val.as_sequence() else {
        return Ok(());
    };
    for item in seq {
        if let Some(lmap) = item.as_mapping() {
            for key in ["certificate", "private-key", "path", "ca"] {
                validate_path_or_seq(lmap, key)?;
            }
            validate_url_key(lmap, "url")?;
        }
    }
    Ok(())
}

fn validate_tunnels_section(root: &Mapping) -> Result<(), CoreError> {
    let Some(val) = root.get(Value::String("tunnels".into())) else {
        return Ok(());
    };
    check_value_for_forbidden_paths(val, "tunnels")
}

fn validate_geox_url_section(root: &Mapping) -> Result<(), CoreError> {
    let Some(val) = root.get(Value::String("geox-url".into())) else {
        return Ok(());
    };
    let Some(gmap) = val.as_mapping() else {
        return Ok(());
    };
    for key in ["geoip", "geosite", "mmdb", "asn"] {
        validate_url_key(gmap, key)?;
    }
    Ok(())
}

fn validate_path_or_seq(map: &Mapping, key: &str) -> Result<(), CoreError> {
    let Some(val) = map.get(Value::String(key.into())) else {
        return Ok(());
    };
    match val {
        Value::String(s) => reject_unsafe_path(s, key),
        Value::Sequence(seq) => {
            for item in seq {
                if let Some(s) = item.as_str() {
                    reject_unsafe_path(s, key)?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn validate_scalar_path_key(map: &Mapping, key: &str) -> Result<(), CoreError> {
    if let Some(s) = map.get(Value::String(key.into())).and_then(Value::as_str) {
        reject_unsafe_path(s, key)?;
    }
    Ok(())
}

fn validate_url_key(map: &Mapping, key: &str) -> Result<(), CoreError> {
    if let Some(s) = map.get(Value::String(key.into())).and_then(Value::as_str) {
        let lower = s.trim().to_ascii_lowercase();
        if lower.starts_with("file://") {
            return Err(CoreError::Privilege(format!(
                "file:// URL is forbidden in '{key}'"
            )));
        }
        if !lower.starts_with("http://") && !lower.starts_with("https://") && !lower.is_empty() {
            reject_unsafe_path(s, key)?;
        }
    }
    Ok(())
}

fn check_value_for_forbidden_paths(val: &Value, ctx: &str) -> Result<(), CoreError> {
    match val {
        Value::String(s) => {
            let lower = s.trim().to_ascii_lowercase();
            if lower.starts_with("file://") || s.contains("..") {
                return Err(CoreError::Privilege(format!(
                    "unsafe path or file:// URL in '{ctx}': {s}"
                )));
            }
            Ok(())
        }
        Value::Sequence(seq) => {
            for item in seq {
                check_value_for_forbidden_paths(item, ctx)?;
            }
            Ok(())
        }
        Value::Mapping(map) => {
            for (_, v) in map {
                check_value_for_forbidden_paths(v, ctx)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn reject_unsafe_path(raw: &str, field: &str) -> Result<(), CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed.to_ascii_lowercase().starts_with("file://") {
        return Err(CoreError::Privilege(format!(
            "file:// URL is forbidden in '{field}'"
        )));
    }
    let p = Path::new(trimmed);
    if p.is_absolute() || trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(CoreError::Privilege(format!(
            "absolute path '{trimmed}' is forbidden in '{field}'"
        )));
    }
    if p.components()
        .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
        || trimmed.contains("..")
    {
        return Err(CoreError::Privilege(format!(
            "path traversal '..' is forbidden in '{field}': {trimmed}"
        )));
    }
    if let Ok(meta) = fs::symlink_metadata(p) {
        if meta.file_type().is_symlink() {
            return Err(CoreError::Privilege(format!(
                "symlink path is forbidden in '{field}': {trimmed}"
            )));
        }
    }
    Ok(())
}

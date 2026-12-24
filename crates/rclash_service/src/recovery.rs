use rclash_core::CoreError;
use serde::Deserialize;

/// Authenticated IPC client identity extracted from OS kernel peer credentials.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PeerIdentity {
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub pid: Option<u32>,
    pub windows_sid: Option<String>,
}

impl PeerIdentity {
    pub fn owner_key(&self) -> String {
        if let Some(sid) = &self.windows_sid {
            format!("sid_{sid}")
        } else if let Some(uid) = self.uid {
            format!("uid_{uid}")
        } else {
            "unknown".to_string()
        }
    }

    pub fn matches_owner(&self, other: &PeerIdentity) -> bool {
        if let (Some(a), Some(b)) = (&self.windows_sid, &other.windows_sid) {
            return a == b;
        }
        if let (Some(a), Some(b)) = (self.uid, other.uid) {
            return a == b;
        }
        false
    }
}

#[derive(Debug, Clone, Deserialize)]
struct BackupPayload {
    #[serde(default)]
    interfaces: Vec<NicSnapshot>,
}

#[derive(Debug, Clone, Deserialize)]
struct NicSnapshot {
    #[allow(dead_code)]
    interface_name: String,
    #[serde(default)]
    http_enabled: bool,
    #[serde(default)]
    http_server: String,
    #[serde(default)]
    http_port: u16,
    #[serde(default)]
    bypass_domains: Vec<String>,
}

/// Validates a Windows client SID and returns the exact `HKEY_USERS` subkey path
/// (`<client-SID>\Software\Microsoft\Windows\CurrentVersion\Internet Settings`).
/// Explicitly rejects `.DEFAULT`, `S-1-5-18` (SYSTEM), and path-traversal characters.
pub fn windows_user_internet_settings_subkey(client_sid: &str) -> Result<String, CoreError> {
    let trimmed = client_sid.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case(".DEFAULT")
        || trimmed.eq_ignore_ascii_case("S-1-5-18")
        || !trimmed.starts_with("S-1-")
        || trimmed.contains('\\')
        || trimmed.contains('/')
        || trimmed.contains("..")
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || c == 'S' || c == '-')
    {
        return Err(CoreError::Privilege(format!(
            "invalid Windows client SID for HKEY_USERS proxy recovery: {client_sid}"
        )));
    }
    Ok(format!(
        r"{trimmed}\Software\Microsoft\Windows\CurrentVersion\Internet Settings"
    ))
}

pub trait CrashRecoveryHandler: Send + Sync {
    fn restore_sysproxy_on_eof(
        &self,
        peer: &PeerIdentity,
        backup_json: Option<&str>,
    ) -> Result<(), CoreError>;
}

#[derive(Debug, Clone, Default)]
pub struct OsCrashRecoveryHandler;

impl CrashRecoveryHandler for OsCrashRecoveryHandler {
    fn restore_sysproxy_on_eof(
        &self,
        _peer: &PeerIdentity,
        backup_json: Option<&str>,
    ) -> Result<(), CoreError> {
        #[cfg(target_os = "macos")]
        {
            restore_macos(backup_json)
        }
        #[cfg(target_os = "windows")]
        {
            restore_windows(_peer, backup_json)
        }
        #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
        {
            // On Linux, user-session gsettings/KDE proxy lives in the unprivileged desktop session;
            // rclash_service stops the elevated core immediately and GUI restores via `sysproxy_dirty.lock`.
            let _ = backup_json;
            Ok(())
        }
    }
}

#[cfg(target_os = "macos")]
fn restore_macos(backup_json: Option<&str>) -> Result<(), CoreError> {
    use std::process::Command;

    const NETWORKSETUP: &str = "/usr/sbin/networksetup";
    let Some(raw) = backup_json else {
        return Ok(());
    };
    let parsed: BackupPayload = serde_json::from_str(raw)
        .map_err(|e| CoreError::Serialization(format!("invalid sysproxy backup JSON: {e}")))?;

    for nic in &parsed.interfaces {
        let svc = &nic.interface_name;
        if nic.http_enabled && !nic.http_server.is_empty() && nic.http_port > 0 {
            let p = nic.http_port.to_string();
            let _ = Command::new(NETWORKSETUP)
                .args(["-setwebproxy", svc, &nic.http_server, &p])
                .status();
            let _ = Command::new(NETWORKSETUP)
                .args(["-setwebproxystate", svc, "on"])
                .status();
        } else {
            let _ = Command::new(NETWORKSETUP)
                .args(["-setwebproxystate", svc, "off"])
                .status();
        }
        if nic.https_enabled && !nic.https_server.is_empty() && nic.https_port > 0 {
            let p = nic.https_port.to_string();
            let _ = Command::new(NETWORKSETUP)
                .args(["-setsecurewebproxy", svc, &nic.https_server, &p])
                .status();
            let _ = Command::new(NETWORKSETUP)
                .args(["-setsecurewebproxystate", svc, "on"])
                .status();
        } else {
            let _ = Command::new(NETWORKSETUP)
                .args(["-setsecurewebproxystate", svc, "off"])
                .status();
        }
        if nic.socks_enabled && !nic.socks_server.is_empty() && nic.socks_port > 0 {
            let p = nic.socks_port.to_string();
            let _ = Command::new(NETWORKSETUP)
                .args(["-setsocksfirewallproxy", svc, &nic.socks_server, &p])
                .status();
            let _ = Command::new(NETWORKSETUP)
                .args(["-setsocksfirewallproxystate", svc, "on"])
                .status();
        } else {
            let _ = Command::new(NETWORKSETUP)
                .args(["-setsocksfirewallproxystate", svc, "off"])
                .status();
        }
        if !nic.bypass_domains.is_empty() {
            let mut args = vec!["-setproxybypassdomains", svc.as_str()];
            for b in &nic.bypass_domains {
                args.push(b.as_str());
            }
            let _ = Command::new(NETWORKSETUP).args(&args).status();
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn restore_windows(peer: &PeerIdentity, backup_json: Option<&str>) -> Result<(), CoreError> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_USERS, KEY_WRITE, REG_DWORD, REG_SZ,
    };

    let Some(sid) = peer.windows_sid.as_deref() else {
        return Err(CoreError::Privilege(
            "missing Windows client SID for HKEY_USERS recovery".into(),
        ));
    };
    let subkey = windows_user_internet_settings_subkey(sid)?;
    let wsub: Vec<u16> = OsStr::new(&subkey).encode_wide().chain(Some(0)).collect();
    let mut hkey: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_USERS, wsub.as_ptr(), 0, KEY_WRITE, &mut hkey) };
    if rc != ERROR_SUCCESS {
        return Err(CoreError::Privilege(format!(
            "RegOpenKeyExW(HKEY_USERS\\{subkey}) failed with {rc}"
        )));
    }

    let parsed = backup_json
        .and_then(|raw| serde_json::from_str::<BackupPayload>(raw).ok())
        .unwrap_or(BackupPayload {
            interfaces: Vec::new(),
        });

    let write_dword = |name: &str, val: u32| {
        let wn: Vec<u16> = OsStr::new(name).encode_wide().chain(Some(0)).collect();
        unsafe {
            RegSetValueExW(
                hkey,
                wn.as_ptr(),
                0,
                REG_DWORD,
                (&val as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    };
    let write_sz = |name: &str, val: &str| {
        let wn: Vec<u16> = OsStr::new(name).encode_wide().chain(Some(0)).collect();
        let wv: Vec<u16> = OsStr::new(val).encode_wide().chain(Some(0)).collect();
        unsafe {
            RegSetValueExW(
                hkey,
                wn.as_ptr(),
                0,
                REG_SZ,
                wv.as_ptr().cast(),
                (wv.len() * 2) as u32,
            );
        }
    };

    if let Some(nic) = parsed.interfaces.first() {
        write_dword("ProxyEnable", u32::from(nic.http_enabled));
        let server = if !nic.http_server.is_empty() && nic.http_port > 0 {
            format!("{}:{}", nic.http_server, nic.http_port)
        } else {
            String::new()
        };
        write_sz("ProxyServer", &server);
        write_sz("ProxyOverride", &nic.bypass_domains.join(";"));
    } else {
        write_dword("ProxyEnable", 0);
    }

    unsafe { RegCloseKey(hkey) };
    Ok(())
}

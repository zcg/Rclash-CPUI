use std::path::Path;

pub const MACOS_SERVICE_LABEL: &str = "io.rclash.service";
pub const LINUX_SERVICE_NAME: &str = "rclash-service";
pub const WINDOWS_SERVICE_NAME: &str = "RclashService";

pub fn render_launchd_plist(service_bin: &Path, socket_path: &Path) -> String {
    let bin = service_bin.display();
    let sock = socket_path.display();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{MACOS_SERVICE_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{bin}</string>
        <string>--socket</string>
        <string>{sock}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardOutPath</key>
    <string>/var/log/rclash-service.log</string>
    <key>StandardErrorPath</key>
    <string>/var/log/rclash-service.err.log</string>
</dict>
</plist>
"#
    )
}

pub fn render_systemd_unit(service_bin: &Path, socket_path: &Path) -> String {
    let bin = service_bin.display();
    let sock = socket_path.display();
    format!(
        r#"[Unit]
Description=Rclash Privileged TUN & Crash-Recovery Service
After=network-online.target

[Service]
Type=simple
ExecStart={bin} --socket {sock}
Restart=on-failure
RestartSec=2s
NoNewPrivileges=no
ProtectHome=read-only

[Install]
WantedBy=multi-user.target
"#
    )
}

pub fn windows_sc_create_args(service_bin: &Path) -> Vec<String> {
    vec![
        "create".into(),
        WINDOWS_SERVICE_NAME.into(),
        format!("binPath= \"{}\"", service_bin.display()),
        "start= auto".into(),
        "DisplayName= Rclash Privileged Service".into(),
    ]
}

#[cfg(windows)]
pub mod windows_manage {
    use super::WINDOWS_SERVICE_NAME;
    use std::ffi::OsStr;
    use std::fs;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::path::{Component, Path, PathBuf};
    use std::process::Command;
    use std::ptr;
    use std::thread;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST,
        ERROR_SERVICE_MARKED_FOR_DELETE, ERROR_SERVICE_NOT_ACTIVE,
    };
    use windows_sys::Win32::System::Services::{
        ChangeServiceConfigW, CloseServiceHandle, ControlService, CreateServiceW, DeleteService,
        OpenSCManagerW, OpenServiceW, QueryServiceStatus, StartServiceW, SC_HANDLE,
        SC_MANAGER_ALL_ACCESS, SERVICE_ALL_ACCESS, SERVICE_AUTO_START, SERVICE_CONTROL_STOP,
        SERVICE_ERROR_NORMAL, SERVICE_RUNNING, SERVICE_STATUS, SERVICE_STOPPED,
        SERVICE_WIN32_OWN_PROCESS,
    };

    pub const WINDOWS_PROGRAM_DATA_ROOT: &str = r"C:\ProgramData\Rclash";
    pub const WINDOWS_TRUSTED_BIN_DIR: &str = r"C:\ProgramData\Rclash\bin";
    pub const WINDOWS_RUNTIME_DIR: &str = r"C:\ProgramData\Rclash\runtime";
    pub const WINDOWS_INSTALLED_SERVICE: &str = r"C:\ProgramData\Rclash\bin\rclash_service.exe";
    pub const WINDOWS_SERVICE_DISPLAY_NAME: &str = "Rclash Privileged Service";

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    struct ScHandleGuard(SC_HANDLE);
    impl Drop for ScHandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = CloseServiceHandle(self.0);
                }
            }
        }
    }

    fn copy_with_retry(src: &Path, dst: &Path) -> Result<(), String> {
        if !src.is_file() {
            return Err(format!("Source binary not found: {}", src.display()));
        }
        if let (Ok(c_src), Ok(c_dst)) = (fs::canonicalize(src), fs::canonicalize(dst)) {
            if c_src == c_dst {
                return Ok(());
            }
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create directory {}: {e}", parent.display()))?;
        }
        let mut last_err = None;
        for attempt in 0..20 {
            match fs::copy(src, dst) {
                Ok(_) => return Ok(()),
                Err(err) => {
                    last_err = Some(err);
                    // Windows locks the executable image of a running service process for write,
                    // but allows RENAMING it out of the way. Move the old image aside so the
                    // fresh binary can be written immediately (even if an old service hangs on stop).
                    if dst.exists() {
                        let old_name = dst.with_extension("old.exe");
                        let _ = fs::remove_file(&old_name);
                        if fs::rename(dst, &old_name).is_ok() {
                            if fs::copy(src, dst).is_ok() {
                                return Ok(());
                            }
                            // Restore on unexpected failure.
                            let _ = fs::rename(&old_name, dst);
                        }
                    }
                    if attempt < 19 {
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        }
        Err(format!(
            "Failed to copy {} to {}: {}",
            src.display(),
            dst.display(),
            last_err
                .map(|e| e.to_string())
                .unwrap_or_else(|| "unknown error".into())
        ))
    }

    fn apply_acl(path: &str, grants: &[&str]) -> Result<(), String> {
        let mut args = vec![path, "/inheritance:r", "/grant:r"];
        args.extend_from_slice(grants);
        let out = Command::new("icacls")
            .args(&args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to run icacls on {path}: {e}"))?;
        if !out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let detail = format!("{stdout}\n{stderr}").trim().to_string();
            return Err(format!(
                "icacls failed for {path} ({}): {detail}",
                out.status
            ));
        }
        Ok(())
    }

    fn wait_for_service_stopped(svc: SC_HANDLE, max_polls: usize) -> Result<(), String> {
        let mut status = unsafe { std::mem::zeroed::<SERVICE_STATUS>() };
        for _ in 0..max_polls {
            if unsafe { QueryServiceStatus(svc, &mut status) } == 0 {
                let code = unsafe { GetLastError() };
                return Err(format!("QueryServiceStatus failed (error {code})"));
            }
            if status.dwCurrentState == SERVICE_STOPPED {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(100));
        }
        Err("Timed out waiting for existing RclashService to stop".into())
    }

    fn stop_service_if_running(svc: SC_HANDLE, max_polls: usize) -> Result<(), String> {
        let mut status = unsafe { std::mem::zeroed::<SERVICE_STATUS>() };
        if unsafe { ControlService(svc, SERVICE_CONTROL_STOP, &mut status) } == 0 {
            let code = unsafe { GetLastError() };
            if code != ERROR_SERVICE_NOT_ACTIVE {
                return Err(format!("ControlService(STOP) failed (error {code})"));
            }
            return Ok(());
        }
        wait_for_service_stopped(svc, max_polls)
    }

    fn force_terminate_stale_service() {
        if let Ok(out) = Command::new("sc")
            .args(["queryex", "RclashService"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix("PID") {
                    if let Some(colon) = rest.find(':') {
                        if let Ok(pid) = rest[colon + 1..].trim().parse::<u32>() {
                            if pid != 0 {
                                let _ = Command::new("taskkill")
                                    .args(["/F", "/PID", &pid.to_string()])
                                    .creation_flags(CREATE_NO_WINDOW)
                                    .output();
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn install_windows_service(
        service_src: &Path,
        core_src: Option<&Path>,
        core_dst: Option<&Path>,
    ) -> Result<(), String> {
        fs::create_dir_all(WINDOWS_TRUSTED_BIN_DIR)
            .map_err(|e| format!("Failed to create {WINDOWS_TRUSTED_BIN_DIR}: {e}"))?;
        fs::create_dir_all(WINDOWS_RUNTIME_DIR)
            .map_err(|e| format!("Failed to create {WINDOWS_RUNTIME_DIR}: {e}"))?;

        apply_acl(
            WINDOWS_PROGRAM_DATA_ROOT,
            &[
                "*S-1-5-18:(OI)(CI)F",
                "*S-1-5-32-544:(OI)(CI)F",
                "*S-1-5-11:(OI)(CI)RX",
            ],
        )?;
        apply_acl(
            WINDOWS_RUNTIME_DIR,
            &["*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F"],
        )?;

        let scm_raw = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_ALL_ACCESS) };
        if scm_raw.is_null() {
            let code = unsafe { GetLastError() };
            return Err(format!("OpenSCManagerW failed (error {code})"));
        }
        let scm = ScHandleGuard(scm_raw);

        let svc_w = to_wide(WINDOWS_SERVICE_NAME);
        let disp_w = to_wide(WINDOWS_SERVICE_DISPLAY_NAME);
        let bin_cmd = format!("\"{WINDOWS_INSTALLED_SERVICE}\"");
        let bin_w = to_wide(&bin_cmd);

        let existing_raw = unsafe { OpenServiceW(scm.0, svc_w.as_ptr(), SERVICE_ALL_ACCESS) };
        let mut existing = if existing_raw.is_null() {
            let code = unsafe { GetLastError() };
            if code != ERROR_SERVICE_DOES_NOT_EXIST {
                return Err(format!("OpenServiceW failed (error {code})"));
            }
            None
        } else {
            Some(ScHandleGuard(existing_raw))
        };

        if let Some(svc) = existing.as_ref() {
            if let Err(stop_err) = stop_service_if_running(svc.0, 50) {
                eprintln!("[installer] graceful service stop failed ({stop_err}), terminating stale service process");
                force_terminate_stale_service();
                if let Err(err) = stop_service_if_running(svc.0, 50) {
                    // If it is still marked for delete or stopping, proceed after a short grace period.
                    eprintln!("[installer] service stop retry after kill: {err}");
                    thread::sleep(Duration::from_millis(1000));
                }
            }
        }

        copy_with_retry(service_src, Path::new(WINDOWS_INSTALLED_SERVICE))?;
        // Do not copy core binaries into ProgramData: cores run directly from user directories.
        let _ = (core_src, core_dst);

        let svc_handle = if let Some(svc) = existing.take() {
            let changed = unsafe {
                ChangeServiceConfigW(
                    svc.0,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    bin_w.as_ptr(),
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    disp_w.as_ptr(),
                )
            };
            if changed != 0 {
                svc
            } else {
                let code = unsafe { GetLastError() };
                if code != ERROR_SERVICE_MARKED_FOR_DELETE {
                    return Err(format!("ChangeServiceConfigW failed (error {code})"));
                }
                drop(svc);
                let mut created = None;
                let mut last_code = code;
                for _ in 0..30 {
                    thread::sleep(Duration::from_millis(100));
                    let handle = unsafe {
                        CreateServiceW(
                            scm.0,
                            svc_w.as_ptr(),
                            disp_w.as_ptr(),
                            SERVICE_ALL_ACCESS,
                            SERVICE_WIN32_OWN_PROCESS,
                            SERVICE_AUTO_START,
                            SERVICE_ERROR_NORMAL,
                            bin_w.as_ptr(),
                            ptr::null(),
                            ptr::null_mut(),
                            ptr::null(),
                            ptr::null(),
                            ptr::null(),
                        )
                    };
                    if !handle.is_null() {
                        created = Some(ScHandleGuard(handle));
                        break;
                    }
                    last_code = unsafe { GetLastError() };
                    if last_code != ERROR_SERVICE_MARKED_FOR_DELETE {
                        break;
                    }
                }
                created.ok_or_else(|| {
                    format!("CreateServiceW failed after deletion wait (error {last_code})")
                })?
            }
        } else {
            let handle = unsafe {
                CreateServiceW(
                    scm.0,
                    svc_w.as_ptr(),
                    disp_w.as_ptr(),
                    SERVICE_ALL_ACCESS,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    bin_w.as_ptr(),
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                )
            };
            if handle.is_null() {
                let code = unsafe { GetLastError() };
                return Err(format!("CreateServiceW failed (error {code})"));
            }
            ScHandleGuard(handle)
        };

        if unsafe { StartServiceW(svc_handle.0, 0, ptr::null()) } == 0 {
            let code = unsafe { GetLastError() };
            if code != ERROR_SERVICE_ALREADY_RUNNING {
                return Err(format!("StartServiceW failed (error {code})"));
            }
        }

        let mut status = unsafe { std::mem::zeroed::<SERVICE_STATUS>() };
        for _ in 0..80 {
            if unsafe { QueryServiceStatus(svc_handle.0, &mut status) } == 0 {
                let code = unsafe { GetLastError() };
                return Err(format!(
                    "QueryServiceStatus after start failed (error {code})"
                ));
            }
            if status.dwCurrentState == SERVICE_RUNNING {
                return Ok(());
            }
            if status.dwCurrentState == SERVICE_STOPPED {
                return Err(format!(
                    "RclashService stopped unexpectedly during startup (win32_exit={}, service_exit={})",
                    status.dwWin32ExitCode, status.dwServiceSpecificExitCode
                ));
            }
            thread::sleep(Duration::from_millis(100));
        }

        Err("Timed out waiting for RclashService to enter SERVICE_RUNNING".into())
    }

    pub fn uninstall_windows_service() -> Result<(), String> {
        let scm_raw = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_ALL_ACCESS) };
        if scm_raw.is_null() {
            let code = unsafe { GetLastError() };
            return Err(format!("OpenSCManagerW failed (error {code})"));
        }
        let scm = ScHandleGuard(scm_raw);

        let svc_w = to_wide(WINDOWS_SERVICE_NAME);
        let svc_raw = unsafe { OpenServiceW(scm.0, svc_w.as_ptr(), SERVICE_ALL_ACCESS) };
        if svc_raw.is_null() {
            let code = unsafe { GetLastError() };
            if code == ERROR_SERVICE_DOES_NOT_EXIST {
                return Ok(());
            }
            return Err(format!("OpenServiceW failed (error {code})"));
        }
        let svc = ScHandleGuard(svc_raw);

        stop_service_if_running(svc.0, 60)?;

        if unsafe { DeleteService(svc.0) } == 0 {
            let code = unsafe { GetLastError() };
            if code != ERROR_SERVICE_MARKED_FOR_DELETE {
                return Err(format!("DeleteService failed (error {code})"));
            }
        }
        Ok(())
    }

    pub fn sync_windows_core_binary(src: &Path, dst: &Path) -> Result<(), String> {
        if dst.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(format!(
                "Destination path must not contain '..': {}",
                dst.display()
            ));
        }
        fs::create_dir_all(WINDOWS_TRUSTED_BIN_DIR)
            .map_err(|e| format!("Failed to create {WINDOWS_TRUSTED_BIN_DIR}: {e}"))?;
        let canonical_trusted = fs::canonicalize(WINDOWS_TRUSTED_BIN_DIR)
            .unwrap_or_else(|_| PathBuf::from(WINDOWS_TRUSTED_BIN_DIR));
        let target_parent = dst
            .parent()
            .ok_or_else(|| format!("Invalid destination path: {}", dst.display()))?;
        fs::create_dir_all(target_parent)
            .map_err(|e| format!("Failed to create {}: {e}", target_parent.display()))?;
        let canonical_parent = fs::canonicalize(target_parent)
            .map_err(|e| format!("Cannot canonicalize {}: {e}", target_parent.display()))?;
        if !canonical_parent.starts_with(&canonical_trusted) {
            return Err(format!(
                "Destination {} is outside trusted directory {}",
                dst.display(),
                WINDOWS_TRUSTED_BIN_DIR
            ));
        }
        copy_with_retry(src, dst)
    }
}

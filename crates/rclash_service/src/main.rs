use rclash_service::{
    default_trusted_binary_dirs, render_launchd_plist, render_systemd_unit, BinaryPolicy,
    OsCrashRecoveryHandler, ServiceDaemon, DEFAULT_UNIX_SOCKET, DEFAULT_WINDOWS_PIPE,
};
use std::path::PathBuf;
use std::sync::Arc;

fn default_runtime_root() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/Library/Application Support/Rclash/service/runtime")
    }
    #[cfg(target_os = "windows")]
    {
        PathBuf::from(r"C:\ProgramData\Rclash\runtime")
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        PathBuf::from("/var/lib/rclash/runtime")
    }
}

fn main() {
    let mut socket_path = PathBuf::from(DEFAULT_UNIX_SOCKET);
    let mut pipe_name = DEFAULT_WINDOWS_PIPE.to_string();
    let mut runtime_root = default_runtime_root();
    let mut trusted_dirs = default_trusted_binary_dirs();
    let mut print_unit = false;
    let mut unit_binary = None;
    let mut foreground = false;
    #[cfg(windows)]
    let mut install_service = false;
    #[cfg(windows)]
    let mut uninstall_service = false;
    #[cfg(windows)]
    let mut sync_core = false;
    #[cfg(windows)]
    let mut service_src: Option<PathBuf> = None;
    #[cfg(windows)]
    let mut core_src: Option<PathBuf> = None;
    #[cfg(windows)]
    let mut core_dst: Option<PathBuf> = None;
    #[cfg(windows)]
    let mut error_file: Option<PathBuf> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => {
                if let Some(v) = args.next() {
                    socket_path = PathBuf::from(v);
                }
            }
            "--pipe" => {
                if let Some(v) = args.next() {
                    pipe_name = v;
                }
            }
            "--runtime-root" => {
                if let Some(v) = args.next() {
                    runtime_root = PathBuf::from(v);
                }
            }
            "--trusted-dir" => {
                if let Some(v) = args.next() {
                    trusted_dirs.push(PathBuf::from(v));
                }
            }
            "--unit-binary" => {
                unit_binary = args.next().map(PathBuf::from);
            }
            "--print-install-unit" => {
                print_unit = true;
            }
            "--foreground" => {
                foreground = true;
            }
            #[cfg(windows)]
            "--install-service" => {
                install_service = true;
            }
            #[cfg(windows)]
            "--uninstall-service" => {
                uninstall_service = true;
            }
            #[cfg(windows)]
            "--sync-core" => {
                sync_core = true;
            }
            #[cfg(windows)]
            "--service-src" => {
                if let Some(v) = args.next() {
                    service_src = Some(PathBuf::from(v));
                }
            }
            #[cfg(windows)]
            "--core-src" => {
                if let Some(v) = args.next() {
                    core_src = Some(PathBuf::from(v));
                }
            }
            #[cfg(windows)]
            "--core-dst" => {
                if let Some(v) = args.next() {
                    core_dst = Some(PathBuf::from(v));
                }
            }
            #[cfg(windows)]
            "--error-file" => {
                if let Some(v) = args.next() {
                    error_file = Some(PathBuf::from(v));
                }
            }
            _ => {}
        }
    }

    #[cfg(windows)]
    if install_service || uninstall_service || sync_core {
        let res = if install_service {
            let svc_src = service_src
                .or_else(|| std::env::current_exe().ok())
                .ok_or_else(|| "Unable to locate rclash_service.exe".to_string());
            svc_src.and_then(|src| {
                rclash_service::install_windows_service(
                    &src,
                    core_src.as_deref(),
                    core_dst.as_deref(),
                )
            })
        } else if uninstall_service {
            rclash_service::uninstall_windows_service()
        } else {
            match (core_src.as_deref(), core_dst.as_deref()) {
                (Some(src), Some(dst)) => rclash_service::sync_windows_core_binary(src, dst),
                _ => Err("Missing --core-src or --core-dst for --sync-core".into()),
            }
        };
        if let Err(err) = res {
            if let Some(path) = error_file {
                let _ = std::fs::write(path, err.as_bytes());
            }
            eprintln!("rclash_service manage failed: {err}");
            std::process::exit(1);
        }
        return;
    }

    if print_unit {
        let exe =
            unit_binary.unwrap_or_else(|| std::env::current_exe().expect("service binary path"));
        if cfg!(target_os = "macos") {
            println!("{}", render_launchd_plist(&exe, &socket_path));
        } else {
            println!("{}", render_systemd_unit(&exe, &socket_path));
        }
        return;
    }

    let policy = BinaryPolicy {
        trusted_dirs,
        require_root_owner: true,
    };
    let daemon = Arc::new(ServiceDaemon::new(
        policy,
        runtime_root,
        Arc::new(OsCrashRecoveryHandler),
    ));

    #[cfg(unix)]
    {
        let _ = (&pipe_name, foreground);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("failed to build tokio runtime");
        if let Err(err) = rt.block_on(daemon.serve_unix(&socket_path)) {
            eprintln!("rclash_service failed: {err}");
            std::process::exit(1);
        }
    }

    #[cfg(windows)]
    {
        let _ = socket_path;
        if foreground {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("failed to build tokio runtime");
            let (_tx, rx) = tokio::sync::watch::channel(false);
            if let Err(err) = rt.block_on(daemon.serve_windows_pipe(&pipe_name, rx)) {
                eprintln!("rclash_service failed: {err}");
                std::process::exit(1);
            }
            return;
        }
        windows_scm::run(daemon, pipe_name);
    }
}

#[cfg(windows)]
mod windows_scm {
    use rclash_service::{ServiceDaemon, WINDOWS_SERVICE_NAME};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::{Arc, OnceLock};
    use tokio::sync::watch;
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_CALL_NOT_IMPLEMENTED, ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, NO_ERROR,
    };
    use windows_sys::Win32::System::Services::{
        RegisterServiceCtrlHandlerExW, SetServiceStatus, StartServiceCtrlDispatcherW,
        SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_CONTROL_INTERROGATE,
        SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_START_PENDING,
        SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_HANDLE, SERVICE_STOPPED,
        SERVICE_STOP_PENDING, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
    };

    struct WinServiceConfig {
        daemon: Arc<ServiceDaemon>,
        pipe_name: String,
    }

    static CONFIG: OnceLock<WinServiceConfig> = OnceLock::new();

    struct ControlContext {
        status_handle: SERVICE_STATUS_HANDLE,
        shutdown_tx: watch::Sender<bool>,
    }

    fn set_status(
        handle: SERVICE_STATUS_HANDLE,
        state: SERVICE_STATUS_CURRENT_STATE,
        controls: u32,
        exit_code: u32,
        wait_hint: u32,
    ) {
        if handle.is_null() {
            return;
        }
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: controls,
            dwWin32ExitCode: exit_code,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: 0,
            dwWaitHint: wait_hint,
        };
        unsafe {
            let _ = SetServiceStatus(handle, &status);
        }
    }

    unsafe extern "system" fn ctrl_handler(
        control: u32,
        _event_type: u32,
        _event_data: *mut core::ffi::c_void,
        context: *mut core::ffi::c_void,
    ) -> u32 {
        let ctx = unsafe { &*(context.cast::<ControlContext>()) };
        match control {
            SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
                set_status(ctx.status_handle, SERVICE_STOP_PENDING, 0, 0, 3000);
                let _ = ctx.shutdown_tx.send(true);
                // Hard watchdog: never stay stuck in SERVICE_STOP_PENDING or leave a zombie
                // process with no named pipe. Exit within 4s no matter what cleanup is doing.
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_secs(4));
                    std::process::exit(0);
                });
                NO_ERROR
            }
            SERVICE_CONTROL_INTERROGATE => NO_ERROR,
            _ => ERROR_CALL_NOT_IMPLEMENTED,
        }
    }

    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut windows_sys::core::PWSTR) {
        let Some(cfg) = CONFIG.get() else {
            return;
        };
        let svc_name: Vec<u16> = OsStr::new(WINDOWS_SERVICE_NAME)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let ctx = Box::new(ControlContext {
            status_handle: std::ptr::null_mut(),
            shutdown_tx,
        });
        let ctx_ptr = Box::into_raw(ctx);
        let status_handle = unsafe {
            RegisterServiceCtrlHandlerExW(svc_name.as_ptr(), Some(ctrl_handler), ctx_ptr.cast())
        };
        if status_handle.is_null() {
            unsafe {
                drop(Box::from_raw(ctx_ptr));
            }
            return;
        }
        unsafe {
            (*ctx_ptr).status_handle = status_handle;
        }

        set_status(status_handle, SERVICE_START_PENDING, 0, 0, 3000);
        let exit_code = match tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
        {
            Ok(rt) => {
                let ready_handle = status_handle as usize;
                let on_ready: Box<dyn FnOnce() + Send> = Box::new(move || {
                    set_status(
                        ready_handle as SERVICE_STATUS_HANDLE,
                        SERVICE_RUNNING,
                        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
                        0,
                        0,
                    );
                });
                match rt.block_on(cfg.daemon.clone().serve_windows_pipe_with_ready(
                    &cfg.pipe_name,
                    shutdown_rx,
                    Some(on_ready),
                )) {
                    Ok(()) => 0,
                    Err(err) => {
                        let msg = format!("rclash_service pipe loop failed: {err}");
                        eprintln!("{msg}");
                        log_service_fatal(&msg);
                        1
                    }
                }
            }
            Err(err) => {
                let msg = format!("rclash_service runtime init failed: {err}");
                eprintln!("{msg}");
                log_service_fatal(&msg);
                1
            }
        };

        set_status(status_handle, SERVICE_STOPPED, 0, exit_code, 0);
        unsafe {
            drop(Box::from_raw(ctx_ptr));
        }
    }

    fn log_service_fatal(message: &str) {
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(r"C:\ProgramData\Rclash\service.log")
        {
            let _ = writeln!(file, "{message}");
        }
    }

    pub fn run(daemon: Arc<ServiceDaemon>, pipe_name: String) {
        let _ = CONFIG.set(WinServiceConfig { daemon, pipe_name });
        let mut svc_name: Vec<u16> = OsStr::new(WINDOWS_SERVICE_NAME)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: svc_name.as_mut_ptr(),
                lpServiceProc: Some(service_main),
            },
            SERVICE_TABLE_ENTRYW::default(),
        ];
        if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_FAILED_SERVICE_CONTROLLER_CONNECT {
                eprintln!(
                    "rclash_service must be started by Windows SCM (or pass --foreground for debugging)"
                );
            } else {
                eprintln!("StartServiceCtrlDispatcherW failed with error {err}");
            }
            std::process::exit(1);
        }
    }
}

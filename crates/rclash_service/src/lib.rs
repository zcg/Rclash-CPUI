pub mod embedded;
pub mod installer;
pub mod ipc;
pub mod recovery;
pub mod security;

pub use embedded::{
    available_engines, launch, EmbeddedEngine, EmbeddedError, EmbeddedHandle, EmbeddedLaunch,
};
#[cfg(windows)]
pub use installer::windows_manage::{
    install_windows_service, sync_windows_core_binary, uninstall_windows_service,
};
pub use installer::{
    render_launchd_plist, render_systemd_unit, windows_sc_create_args, LINUX_SERVICE_NAME,
    MACOS_SERVICE_LABEL, WINDOWS_SERVICE_NAME,
};
pub use ipc::{
    read_frame, write_frame, ServiceDaemon, ServiceRequest, ServiceResponse, DEFAULT_UNIX_SOCKET,
    DEFAULT_WINDOWS_PIPE, IPC_PROTOCOL_VERSION, MAX_FRAME_BYTES,
};
pub use recovery::{
    windows_user_internet_settings_subkey, CrashRecoveryHandler, OsCrashRecoveryHandler,
    PeerIdentity,
};
pub use security::{
    default_trusted_binary_dirs, prepare_isolated_runtime_dir, sanitize_runtime_config,
    spawn_verified_core, BinaryPolicy, ServiceControllerOverride, VerifiedBinary,
};

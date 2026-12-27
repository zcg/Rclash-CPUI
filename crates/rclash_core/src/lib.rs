pub mod buffers;
pub mod capabilities;
pub mod config;
pub mod error;
pub mod formatting;
pub mod i18n;
pub mod layout;
pub mod models;
pub mod navigation;
pub mod process_guard;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub mod service_ipc;
pub mod theme;
pub mod traits;
pub mod url_encode;

pub use capabilities::BackendCapabilities;
pub use error::CoreError;

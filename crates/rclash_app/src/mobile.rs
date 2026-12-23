//! Android / iOS entry points shared with the desktop CPUI client.
//!
//! Packaging projects live in `packaging/mobile/android` (Gradle + cargo-ndk)
//! and `packaging/mobile/ios` (XcodeGen + static library). On mobile the app
//! talks to remote controllers or a native VPN host; managed core subprocesses,
//! tray, autostart and updater are desktop-only and hidden by `cfg`.

use crate::app::{RclashApp, APP_NAME};
use cpui::Options;
use rclash_core::config::{AppPaths, Preferences};
use std::path::PathBuf;

fn mobile_options() -> Options {
    Options::new(APP_NAME).icon(crate::app::app_icon(64))
}

fn mobile_app(root: PathBuf) -> RclashApp {
    let paths = AppPaths::portable(root);
    let prefs = Preferences::load_or_default(&paths.preferences_file());
    RclashApp::new(paths, prefs, (), false)
}

#[cfg(target_os = "android")]
fn data_root(android: &cpui::AndroidApp) -> PathBuf {
    std::env::var_os("RCLASH_CPUI_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| android.internal_data_path())
        .unwrap_or_else(|| std::env::temp_dir().join("rclash-cpui"))
}

#[cfg(target_os = "ios")]
fn data_root() -> PathBuf {
    std::env::var_os("RCLASH_CPUI_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_dir().map(|dir| dir.join("Rclash-CPUI")))
        .unwrap_or_else(|| std::env::temp_dir().join("rclash-cpui"))
}

/// Called by the Android activity once it exists (loaded from `librclash_app.so`).
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
fn android_main(android: cpui::AndroidApp) {
    let root = data_root(&android);
    if let Err(error) = cpui::run(android, mobile_options(), mobile_app(root)) {
        eprintln!("rclash-cpui: {error}");
    }
}

/// Called by `main` in `ios/main.c`; returns only if the app cannot start.
#[cfg(target_os = "ios")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "C" fn rclash_cpui_main() {
    if let Err(error) = cpui::run(mobile_options(), mobile_app(data_root())) {
        eprintln!("rclash-cpui: {error}");
    }
}

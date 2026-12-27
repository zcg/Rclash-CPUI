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
    let app = mobile_app(root.clone());
    crate::client::init_android_bridge(app.client.tx_sender(), app.client.waker_shared(), root);
    unsafe {
        let vm_ptr = android.vm_as_ptr() as *mut jni::sys::JavaVM;
        let act_ptr = android.activity_as_ptr() as jni::sys::jobject;
        if !vm_ptr.is_null() && !act_ptr.is_null() {
            let vm_holder = jni::JavaVM::from_raw(vm_ptr);
            if let Ok(vm_ref) = &vm_holder {
                if let Ok(mut env) = vm_ref.get_env() {
                    let activity = jni::objects::JObject::from_raw(act_ptr);
                    crate::android_vpn::configure_tsnet_lib_path(&mut env, &activity);
                    if let Err(err) =
                        crate::android_vpn::init_jni_store(&mut env, &activity, vm_ptr)
                    {
                        eprintln!("rclash-cpui JNI init failed: {err}");
                    }
                }
            }
            std::mem::forget(vm_holder);
        }
    }
    if let Err(error) = cpui::run(android, mobile_options(), app) {
        eprintln!("rclash-cpui: {error}");
    }
    // A second `android_main` call is not possible in this CPUI/winit version: both
    // `android-activity` and `cpui` store the Activity in one-shot `OnceLock`s. Exit the
    // process cleanly so Android's `onDestroy` (which waits for `android_main` to return)
    // cannot deadlock. The OS restarts the app on the next launcher tap.
    std::process::exit(0);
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

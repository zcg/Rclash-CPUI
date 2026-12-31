#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use cpui::Options;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use rclash_app::app::{RclashApp, APP_NAME};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use rclash_app::platform;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use rclash_core::config::{AppPaths, Preferences};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn main() -> Result<(), cpui::Error> {
    if std::env::args().any(|a| a == "--ui-preview") {
        return rclash_app::ui_preview::run_preview();
    }
    let paths = AppPaths::resolve();
    if std::env::args().any(|a| a == "--import-verge") {
        let Some(src) = rclash_backend::ClashVergeImporter::detect_source_dir() else {
            eprintln!("Clash Verge directory not found");
            std::process::exit(1);
        };
        let had_profiles = !rclash_backend::ProfileStore::new(paths.clone())
            .load_index()
            .profiles
            .is_empty();
        let report = match rclash_backend::ClashVergeImporter::import_from_dir(&src, &paths) {
            Ok(r) => r,
            Err(err) => {
                eprintln!("Import failed: {err}");
                std::process::exit(1);
            }
        };
        if report.imported_profiles.is_empty() {
            eprintln!(
                "No new profiles imported ({} skipped)",
                report.warnings.len()
            );
            return Ok(());
        }
        let mut prefs = Preferences::load_or_default(&paths.preferences_file());
        report.imported_settings.apply_to(&mut prefs, had_profiles);
        prefs.managed_mode_enabled = true;
        prefs.tun_enabled = true;
        prefs.sysproxy_enabled = true;
        if let Err(err) = prefs.save_atomic(&paths.preferences_file()) {
            eprintln!("Failed to save preferences: {err}");
            std::process::exit(1);
        }
        println!(
            "Imported {} profiles, {} overrides, {} GeoDB; active={:?}; mixed_port={}",
            report.imported_profiles.len(),
            report.imported_overrides.len(),
            report.imported_geodb.len(),
            report.active_profile_id,
            prefs.managed_mixed_port
        );
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--remove-autostart")
    {
        if let Err(err) = platform::set_launch_at_login(false) {
            eprintln!("{err}");
            std::process::exit(1);
        }
        return Ok(());
    }

    // Single instance through `cpui-desktop`; a second launch just focuses the first window.
    let instance = match cpui_desktop::SingleInstance::acquire("io.rclash.cpui.desktop") {
        Ok(cpui_desktop::Acquired::Held(instance)) => Some(instance),
        Ok(cpui_desktop::Acquired::Forwarded) => return Ok(()),
        Err(_) => None,
    };

    let (prefs, migrated) = Preferences::load_or_default_with_migrated(&paths.preferences_file());
    platform::sync_launch_at_login_if_enabled(prefs.launch_at_login);
    if migrated {
        let _ = prefs.save_atomic(&paths.preferences_file());
    }
    platform::install_screen_sleep_observer();

    let launched_via_autostart = std::env::args().any(|a| a == "--autostart");
    let silent_autostart = launched_via_autostart && prefs.silent_start;
    let (light, dark_theme) = rclash_app::theme::theme_pair(
        &prefs.palette,
        &prefs.custom_theme,
        prefs.ui_zoom,
        prefs.reduce_motion,
    );
    let options = Options::new(APP_NAME)
        .size(1240.0, 840.0)
        .min_size(960.0, 640.0)
        .zoom(prefs.ui_zoom)
        .icon(rclash_app::app::app_icon(64))
        .pause_loading_when_unfocused(true)
        .themes(light, dark_theme);

    let app = RclashApp::new(paths, prefs, instance, silent_autostart);
    cpui::run(options, app)
}

/// Android and iOS use the `cdylib` / `staticlib` entry points in `rclash_app::mobile`;
/// this stub only satisfies Cargo when a mobile target also builds the binary target.
#[cfg(any(target_os = "android", target_os = "ios"))]
fn main() {
    eprintln!("Rclash-CPUI mobile runs through librclash_app; see packaging/mobile/.");
}

//! Managed core lifecycle: profile → runtime config → supervised core process.
//!
//! On desktop this spawns the selected kernel binary (Mihomo / meow-rs / clash-rs /
//! Concord) as a managed child process. On mobile the kernel is hosted by the
//! native VPN process instead, so these helpers report `Unsupported`.

use rclash_core::config::{AppPaths, CoreEngine, Preferences, ProfileIndex};
use rclash_core::models::Profile;
use rclash_core::CoreError;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod desktop {
    use super::*;
    use rclash_backend::{
        core_supervisor::managed_controller_endpoint,
        core_supervisor::resolve_core_binary_for_engine, ConcordCliValidator, CoreBackend,
        CoreSupervisor, GeoDbManager, ManagedCoreBackend, ManagedCoreConfig, MihomoCliValidator,
        OverridePipeline, PipelineOutcome, ProfileStore, RuntimeInjection, SubprocessScriptEngine,
        YamlSyntaxValidator,
    };
    use rclash_core::models::OverrideKind;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    pub async fn prepare_outcome(
        paths: &AppPaths,
        index: &ProfileIndex,
        profile: &Profile,
        prefs: &Preferences,
        injection: &RuntimeInjection,
        core_binary: Option<&Path>,
    ) -> PipelineOutcome {
        let has_js = index
            .global_overrides
            .iter()
            .chain(profile.overrides.iter())
            .any(|o| o.enabled && o.kind == OverrideKind::JsScript);
        let engine = match SubprocessScriptEngine::from_discovered() {
            Ok(engine) => engine,
            Err(err) if has_js => {
                return PipelineOutcome {
                    success: false,
                    rolled_back_to_last_good: false,
                    error: Some(err.to_string()),
                    console_logs: Vec::new(),
                    base_yaml: String::new(),
                    runtime_yaml: None,
                };
            }
            Err(_) => SubprocessScriptEngine::new(std::path::PathBuf::new()),
        };
        let pipeline = OverridePipeline::new(ProfileStore::new(paths.clone()));
        if let Some(bin) = core_binary.filter(|p| p.is_file()) {
            if injection.engine == CoreEngine::Concord {
                let validator = ConcordCliValidator {
                    binary_path: bin.to_path_buf(),
                };
                pipeline
                    .prepare(index, profile, injection, &engine, &validator)
                    .await
            } else {
                let validator = MihomoCliValidator {
                    mihomo_bin: bin.to_path_buf(),
                };
                pipeline
                    .prepare(index, profile, injection, &engine, &validator)
                    .await
            }
        } else {
            pipeline
                .prepare(index, profile, injection, &engine, &YamlSyntaxValidator)
                .await
        }
    }

    pub fn runtime_injection(
        prefs: &Preferences,
        endpoint: &rclash_core::models::CoreEndpoint,
    ) -> RuntimeInjection {
        RuntimeInjection {
            engine: prefs.core_engine,
            mixed_port: prefs.managed_mixed_port,
            allow_lan: prefs.managed_allow_lan,
            ipv6: prefs.managed_ipv6,
            log_level: prefs.managed_log_level,
            routing_mode: Some(prefs.routing_mode),
            tun_enable: Some(false),
            ..Default::default()
        }
        .with_controller(Some(endpoint))
    }

    pub async fn preview(
        paths: &AppPaths,
        index: &ProfileIndex,
        profile: &Profile,
        prefs: &Preferences,
    ) -> PipelineOutcome {
        let endpoint = match managed_controller_endpoint(paths, prefs.core_engine) {
            Ok(endpoint) => endpoint,
            Err(err) => {
                return PipelineOutcome {
                    success: false,
                    rolled_back_to_last_good: false,
                    error: Some(err.to_string()),
                    console_logs: Vec::new(),
                    base_yaml: String::new(),
                    runtime_yaml: None,
                };
            }
        };
        let injection = runtime_injection(prefs, &endpoint);
        let binary = resolve_core_binary_for_engine(
            paths,
            prefs.core_engine,
            prefs.core_channel,
            prefs.custom_core_path.as_deref(),
        )
        .map(|resolved| resolved.path);
        prepare_outcome(paths, index, profile, prefs, &injection, binary.as_deref()).await
    }

    pub async fn start(
        paths: &AppPaths,
        index: &ProfileIndex,
        profile: &Profile,
        prefs: &Preferences,
    ) -> Result<Arc<ManagedCoreBackend>, CoreError> {
        // Prefer a validated candidate; fall back to a syntax-only validation if
        // the configured core binary is missing so the error explains itself.
        let binary = resolve_core_binary_for_engine(
            paths,
            prefs.core_engine,
            prefs.core_channel,
            prefs.custom_core_path.as_deref(),
        )
        .ok_or_else(|| {
            CoreError::NotFound(format!(
                "No {} binary found. Configure a path in Settings.",
                prefs.core_engine.display_name()
            ))
        })?;
        let endpoint = managed_controller_endpoint(paths, prefs.core_engine)?;
        let injection = runtime_injection(prefs, &endpoint);

        let _ = GeoDbManager::new(paths.clone()).initialize_from_bundled(None);
        let outcome = prepare_outcome(
            paths,
            index,
            profile,
            prefs,
            &injection,
            Some(binary.path.as_path()),
        )
        .await;
        if !outcome.success {
            return Err(CoreError::Validation(
                outcome
                    .error
                    .unwrap_or_else(|| "Runtime configuration rejected".into()),
            ));
        }
        let store = ProfileStore::new(paths.clone());
        let pipeline = OverridePipeline::new(store.clone());
        let update = pipeline.stage(&outcome)?;

        let config = ManagedCoreConfig {
            engine: prefs.core_engine,
            paths: paths.clone(),
            binary_path: binary.path,
            runtime_config_path: paths.runtime_config_file(),
            controller_endpoint: endpoint,
        };
        let result = async {
            let supervisor =
                CoreSupervisor::spawn_and_wait(config, Duration::from_secs(10)).await?;
            let managed = Arc::new(ManagedCoreBackend::from_supervisor(supervisor));
            if let Err(err) = managed.wait_for_mixed_port(prefs.managed_mixed_port).await {
                let _ = managed.stop_managed().await;
                return Err(err);
            }
            Ok::<_, CoreError>(managed)
        }
        .await;
        match result {
            Ok(managed) => {
                let _ = update.confirm();
                Ok(managed)
            }
            Err(err) => {
                let _ = update.rollback();
                Err(err)
            }
        }
    }

    pub async fn stop(managed: &Arc<ManagedCoreBackend>) {
        let _ = tokio::time::timeout(Duration::from_secs(6), managed.stop_managed()).await;
    }
}

#[derive(Debug, Clone, Default)]
pub struct SnapshotData {
    pub version: Option<rclash_core::models::CoreVersion>,
    pub config: Option<rclash_core::models::CoreConfig>,
    pub proxies: Option<rclash_core::models::ProxiesSnapshot>,
    pub providers: Vec<rclash_core::models::ProxyProvider>,
    pub rules: Option<rclash_state::diagnostics::RuleSnapshot>,
    pub rule_providers: Vec<rclash_core::models::RuleProvider>,
    pub error: Option<String>,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub use desktop::{prepare_outcome, preview, runtime_injection, start, stop};

#[cfg(any(target_os = "android", target_os = "ios"))]
pub async fn preview(
    _paths: &AppPaths,
    _index: &ProfileIndex,
    _profile: &Profile,
    _prefs: &Preferences,
) -> rclash_backend::PipelineOutcome {
    rclash_backend::PipelineOutcome {
        success: false,
        rolled_back_to_last_good: false,
        error: Some(
            "Pipeline preview requires the desktop script runner and kernel validators.".into(),
        ),
        console_logs: Vec::new(),
        base_yaml: String::new(),
        runtime_yaml: None,
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub async fn start(
    _paths: &AppPaths,
    _index: &ProfileIndex,
    _profile: &Profile,
    _prefs: &Preferences,
) -> Result<(), CoreError> {
    Err(CoreError::Unsupported(
        "Managed core subprocesses are unavailable on mobile; use a remote endpoint or the native VPN host."
            .into(),
    ))
}

pub async fn fetch_all(
    backend: std::sync::Arc<dyn rclash_core::traits::CoreBackend>,
) -> Result<SnapshotData, String> {
    use futures::future::join6;
    let (version, config, proxies, providers, rules, rule_providers) = join6(
        backend.get_version(),
        backend.get_configs(),
        backend.get_proxies(),
        backend.get_proxy_providers(),
        backend.get_rules(),
        backend.get_rule_providers(),
    )
    .await;
    Ok(SnapshotData {
        version: version.ok(),
        config: config.ok(),
        proxies: proxies.ok(),
        providers: providers.unwrap_or_default(),
        rules: rules.map(Into::into).ok(),
        rule_providers: rule_providers.unwrap_or_default(),
        error: [version.err(), config.err(), proxies.err()]
            .into_iter()
            .flatten()
            .next()
            .map(|e| e.to_string()),
    })
}

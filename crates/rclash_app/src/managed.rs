//! Managed core lifecycle: profile → runtime config → supervised core process.
//!
//! On desktop this spawns the selected kernel binary (Mihomo / meow-rs / clash-rs /
//! Concord) as a managed child process. On mobile the kernel is hosted by the
//! native VPN process instead, so these helpers report `Unsupported`.

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use rclash_core::config::CoreEngine;
use rclash_core::config::{AppPaths, Preferences, ProfileIndex};
use rclash_core::models::Profile;
use rclash_core::CoreError;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod desktop {
    use super::*;
    use rclash_backend::{
        core_supervisor::managed_controller_endpoint,
        core_supervisor::resolve_core_binary_for_engine, core_supervisor::sha256_file,
        tun_service::service_sync_core_slot_command, tun_service::trusted_core_slot,
        tun_service::DualTrackTunManager, tun_service::ServiceIpcClient, ConcordCliValidator,
        CoreSupervisor, GeoDbManager, ManagedCoreBackend, ManagedCoreConfig, MihomoCliValidator,
        MihomoClient, OverridePipeline, PipelineOutcome, ProfileStore, RuntimeInjection,
        SubprocessScriptEngine, YamlSyntaxValidator,
    };
    use rclash_core::models::{EndpointTransport, OverrideKind, TlsMode};
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    pub async fn prepare_outcome(
        paths: &AppPaths,
        index: &ProfileIndex,
        profile: &Profile,
        _prefs: &Preferences,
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
        let manual_iface = prefs
            .outbound_interface
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let interface_name = if prefs.tun_enabled {
            manual_iface.or_else(rclash_backend::best_egress_interface_name)
        } else {
            manual_iface
        };
        let injection = RuntimeInjection {
            engine: prefs.core_engine,
            mixed_port: prefs.managed_mixed_port,
            allow_lan: prefs.managed_allow_lan,
            ipv6: prefs.managed_ipv6,
            log_level: prefs.managed_log_level,
            routing_mode: Some(prefs.routing_mode),
            tun_enable: Some(prefs.tun_enabled),
            interface_name,
            tailscale: Some(prefs.tailscale.clone()),
            ..Default::default()
        };
        if prefs.tun_enabled {
            injection
        } else {
            injection.with_controller(Some(endpoint))
        }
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
        let mut injection = runtime_injection(prefs, &endpoint);
        if !effective_tun {
            injection.tun_enable = Some(false);
        }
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
        let mut effective_tun = prefs.tun_enabled;
        let use_elevated = if prefs.tun_enabled {
            let status = DualTrackTunManager::default()
                .detect_available_track()
                .await;
            if !status.service_reachable {
                if prefs.tailscale.enable && prefs.core_engine == CoreEngine::Concord {
                    // TUN service pipe unreachable: fall back to non-TUN managed core so Tailscale
                    // mesh (which works via proxy/rules regardless of TUN) can still start and log in.
                    effective_tun = false;
                } else {
                    return Err(CoreError::Privilege(status.guidance));
                }
            }
            if !effective_tun {
                false
            } else {
                if !status.supports_engine(prefs.core_engine) {
                    return Err(CoreError::Privilege(status.guidance));
                }
                true
            }
        } else {
            false
        };
        let launch_path = if use_elevated {
            resolve_trusted_core(prefs.core_engine, &binary.path).await?
        } else {
            binary.path.clone()
        };
        let injection = runtime_injection(prefs, &endpoint);
        let _ = GeoDbManager::new(paths.clone()).initialize_from_bundled(None);
        let outcome = prepare_outcome(
            paths,
            index,
            profile,
            prefs,
            &injection,
            Some(launch_path.as_path()),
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
        let pipeline = OverridePipeline::new(store);
        let update = pipeline.stage(&outcome)?;
        let result = async {
            let managed = if use_elevated {
                start_elevated_backend(paths, prefs.core_engine, &launch_path, update.yaml())
                    .await?
            } else {
                let config = ManagedCoreConfig {
                    engine: prefs.core_engine,
                    paths: paths.clone(),
                    binary_path: launch_path,
                    runtime_config_path: paths.runtime_config_file(),
                    controller_endpoint: endpoint,
                };
                let supervisor =
                    CoreSupervisor::spawn_and_wait(config, Duration::from_secs(10)).await?;
                Arc::new(ManagedCoreBackend::from_supervisor(supervisor))
            };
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

    async fn resolve_trusted_core(
        engine: CoreEngine,
        binary: &Path,
    ) -> Result<std::path::PathBuf, CoreError> {
        let expected = sha256_file(binary)?;
        for alternate in [false, true] {
            let path = trusted_core_slot(engine, alternate);
            if sha256_file(&path).is_ok_and(|sha| sha == expected) {
                return Ok(path);
            }
        }
        let trusted = trusted_core_slot(engine, false);
        let command = service_sync_core_slot_command(engine, binary, false);
        let sync_res =
            tokio::task::spawn_blocking(move || crate::platform::run_elevated_command(&command))
                .await
                .map_err(|err| CoreError::Privilege(err.to_string()))?;
        if sync_res.is_err() || !sha256_file(&trusted).is_ok_and(|sha| sha == expected) {
            return Err(CoreError::Privilege(format!(
                "Administrator authorization cancelled or failed while syncing {} to the trusted service directory.",
                engine.display_name()
            )));
        }
        Ok(trusted)
    }

    async fn start_elevated_backend(
        paths: &AppPaths,
        engine: CoreEngine,
        binary_path: &Path,
        runtime_yaml: &str,
    ) -> Result<Arc<ManagedCoreBackend>, CoreError> {
        if engine == CoreEngine::Concord {
            if let Ok(managed) =
                start_elevated_concord_ipc(paths, binary_path, runtime_yaml).await
            {
                return Ok(managed);
            }
        }
        let mut ipc = ServiceIpcClient::connect_default().await?;
        let expected_sha = Some(sha256_file(binary_path)?);
        let geodb_sources: Vec<(String, std::path::PathBuf)> = GeoDbManager::new(paths.clone())
            .statuses()
            .into_iter()
            .filter(|s| s.exists)
            .map(|s| {
                let name = if engine == CoreEngine::Concord && s.name == "geosite.dat" {
                    "GeoSite.dat".into()
                } else {
                    s.name
                };
                (name, s.path)
            })
            .collect();
        let started = ipc
            .start_core(
                binary_path.to_path_buf(),
                expected_sha,
                runtime_yaml.to_owned(),
                geodb_sources,
                None,
                None,
                None,
                concord_tsnet_lib_next_to(binary_path),
            )
            .await?;
        let ctrl_addr = started.controller_addr.ok_or_else(|| {
            CoreError::Privilege("rclash_service did not return controller_addr".into())
        })?;
        let ep = rclash_core::models::CoreEndpoint {
            id: "managed-service".into(),
            name: "Rclash Managed Core (TUN)".into(),
            transport: EndpointTransport::Http {
                base_url: format!("http://{ctrl_addr}"),
                tls_mode: TlsMode::SystemRoots,
            },
            secret: started.controller_secret,
            is_auto_discovered: false,
            is_verge_managed: false,
            allow_runtime_config_patch: Some(true),
        };
        let client = Arc::new(MihomoClient::new(ep)?);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if client.get_version().await.is_ok() {
                break;
            }
            if let Ok(status) = ipc.status_detail().await {
                if !status.running || status.pid.is_some_and(|pid| pid != started.pid) {
                    let detail = status.last_exit_error.unwrap_or_else(|| {
                        format!(
                            "elevated {} exited before controller readiness",
                            engine.display_name()
                        )
                    });
                    return Err(CoreError::Transport(detail));
                }
            }
            if std::time::Instant::now() >= deadline {
                let _ = ipc.stop_core().await;
                return Err(CoreError::Transport(format!(
                    "timed out waiting for elevated {} controller readiness",
                    engine.display_name()
                )));
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        Ok(Arc::new(
            ManagedCoreBackend::from_service_elevated(
                client,
                ipc,
                binary_path.to_path_buf(),
                started.pid,
                started.isolated_runtime_dir,
            )
            .with_concord_ipc(None, Some(paths.runtime_config_file())),
        ))
    }

    fn concord_tsnet_lib_next_to(binary: &Path) -> Option<std::path::PathBuf> {
        let p = binary.parent()?.join("concord_tsnet.dll");
        if p.is_file() {
            return Some(p);
        }
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("sidecar").join("concord_tsnet.dll")))
            .filter(|p| p.is_file())
    }

    async fn finish_elevated_http(
        ep: rclash_core::models::CoreEndpoint,
        mut ipc: rclash_backend::tun_service::ServiceIpcClient,
        paths: &AppPaths,
        binary_path: &Path,
        started: rclash_backend::tun_service::ServiceStartedSession,
    ) -> Result<Arc<ManagedCoreBackend>, CoreError> {
        let addr = started.controller_addr.clone().unwrap_or_else(|| match &ep.transport {
            EndpointTransport::Http { base_url, .. } => base_url.trim_start_matches("http://").to_owned(),
            _ => "127.0.0.1:9090".into(),
        });
        let mut ep2 = ep.clone();
        ep2.transport = EndpointTransport::Http { base_url: format!("http://{addr}"), tls_mode: TlsMode::SystemRoots };
        if started.controller_secret.is_some() { ep2.secret = started.controller_secret.clone(); }
        let client = Arc::new(MihomoClient::new(ep2)?);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if client.get_version().await.is_ok() { break; }
            if let Ok(st) = ipc.status_detail().await {
                if !st.running {
                    let err = st.last_exit_error.unwrap_or_else(|| "core exited before controller ready".into());
                    return Err(CoreError::Transport(err));
                }
            }
            if std::time::Instant::now() >= deadline {
                let _ = ipc.stop_core().await;
                return Err(CoreError::Transport("timed out waiting for elevated Concord controller readiness".into()));
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        Ok(Arc::new(
            ManagedCoreBackend::from_service_elevated(
                client,
                ipc,
                binary_path.to_path_buf(),
                started.pid,
                started.isolated_runtime_dir,
            )
            .with_concord_ipc(None, Some(paths.runtime_config_file())),
        ))
    }

    async fn start_elevated_concord_ipc(
        paths: &AppPaths,
        binary_path: &Path,
        runtime_yaml: &str,
    ) -> Result<Arc<ManagedCoreBackend>, CoreError> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| CoreError::Transport(e.to_string()))?;
        let port = listener.local_addr().map_err(|e| CoreError::Transport(e.to_string()))?.port();
        let token = rclash_backend::concord_ipc::generate_token();
        let mut svc = rclash_backend::tun_service::ServiceIpcClient::connect_default().await?;
        let geodb_sources: Vec<(String, std::path::PathBuf)> = GeoDbManager::new(paths.clone())
            .statuses().into_iter().filter(|s| s.exists).map(|s| {
                let name = if s.name == "geosite.dat" { "GeoSite.dat".into() } else { s.name };
                (name, s.path)
            }).collect();
        let ts_lib = concord_tsnet_lib_next_to(binary_path);
        let started = svc.start_core(
            binary_path.to_path_buf(),
            Some(sha256_file(binary_path)?),
            runtime_yaml.to_owned(),
            geodb_sources,
            None,
            None,
            Some(rclash_core::service_ipc::ConcordIpcLaunch { listen_port: port, token: token.clone() }),
            ts_lib,
        ).await?;
        let ctrl_addr = started.controller_addr.clone().ok_or_else(|| {
            CoreError::Privilege("rclash_service did not return controller_addr".into())
        })?;
        let ctrl_secret = started.controller_secret.clone().unwrap_or_default();
        let make_ep = |addr: &str| rclash_core::models::CoreEndpoint {
            id: "managed-service".into(),
            name: "Rclash Managed Core (TUN)".into(),
            transport: EndpointTransport::Http {
                base_url: format!("http://{addr}"),
                tls_mode: TlsMode::SystemRoots,
            },
            secret: Some(ctrl_secret.clone()),
            is_auto_discovered: false,
            is_verge_managed: false,
            allow_runtime_config_patch: Some(true),
        };
        let stream = match rclash_backend::concord_ipc::accept_and_handshake(&listener, &token).await {
            Ok(s) => s,
            Err(_) => {
                let ep = make_ep(&ctrl_addr);
                return finish_elevated_http(ep, svc, paths, binary_path, started).await;
            }
        };
        let ipc = rclash_backend::concord_ipc::ConcordIpcClient::connect(stream);
        let home = started.isolated_runtime_dir.to_string_lossy().to_string();
        ipc.call("core.init", serde_json::json!({"home": home}))
            .await.map_err(CoreError::Transport)?;
        let apply_file = started.isolated_runtime_dir.join("applied_profile.yaml");
        rclash_backend::concord_ipc::apply_yaml_with_ctrl(&ipc, &apply_file, runtime_yaml, &ctrl_addr, &ctrl_secret)
            .await.map_err(|e| e)?;
        ipc.call("engine.start", serde_json::json!({}))
            .await.map_err(CoreError::Transport)?;
        let client = Arc::new(MihomoClient::new(make_ep(&ctrl_addr))?);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if client.get_version().await.is_ok() { break; }
            if std::time::Instant::now() >= deadline {
                let _ = svc.stop_core().await;
                return Err(CoreError::Transport("timed out waiting for elevated Concord controller readiness".into()));
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        let managed = ManagedCoreBackend::from_service_elevated(
            client, svc, binary_path.to_path_buf(), started.pid, started.isolated_runtime_dir,
        ).with_concord_ipc(Some(ipc), Some(paths.runtime_config_file()));
        Ok(Arc::new(managed))
    }

    pub async fn stop(managed: &Arc<ManagedCoreBackend>) {
        let _ = tokio::time::timeout(Duration::from_secs(6), managed.stop_managed()).await;
    }
}

#[derive(Default)]
pub struct SnapshotData {
    pub version: Option<rclash_core::models::CoreVersion>,
    pub config: Option<rclash_core::models::CoreConfig>,
    pub proxies: Option<rclash_core::models::ProxiesSnapshot>,
    pub providers: Vec<rclash_core::models::ProxyProvider>,
    pub rules: Option<rclash_state::RuleSnapshot>,
    pub rule_providers: Vec<rclash_core::models::RuleProvider>,
    pub error: Option<String>,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub use desktop::{prepare_outcome, preview, runtime_injection, start, stop};

#[cfg(target_os = "android")]
pub async fn preview(
    paths: &AppPaths,
    _index: &ProfileIndex,
    profile: &Profile,
    _prefs: &Preferences,
) -> rclash_backend::PipelineOutcome {
    let store = rclash_backend::ProfileStore::new(paths.clone());
    match store.read_profile_yaml(profile) {
        Ok(yaml) => crate::android_vpn::preview_yaml(&yaml),
        Err(err) => rclash_backend::PipelineOutcome {
            success: false,
            rolled_back_to_last_good: false,
            error: Some(err.to_string()),
            console_logs: Vec::new(),
            base_yaml: String::new(),
            runtime_yaml: None,
        },
    }
}

#[cfg(target_os = "ios")]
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

pub async fn fetch_core(
    backend: std::sync::Arc<dyn rclash_core::traits::CoreBackend>,
) -> Result<SnapshotData, String> {
    let (version, config, proxies, providers) = futures::join!(
        backend.get_version(),
        backend.get_configs(),
        backend.get_proxies(),
        backend.get_proxy_providers(),
    );
    let error = [
        version.as_ref().err(),
        config.as_ref().err(),
        proxies.as_ref().err(),
    ]
    .into_iter()
    .flatten()
    .next()
    .map(|e| e.to_string());
    Ok(SnapshotData {
        version: version.ok(),
        config: config.ok(),
        proxies: proxies.ok(),
        providers: providers.unwrap_or_default(),
        rules: None,
        rule_providers: Vec::new(),
        error,
    })
}

pub async fn fetch_all(
    backend: std::sync::Arc<dyn rclash_core::traits::CoreBackend>,
) -> Result<SnapshotData, String> {
    let (version, config, proxies, providers, rules, rule_providers) = futures::join!(
        backend.get_version(),
        backend.get_configs(),
        backend.get_proxies(),
        backend.get_proxy_providers(),
        backend.get_rules(),
        backend.get_rule_providers(),
    );
    let error = [
        version.as_ref().err(),
        config.as_ref().err(),
        proxies.as_ref().err(),
    ]
    .into_iter()
    .flatten()
    .next()
    .map(|e| e.to_string());
    Ok(SnapshotData {
        version: version.ok(),
        config: config.ok(),
        proxies: proxies.ok(),
        providers: providers.unwrap_or_default(),
        rules: rules.map(Into::into).ok(),
        rule_providers: rule_providers.unwrap_or_default(),
        error,
    })
}

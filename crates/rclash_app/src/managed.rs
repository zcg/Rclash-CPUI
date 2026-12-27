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
            find_process_mode: Some(prefs.find_process_mode.clone()),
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
        if !prefs.tun_enabled {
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

    /// FlClash `registerHelperService` mechanism (lib/core/desktop/privilege.dart):
    /// Before starting an elevated core, verify the installed service binary is byte-for-byte
    /// identical to the bundled one and speaks the current protocol. If not, elevate ONCE to
    /// install/upgrade the service, then poll `service_readiness` until ready BEFORE spawning.
    /// Never starts a core against an outdated service and never retries after a failure.
    async fn ensure_service_ready_preflight() -> Result<(), CoreError> {
        if rclash_backend::service_readiness().await == rclash_backend::ServiceReadiness::Ready {
            return Ok(());
        }
        let service_bin = rclash_backend::packaged_service_binary_path().ok_or_else(|| {
            CoreError::Privilege("rclash_service binary not found beside the application".into())
        })?;
        let args = vec![
            service_bin.display().to_string(),
            "--install-service".into(),
        ];
        tokio::task::spawn_blocking(move || crate::platform::run_elevated_command(&args))
            .await
            .map_err(|e| CoreError::Privilege(e.to_string()))?
            .map_err(CoreError::Privilege)?;

        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            if rclash_backend::service_readiness().await
                == rclash_backend::ServiceReadiness::Ready
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Err(CoreError::Privilege(
            "TUN 系统服务更新后未在限定时间内就绪，请重试".into(),
        ))
    }

    pub async fn start(
        paths: &AppPaths,
        index: &ProfileIndex,
        profile: &Profile,
        prefs: &Preferences,
    ) -> Result<(Arc<ManagedCoreBackend>, u16), CoreError> {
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
        let mut effective_prefs = prefs.clone();
        let configured_port = prefs.managed_mixed_port.max(1024);
        let lan = prefs.managed_allow_lan;
        if !rclash_backend::core_supervisor::is_port_available(configured_port, lan, true) {
            if !prefs.port_fallback {
                return Err(CoreError::Transport(format!(
                    "混合端口 {configured_port} 已被其他程序占用。可在设置中修改端口，或开启「混合端口被占用时自动顺延」。"
                )));
            }
            let mut picked = None;
            for cand in configured_port.saturating_add(1)..=configured_port.saturating_add(50).min(65535) {
                if rclash_backend::core_supervisor::is_port_available(cand, lan, true) {
                    picked = Some(cand);
                    break;
                }
            }
            let Some(port) = picked else {
                return Err(CoreError::Transport(format!(
                    "端口 {configured_port} 被占用，且附近没有可用的空闲端口"
                )));
            };
            effective_prefs.managed_mixed_port = port;
        }
        let chosen_port = effective_prefs.managed_mixed_port;
        let endpoint = managed_controller_endpoint(paths, effective_prefs.core_engine)?;
        let use_elevated = if prefs.tun_enabled {
            // FlClash preflight BEFORE any core launch: ensure the service exists and is the
            // current version. An outdated, unreachable, or half-dead service is upgraded via one
            // UAC prompt right here, BEFORE we ever try to start a core through it.
            ensure_service_ready_preflight().await?;
            let status = DualTrackTunManager::default()
                .detect_available_track()
                .await;
            if !status.service_reachable {
                return Err(CoreError::Privilege(status.guidance));
            }
            true
        } else {
            false
        };
        let launch_path = binary.path.clone();
        let injection = runtime_injection(&effective_prefs, &endpoint);
        let _ = GeoDbManager::new(paths.clone()).initialize_from_bundled(None);
        let outcome = prepare_outcome(
            paths,
            index,
            profile,
            &effective_prefs,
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
                start_elevated_backend(paths, effective_prefs.core_engine, &launch_path, update.yaml())
                    .await?
            } else {
                let config = ManagedCoreConfig {
                    engine: effective_prefs.core_engine,
                    paths: paths.clone(),
                    binary_path: launch_path,
                    runtime_config_path: paths.runtime_config_file(),
                    controller_endpoint: endpoint,
                };
                let supervisor =
                    CoreSupervisor::spawn_and_wait(config, Duration::from_secs(10)).await?;
                Arc::new(ManagedCoreBackend::from_supervisor(supervisor))
            };
            if let Err(err) = managed.wait_for_mixed_port(chosen_port).await {
                let _ = managed.stop_managed().await;
                return Err(err);
            }
            Ok::<_, CoreError>(managed)
        }
        .await;
        match result {
            Ok(managed) => {
                let _ = update.confirm();
                Ok((managed, chosen_port))
            }
            Err(err) => {
                let _ = update.rollback();
                Err(err)
            }
        }
    }

    async fn start_elevated_backend(
        paths: &AppPaths,
        engine: CoreEngine,
        binary_path: &Path,
        runtime_yaml: &str,
    ) -> Result<Arc<ManagedCoreBackend>, CoreError> {
        if engine == CoreEngine::Concord {
            // Mechanism rule: Concord runs ONLY in native embedded IPC mode via the service.
            // Never fall back to `concord run` HTTP mode — any failure here is surfaced directly.
            return start_elevated_concord_ipc(paths, binary_path, runtime_yaml).await;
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
                Some(engine),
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
            Some(rclash_core::config::CoreEngine::Concord),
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
            Err(e) => {
                let _ = svc.stop_core().await;
                return Err(CoreError::Transport(format!(
                    "elevated Concord did not establish native IPC session: {e}"
                )));
            }
        };
        let ipc = rclash_backend::concord_ipc::ConcordIpcClient::connect(stream);
        // home MUST be App-writable so config.apply (Whole.path inside home) can write profile files
        // without touching the SYSTEM-private service isolated directory.
        let home_dir = paths.runtime_dir();
        std::fs::create_dir_all(&home_dir).ok();
        let home = home_dir.to_string_lossy().to_string();
        let init_res: Result<(), CoreError> = async {
            tokio::time::timeout(Duration::from_secs(5), ipc.hello())
                .await
                .map_err(|_| CoreError::Transport("concord core.hello timed out".into()))?
                .map_err(CoreError::Transport)?;
            ipc.call("core.init", serde_json::json!({"home": home}))
                .await.map_err(CoreError::Transport)?;
            let apply_file = home_dir.join("applied_profile.yaml");
            rclash_backend::concord_ipc::apply_yaml_with_ctrl(&ipc, &apply_file, runtime_yaml, &ctrl_addr, &ctrl_secret).await
        }.await;
        if let Err(e) = init_res {
            let _ = svc.stop_core().await;
            return Err(e);
        }
        if let Err(e) = ipc.call("engine.start", serde_json::json!({})).await {
            let _ = svc.stop_core().await;
            return Err(CoreError::Transport(e));
        }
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
) -> Result<(Arc<ManagedCoreBackend>, u16), CoreError> {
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

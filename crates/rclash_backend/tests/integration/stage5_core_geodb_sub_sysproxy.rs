use bytes::Bytes;
use flate2::write::GzEncoder;
use flate2::Compression;
use futures::StreamExt;
use http_body_util::{BodyExt, Full};
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use rclash_backend::{
    detect_collisions, install_core_binary, is_path_on_nosuid_mount, linux_setcap_command,
    managed_controller_endpoint, parse_macos_tun_collision_from_netstat, resolve_core_binary,
    resolve_core_binary_with_context, select_release_asset, sha256_file,
    shell_proxy_export_snippet, verify_and_extract_archive, verify_sha256_file, CollisionKind,
    ConcordCliValidator, CoreBinarySource, CoreSupervisor, CrashSafeSystemProxy, FetchRoute,
    GeoDbManager, ManagedCoreBackend, ManagedCoreConfig, MihomoClient, NicProxySnapshot,
    OverridePipeline, ProfileStore, RuntimeInjection, SubprocessScriptEngine, SubscriptionFetcher,
    SystemProxyDriver,
};
use rclash_core::config::{AppPaths, CoreChannel, CoreEngine, ProfileIndex, SubscriptionProxyMode};
use rclash_core::models::{CoreEndpoint, EndpointTransport, TlsMode};
use rclash_core::traits::CoreBackend;
use rclash_core::CoreError;
use ring::digest;
use std::fs;
use std::io::Write;
use std::net::TcpListener as StdTcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::test]
#[ignore = "requires RCLASH_CONCORD_TEST_BIN pointing to a release build"]
async fn concord_managed_proxy_auth_selection_and_reload() {
    let binary_path = PathBuf::from(std::env::var_os("RCLASH_CONCORD_TEST_BIN").unwrap());
    let home = tempfile::tempdir().unwrap();
    let root = home.path().canonicalize().unwrap();
    let paths = AppPaths {
        config_dir: root.clone(),
        data_dir: root,
    };
    let store = ProfileStore::new(paths.clone());
    store.ensure_layout().unwrap();
    let mut index = ProfileIndex::default();
    let profile = store.create_local_profile(
        &mut index,
        "Concord",
        "mode: rule\nproxy-groups:\n  - {name: Switch, type: select, proxies: [DIRECT, REJECT]}\nrules: ['MATCH,Switch']\n",
    ).unwrap();
    let mixed_listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let mixed_addr = mixed_listener.local_addr().unwrap();
    let compat = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let compat_port = compat.local_addr().unwrap().port();
    store.add_global_override(
        &mut index,
        "Legacy mixed port",
        rclash_core::models::OverrideKind::YamlMerge,
        &format!("append-listeners:\n  - {{name: legacy, type: mixed, listen: 127.0.0.1, port: {compat_port}, udp: true}}\n"),
    ).unwrap();
    let endpoint = managed_controller_endpoint(&paths, CoreEngine::Concord).unwrap();
    let injection = RuntimeInjection {
        engine: CoreEngine::Concord,
        mixed_port: mixed_addr.port(),
        tun_enable: Some(false),
        ..Default::default()
    }
    .with_controller(Some(&endpoint));
    let pipeline = OverridePipeline::new(store.clone());
    let engine = SubprocessScriptEngine::new(PathBuf::new());
    let validator = ConcordCliValidator {
        binary_path: binary_path.clone(),
    };
    let outcome = pipeline
        .apply_and_commit(&index, &profile, &injection, &engine, &validator)
        .await;
    assert!(outcome.success, "{:?}", outcome.error);
    drop(mixed_listener);
    drop(compat);

    let runtime_config_path = paths.runtime_config_file();
    let supervisor = CoreSupervisor::spawn_and_wait(
        ManagedCoreConfig {
            engine: CoreEngine::Concord,
            paths,
            binary_path,
            runtime_config_path: runtime_config_path.clone(),
            controller_endpoint: endpoint.clone(),
        },
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    let managed = ManagedCoreBackend::from_supervisor(supervisor);
    managed
        .wait_for_mixed_port(mixed_addr.port())
        .await
        .unwrap();
    let unauthenticated = MihomoClient::new(CoreEndpoint {
        secret: None,
        ..endpoint
    })
    .unwrap();
    assert!(matches!(
        unauthenticated.get_version().await,
        Err(CoreError::Unauthorized)
    ));
    assert_eq!(
        managed.get_configs().await.unwrap().mixed_port,
        mixed_addr.port()
    );
    managed
        .select_proxy("Switch".into(), "REJECT".into())
        .await
        .unwrap();
    assert!(managed
        .get_proxies()
        .await
        .unwrap()
        .groups
        .iter()
        .any(|g| g.name == "Switch" && g.now == "REJECT"));

    store
        .write_profile_yaml(&profile, "mode: rule\nrules: ['MATCH,DIRECT']\n")
        .unwrap();
    let outcome = pipeline
        .apply_and_commit(&index, &profile, &injection, &engine, &validator)
        .await;
    assert!(outcome.success, "{:?}", outcome.error);
    managed
        .reload_runtime_config(&runtime_config_path)
        .await
        .unwrap();
    assert_eq!(managed.get_rules().await.unwrap()[0].proxy, "DIRECT");
    managed
        .wait_for_mixed_port(mixed_addr.port())
        .await
        .unwrap();
    let mut socks = tokio::net::TcpStream::connect(("127.0.0.1", compat_port))
        .await
        .unwrap();
    socks.write_all(&[5, 1, 0]).await.unwrap();
    let mut reply = [0; 2];
    tokio::time::timeout(Duration::from_secs(2), socks.read_exact(&mut reply))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply, [5, 0]);
    let mut samples = managed.subscribe_traffic();
    assert!(tokio::time::timeout(Duration::from_secs(4), samples.next())
        .await
        .unwrap()
        .unwrap()
        .is_ok());

    let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin_addr = origin.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, _) = origin.accept().await.unwrap();
        let service = service_fn(|_| async {
            Ok::<_, std::convert::Infallible>(Response::new(Full::new(Bytes::from_static(
                b"concord-proxy-ok",
            ))))
        });
        hyper::server::conn::http1::Builder::new()
            .serve_connection(TokioIo::new(stream), service)
            .await
            .unwrap();
    });
    let mut proxy = tokio::net::TcpStream::connect(mixed_addr).await.unwrap();
    let request = format!(
        "GET http://{origin_addr}/ HTTP/1.1\r\nHost: {origin_addr}\r\nConnection: close\r\n\r\n"
    );
    proxy.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), proxy.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert!(response.ends_with(b"concord-proxy-ok"));
    managed.stop_managed().await.unwrap();
}

#[derive(Default)]
struct MockProxyState {
    nics: Vec<NicProxySnapshot>,
    apply_calls: usize,
    restore_calls: usize,
}

struct MockSystemProxyDriver {
    state: Arc<Mutex<MockProxyState>>,
}

impl MockSystemProxyDriver {
    fn new(initial_nics: Vec<NicProxySnapshot>) -> Self {
        Self {
            state: Arc::new(Mutex::new(MockProxyState {
                nics: initial_nics,
                apply_calls: 0,
                restore_calls: 0,
            })),
        }
    }
}

impl SystemProxyDriver for MockSystemProxyDriver {
    fn capture_snapshot(&self) -> Result<Vec<NicProxySnapshot>, CoreError> {
        Ok(self.state.lock().unwrap().nics.clone())
    }

    fn apply_proxy(&self, host: &str, port: u16, bypass: &[String]) -> Result<(), CoreError> {
        let mut st = self.state.lock().unwrap();
        st.apply_calls += 1;
        for nic in &mut st.nics {
            nic.http_enabled = true;
            nic.http_server = host.to_string();
            nic.http_port = port;
            nic.https_enabled = true;
            nic.https_server = host.to_string();
            nic.https_port = port;
            nic.socks_enabled = true;
            nic.socks_server = host.to_string();
            nic.socks_port = port;
            nic.bypass_domains = bypass.to_vec();
        }
        Ok(())
    }

    fn restore_snapshot(&self, snapshot: &[NicProxySnapshot]) -> Result<(), CoreError> {
        let mut st = self.state.lock().unwrap();
        st.restore_calls += 1;
        st.nics = snapshot.to_vec();
        Ok(())
    }

    fn is_enabled(&self) -> Result<bool, CoreError> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .nics
            .iter()
            .any(|n| n.http_enabled))
    }
}

#[test]
fn collision_detector_flags_busy_port_and_verge_socket() {
    let occupied = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let busy_port = occupied.local_addr().unwrap().port();

    #[cfg(unix)]
    let (sock_dir, sock_path, _listener) = {
        let dir = tempfile::tempdir().unwrap();
        let sp = dir.path().join("verge-mihomo.sock");
        let l = std::os::unix::net::UnixListener::bind(&sp).unwrap();
        (dir, sp, l)
    };

    #[cfg(unix)]
    let report = detect_collisions(busy_port, false, false, Some(&sock_path));
    #[cfg(not(unix))]
    let report = detect_collisions(busy_port, false, false, None);

    assert!(report.has_collisions());
    assert!(report
        .collisions
        .iter()
        .any(|c| matches!(c, CollisionKind::PortInUse { port, suggested_port } if *port == busy_port && *suggested_port != busy_port)));
    #[cfg(unix)]
    assert!(report
        .collisions
        .iter()
        .any(|c| matches!(c, CollisionKind::ClashVergeRunning { .. })));
    #[cfg(unix)]
    drop(sock_dir);
}

#[cfg(target_os = "macos")]
#[test]
fn collision_detector_tracks_macos_listeners_through_time_wait() {
    use std::io::{ErrorKind, Read};
    use std::net::{Shutdown, TcpStream};
    use tokio::net::TcpSocket;

    let listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut client = TcpStream::connect(addr).unwrap();
    let (mut peer, _) = listener.accept().unwrap();
    let socket_dir = tempfile::tempdir().unwrap();
    let verge_socket = socket_dir.path().join("verge-mihomo.sock");

    for allow_lan in [false, true] {
        let report = detect_collisions(addr.port(), allow_lan, false, Some(&verge_socket));
        assert!(report.has_collisions(), "allow_lan={allow_lan}: {report:?}");
    }

    peer.shutdown(Shutdown::Write).unwrap();
    assert_eq!(client.read(&mut [0]).unwrap(), 0);
    drop(client);
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    drop(peer);
    drop(listener);

    let probe = TcpSocket::new_v4().unwrap();
    assert_eq!(probe.bind(addr).unwrap_err().kind(), ErrorKind::AddrInUse);
    for allow_lan in [false, true] {
        let report = detect_collisions(addr.port(), allow_lan, false, Some(&verge_socket));
        assert!(
            !report.has_collisions(),
            "allow_lan={allow_lan}: {report:?}"
        );
    }
}

#[test]
fn core_binary_install_resolution_and_sha256_verification() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: dir.path().join("cfg"),
        data_dir: dir.path().join("data"),
    };
    let payload = b"#!/bin/sh\necho mihomo-mock\n";
    let expected_hash = hex::encode(digest::digest(&digest::SHA256, payload).as_ref());

    let installed =
        install_core_binary(&paths, CoreChannel::Stable, payload, Some(&expected_hash)).unwrap();
    assert_eq!(sha256_file(&installed).unwrap(), expected_hash);
    verify_sha256_file(&installed, &expected_hash).unwrap();
    assert!(verify_sha256_file(&installed, "0000").is_err());

    let resolved = resolve_core_binary(&paths, CoreChannel::Stable, None).unwrap();
    assert_eq!(resolved.path, installed);

    let custom_bin = dir.path().join("custom-mihomo");
    fs::write(&custom_bin, b"custom").unwrap();
    let resolved_custom =
        resolve_core_binary(&paths, CoreChannel::Custom, Some(&custom_bin)).unwrap();
    assert_eq!(resolved_custom.path, custom_bin);
}

#[tokio::test]
async fn managed_core_backend_capabilities_and_rest_smoke() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        for _ in 0..3 {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let svc = service_fn(|req: Request<hyper::body::Incoming>| async move {
                    let path = req.uri().path().to_string();
                    let _ = req.into_body().collect().await;
                    let body = match path.as_str() {
                        "/version" => r#"{"meta":true,"version":"v1.19.10"}"#,
                        "/configs" => {
                            r#"{"mixed-port":7890,"mode":"rule","log-level":"info","tun":{"enable":true,"device":"Meta","stack":"system"}}"#
                        }
                        _ => "{}",
                    };
                    Ok::<_, hyper::Error>(
                        Response::builder()
                            .status(StatusCode::OK)
                            .body(Full::new(Bytes::from(body)))
                            .unwrap(),
                    )
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    let ep = CoreEndpoint {
        id: "managed-test".into(),
        name: "Managed Test".into(),
        transport: EndpointTransport::Http {
            base_url: format!("http://{addr}"),
            tls_mode: TlsMode::SystemRoots,
        },
        secret: None,
        is_auto_discovered: false,
        is_verge_managed: false,
        allow_runtime_config_patch: Some(true),
    };
    let client = Arc::new(MihomoClient::new(ep).unwrap());
    let backend = ManagedCoreBackend::from_client_for_managed(client, None);
    let caps = backend.capabilities();
    assert!(caps.is_managed);
    assert!(caps.can_manage_profiles);
    assert!(caps.can_control_sysproxy);
    assert!(caps.can_control_tun);

    let ver = backend.get_version().await.unwrap();
    assert_eq!(ver.version, "v1.19.10");
    let cfg = backend.get_configs().await.unwrap();
    assert_eq!(cfg.mixed_port, 7890);
    assert!(cfg.tun.as_ref().is_some_and(|t| t.enable));

    server.abort();
}

#[tokio::test]
async fn geodb_baseline_init_and_http_update_with_sha256() {
    let dir = tempfile::tempdir().unwrap();
    let bundled = dir.path().join("bundled_geodb");
    fs::create_dir_all(&bundled).unwrap();
    fs::write(bundled.join("Country.mmdb"), b"old-mmdb").unwrap();
    fs::write(bundled.join("geoip.dat"), b"old-geoip").unwrap();
    fs::write(bundled.join("geosite.dat"), b"old-geosite").unwrap();

    let paths = AppPaths {
        config_dir: dir.path().join("cfg"),
        data_dir: dir.path().join("data"),
    };
    let mgr = GeoDbManager::new(paths.clone());
    let initialized = mgr.initialize_from_bundled(Some(&bundled)).unwrap();
    assert_eq!(initialized.len(), 3);
    assert!(paths.runtime_dir().join("Country.mmdb").is_file());

    let updated_payload = b"new-country-mmdb-v2";
    let expected_sha = hex::encode(digest::digest(&digest::SHA256, updated_payload).as_ref());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let svc = service_fn(|_req| async move {
                Ok::<_, hyper::Error>(
                    Response::builder()
                        .status(StatusCode::OK)
                        .body(Full::new(Bytes::from_static(b"new-country-mmdb-v2")))
                        .unwrap(),
                )
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), svc)
                .await;
        }
    });

    let st = mgr
        .update_asset(
            "Country.mmdb",
            &format!("http://{addr}/Country.mmdb"),
            Some(&expected_sha),
            None,
            SubscriptionProxyMode::Direct,
        )
        .await
        .unwrap();
    assert!(st.exists);
    assert_eq!(st.size_bytes, updated_payload.len() as u64);
    assert_eq!(
        fs::read(paths.runtime_dir().join("Country.mmdb")).unwrap(),
        updated_payload
    );

    server.abort();
}

#[tokio::test]
async fn subscription_fetcher_parses_userinfo_and_falls_back_via_proxy() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req_str = String::from_utf8_lossy(&buf[..n]);
                assert!(req_str.contains("http://unreachable.invalid/sub?token=abc"));
                let body = "mixed-port: 7890\nmode: rule\nrules:\n  - MATCH,DIRECT\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nSubscription-Userinfo: upload=1024; download=2048; total=10240; expire=1800000000\r\nprofile-update-interval: 12\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    // Bind and immediately drop a port for the unreachable direct target
    let dead_listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let dead_port = dead_listener.local_addr().unwrap().port();
    drop(dead_listener);

    let fetcher = SubscriptionFetcher::new();
    // 1. AutoFallback with dead direct URL -> falls back to proxy (mock HTTP proxy at `addr`)
    let proxy_str = addr.to_string();
    let res = fetcher
        .fetch(
            "http://unreachable.invalid/sub?token=abc",
            "clash.meta/Rclash",
            SubscriptionProxyMode::AutoFallback,
            Some(&proxy_str),
        )
        .await
        .unwrap();
    assert_eq!(res.route, FetchRoute::ViaProxy);
    let info = res.userinfo.unwrap();
    assert_eq!(info.upload, 1024);
    assert_eq!(info.download, 2048);
    assert_eq!(info.total, 10240);
    assert_eq!(res.update_interval_mins, Some(720));

    // 2. Secret redaction on direct failure
    let err = fetcher
        .fetch(
            &format!("http://127.0.0.1:{dead_port}/sub?token=super_secret_token_999"),
            "clash.meta/Rclash",
            SubscriptionProxyMode::Direct,
            None,
        )
        .await
        .unwrap_err();
    let err_str = err.to_string();
    assert!(!err_str.contains("super_secret_token_999"));

    server.abort();
}

#[test]
fn crash_safe_sysproxy_recovers_multi_nic_snapshot_after_simulated_sigkill() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: dir.path().join("cfg"),
        data_dir: dir.path().join("data"),
    };
    let initial = vec![
        NicProxySnapshot {
            interface_name: "Wi-Fi".into(),
            http_enabled: false,
            http_server: String::new(),
            http_port: 0,
            https_enabled: false,
            https_server: String::new(),
            https_port: 0,
            socks_enabled: false,
            socks_server: String::new(),
            socks_port: 0,
            bypass_domains: vec!["*.corp.internal".into()],
        },
        NicProxySnapshot {
            interface_name: "USB 10/100 LAN".into(),
            http_enabled: true,
            http_server: "10.0.0.5".into(),
            http_port: 8888,
            https_enabled: false,
            https_server: String::new(),
            https_port: 0,
            socks_enabled: false,
            socks_server: String::new(),
            socks_port: 0,
            bypass_domains: Vec::new(),
        },
    ];

    let driver = Arc::new(MockSystemProxyDriver::new(initial.clone()));
    {
        let proxy = CrashSafeSystemProxy::new(paths.clone(), driver.clone());
        proxy
            .set_system_proxy("127.0.0.1", 7890, &["localhost".into(), "127.0.0.1".into()])
            .unwrap();
        assert!(proxy.is_dirty());
        assert!(proxy.is_system_proxy_enabled().unwrap());
        assert!(paths.sysproxy_backup_file().is_file());
        assert!(paths.sysproxy_dirty_lock_file().is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(paths.sysproxy_backup_file())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        // Drop `proxy` without calling `clear_system_proxy()` -> simulates SIGKILL
    }

    // Restart: CrashSafeSystemProxy detects dirty lock and restores exact multi-NIC snapshot
    let restarted = CrashSafeSystemProxy::new(paths.clone(), driver.clone());
    let outcome = restarted.recover_if_dirty().unwrap();
    assert_eq!(
        outcome,
        rclash_backend::RecoveryOutcome::RestoredFromCrash {
            interfaces_restored: 2
        }
    );
    assert!(!restarted.is_dirty());
    assert!(!paths.sysproxy_backup_file().exists());
    assert_eq!(driver.state.lock().unwrap().nics, initial);

    let snippet = shell_proxy_export_snippet("127.0.0.1", 7890, &["localhost".into()]);
    assert!(snippet.contains("export HTTP_PROXY=\"http://127.0.0.1:7890\""));
    assert!(snippet.contains("NO_PROXY=\"localhost\""));
}

#[test]
fn linux_tun_fallback_setcap_and_nosuid_detection() {
    let cmd = linux_setcap_command(&PathBuf::from("/usr/local/bin/mihomo"));
    assert_eq!(cmd[0], "pkexec");
    assert_eq!(cmd[1], "setcap");
    assert!(cmd[2].contains("cap_net_admin"));

    let proc_mounts = "\
/dev/sda1 / ext4 rw,relatime 0 0
tmpfs /tmp tmpfs rw,nosuid,nodev 0 0
/dev/sdb1 /home ext4 rw,nosuid,nodev,relatime 0 0
";
    assert!(is_path_on_nosuid_mount(
        &PathBuf::from("/home/user/.local/share/rclash/cores/mihomo"),
        proc_mounts
    ));
    assert!(is_path_on_nosuid_mount(
        &PathBuf::from("/tmp/mihomo"),
        proc_mounts
    ));
    assert!(!is_path_on_nosuid_mount(
        &PathBuf::from("/usr/local/bin/mihomo"),
        proc_mounts
    ));
}

#[test]
fn resolve_core_binary_priority_order_env_custom_downloaded_bundled() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: dir.path().join("cfg"),
        data_dir: dir.path().join("data"),
    };
    let bundle_root = dir.path().join("bundle");
    let sidecar_dir = bundle_root.join("sidecar");
    fs::create_dir_all(&sidecar_dir).unwrap();
    let bundled_bin = sidecar_dir.join(if cfg!(windows) {
        "mihomo.exe"
    } else {
        "mihomo"
    });
    fs::write(&bundled_bin, b"bundled").unwrap();

    // 1. Bundled fallback when nothing else exists
    let res_bundled = resolve_core_binary_with_context(
        &paths,
        CoreChannel::Stable,
        None,
        None,
        std::slice::from_ref(&bundle_root),
    )
    .unwrap();
    assert_eq!(res_bundled.source, CoreBinarySource::Bundled);
    assert_eq!(res_bundled.path, bundled_bin);

    // 2. Downloaded beats Bundled
    let downloaded =
        install_core_binary(&paths, CoreChannel::Stable, b"downloaded-bin", None).unwrap();
    let res_downloaded = resolve_core_binary_with_context(
        &paths,
        CoreChannel::Stable,
        None,
        None,
        std::slice::from_ref(&bundle_root),
    )
    .unwrap();
    assert_eq!(
        res_downloaded.source,
        CoreBinarySource::Downloaded(CoreChannel::Stable)
    );
    assert_eq!(res_downloaded.path, downloaded);

    // 3. Custom beats Downloaded when CoreChannel::Custom
    let custom = dir.path().join("custom-mihomo");
    fs::write(&custom, b"custom-bin").unwrap();
    let res_custom = resolve_core_binary_with_context(
        &paths,
        CoreChannel::Custom,
        Some(&custom),
        None,
        std::slice::from_ref(&bundle_root),
    )
    .unwrap();
    assert_eq!(res_custom.source, CoreBinarySource::Custom);
    assert_eq!(res_custom.path, custom);

    // 4. EnvOverride beats everything
    let env_bin = dir.path().join("env-mihomo");
    fs::write(&env_bin, b"env-bin").unwrap();
    let res_env = resolve_core_binary_with_context(
        &paths,
        CoreChannel::Custom,
        Some(&custom),
        Some(&env_bin),
        &[bundle_root],
    )
    .unwrap();
    assert_eq!(res_env.source, CoreBinarySource::EnvOverride);
    assert_eq!(res_env.path, env_bin);
}

#[test]
fn core_release_asset_selection_and_archive_sha256_verification() {
    let manifest = r#"{
        "tag_name": "v1.19.34",
        "assets": [
            {
                "name": "mihomo-darwin-arm64-go124-v1.19.34.gz",
                "browser_download_url": "https://example.com/go124.gz",
                "digest": "sha256:aaaa"
            },
            {
                "name": "mihomo-darwin-arm64-v1.19.34.gz",
                "browser_download_url": "https://example.com/default.gz",
                "digest": "sha256:bbbb"
            }
        ]
    }"#;
    let (asset, _) =
        select_release_asset(manifest, CoreChannel::Stable, "darwin", "arm64").unwrap();
    assert_eq!(asset.version, "v1.19.34");
    assert_eq!(asset.asset_name, "mihomo-darwin-arm64-v1.19.34.gz");
    assert_eq!(asset.expected_sha256.as_deref(), Some("bbbb"));

    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(b"fake-mihomo-binary-payload").unwrap();
    let gz_bytes = enc.finish().unwrap();
    let gz_sha = hex::encode(digest::digest(&digest::SHA256, &gz_bytes).as_ref());

    let extracted =
        verify_and_extract_archive("mihomo-darwin-arm64-v1.19.34.gz", &gz_bytes, Some(&gz_sha))
            .unwrap();
    assert_eq!(extracted, b"fake-mihomo-binary-payload");

    assert!(verify_and_extract_archive(
        "mihomo-darwin-arm64-v1.19.34.gz",
        &gz_bytes,
        Some("0000000000000000000000000000000000000000000000000000000000000000"),
    )
    .is_err());
}

#[test]
fn macos_netstat_tun_collision_parser_detects_fake_ip_utun_only() {
    let clean = "\
Destination        Gateway            Flags               Netif Expire
default            192.168.1.1        UGScg                 en0
192.168.1.0/24     link#15            UCS                   en0
10.0.0.1           link#20            UHWIi               utun0
";
    assert_eq!(parse_macos_tun_collision_from_netstat(clean), None);

    let active_mihomo = "\
Destination        Gateway            Flags               Netif Expire
default            192.168.1.1        UGScg                 en0
198.18.0.1/16      link#24            UCS                 utun4
";
    assert_eq!(
        parse_macos_tun_collision_from_netstat(active_mihomo),
        Some("utun4".to_string())
    );
}

#[cfg(unix)]
#[tokio::test]
async fn mihomo_cli_validator_rollback_and_supervisor_stderr_and_crash_watch() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: dir.path().join("cfg"),
        data_dir: dir.path().join("data"),
    };
    let store = ProfileStore::new(paths.clone());
    store.ensure_layout().unwrap();

    let fake_mihomo = dir.path().join("fake_mihomo.sh");
    fs::write(
        &fake_mihomo,
        r#"#!/bin/sh
if [ "$1" = "-t" ]; then
  if grep -q "BAD_CONFIG" "$5"; then
    echo "invalid rule syntax" >&2
    exit 1
  fi
  exit 0
fi
if grep -q "CRASH_ON_BOOT" "$4"; then
  echo "fatal bind error on 7890" >&2
  exit 1
fi
echo "unexpected runtime panic" >&2
sleep 0.3
exit 2
"#,
    )
    .unwrap();
    fs::set_permissions(&fake_mihomo, fs::Permissions::from_mode(0o755)).unwrap();

    let validator = MihomoCliValidator {
        mihomo_bin: fake_mihomo.clone(),
    };
    let mut index = ProfileIndex::default();
    let prof = store
        .create_local_profile(
            &mut index,
            "Test",
            "mixed-port: 7890\nmode: rule\nrules:\n  - MATCH,DIRECT\n",
        )
        .unwrap();
    let engine = SubprocessScriptEngine::new(PathBuf::new());
    let pipeline = OverridePipeline::new(store.clone());

    let ok_out = pipeline
        .apply_and_commit(
            &index,
            &prof,
            &RuntimeInjection::default(),
            &engine,
            &validator,
        )
        .await;
    assert!(ok_out.success);

    // Now break the profile and verify MihomoCliValidator triggers last_good rollback
    store
        .write_profile_yaml(&prof, "mixed-port: 7890\nBAD_CONFIG: true\n")
        .unwrap();
    let bad_out = pipeline
        .apply_and_commit(
            &index,
            &prof,
            &RuntimeInjection::default(),
            &engine,
            &validator,
        )
        .await;
    assert!(!bad_out.success);
    assert!(bad_out.rolled_back_to_last_good);
    assert!(bad_out.error.unwrap().contains("invalid rule syntax"));

    // Test CoreSupervisor premature exit captures stderr tail
    let crash_cfg_path = paths.runtime_dir().join("crash.yaml");
    fs::write(&crash_cfg_path, "CRASH_ON_BOOT: true\n").unwrap();
    let sock = paths.runtime_dir().join("unused.sock");
    let err = CoreSupervisor::spawn_and_wait(
        ManagedCoreConfig {
            engine: CoreEngine::Mihomo,
            paths: paths.clone(),
            binary_path: fake_mihomo.clone(),
            runtime_config_path: crash_cfg_path,
            controller_endpoint: CoreEndpoint {
                id: "m".into(),
                name: "m".into(),
                transport: EndpointTransport::UnixSocket { path: sock },
                secret: None,
                is_auto_discovered: false,
                is_verge_managed: false,
                allow_runtime_config_patch: Some(true),
            },
        },
        Duration::from_secs(3),
    )
    .await
    .err()
    .unwrap();
    assert!(err.to_string().contains("fatal bind error on 7890"));

    // Test CoreSupervisor unexpected runtime exit notifies watch channel
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let svc = service_fn(|_req| async move {
                Ok::<_, hyper::Error>(
                    Response::builder()
                        .status(StatusCode::OK)
                        .body(Full::new(Bytes::from(
                            r#"{"meta":true,"version":"v1.19.34"}"#,
                        )))
                        .unwrap(),
                )
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), svc)
                .await;
        }
    });
    let sup = CoreSupervisor::spawn_and_wait(
        ManagedCoreConfig {
            engine: CoreEngine::Mihomo,
            paths: paths.clone(),
            binary_path: fake_mihomo,
            runtime_config_path: paths.runtime_config_file(),
            controller_endpoint: CoreEndpoint {
                id: "m2".into(),
                name: "m2".into(),
                transport: EndpointTransport::Http {
                    base_url: format!("http://{addr}"),
                    tls_mode: TlsMode::SystemRoots,
                },
                secret: None,
                is_auto_discovered: false,
                is_verge_managed: false,
                allow_runtime_config_patch: Some(true),
            },
        },
        Duration::from_secs(3),
    )
    .await
    .unwrap();
    let mut exit_rx = sup.subscribe_exit();
    tokio::time::timeout(Duration::from_secs(3), exit_rx.changed())
        .await
        .unwrap()
        .unwrap();
    let msg = exit_rx.borrow().clone().unwrap();
    assert!(msg.contains("unexpected runtime panic"), "got: {msg}");
    server.abort();
}

#[tokio::test]
async fn override_pipeline_tun_injects_baseline_without_overwriting_user_dns() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: dir.path().join("cfg"),
        data_dir: dir.path().join("data"),
    };
    let store = ProfileStore::new(paths);
    store.ensure_layout().unwrap();
    let mut index = ProfileIndex::default();
    let prof = store
        .create_local_profile(
            &mut index,
            "TunBase",
            "mixed-port: 7890\nmode: rule\ndns:\n  nameserver:\n    - 1.1.1.1\ntun:\n  stack: gvisor\nrules:\n  - MATCH,DIRECT\n",
        )
        .unwrap();
    let engine = SubprocessScriptEngine::new(PathBuf::new());
    let pipeline = OverridePipeline::new(store);
    let inj = RuntimeInjection {
        mixed_port: 7890,
        tun_enable: Some(true),
        ..Default::default()
    };
    let out = pipeline
        .apply_and_commit(
            &index,
            &prof,
            &inj,
            &engine,
            &rclash_backend::YamlSyntaxValidator,
        )
        .await;
    assert!(out.success);
    let rt = out.runtime_yaml.unwrap();
    let doc: serde_yaml_ng::Value = serde_yaml_ng::from_str(&rt).unwrap();
    assert_eq!(doc["tun"]["enable"].as_bool(), Some(true));
    assert_eq!(doc["tun"]["stack"].as_str(), Some("gvisor"));
    assert_eq!(doc["tun"]["auto-route"].as_bool(), Some(true));
    assert_eq!(doc["dns"]["enable"].as_bool(), Some(true));
    assert_eq!(doc["dns"]["nameserver"][0].as_str(), Some("1.1.1.1"));
}

#[test]
fn crash_safe_sysproxy_rolls_back_on_failure_and_preserves_backup_on_port_sync() {
    struct FailingDriver {
        fail_restore: bool,
    }
    impl SystemProxyDriver for FailingDriver {
        fn capture_snapshot(&self) -> Result<Vec<NicProxySnapshot>, CoreError> {
            Ok(vec![NicProxySnapshot {
                interface_name: "Wi-Fi".into(),
                http_enabled: false,
                http_server: String::new(),
                http_port: 0,
                https_enabled: false,
                https_server: String::new(),
                https_port: 0,
                socks_enabled: false,
                socks_server: String::new(),
                socks_port: 0,
                bypass_domains: Vec::new(),
            }])
        }
        fn apply_proxy(
            &self,
            _host: &str,
            _port: u16,
            _bypass: &[String],
        ) -> Result<(), CoreError> {
            Err(CoreError::Transport("all interfaces failed".into()))
        }
        fn restore_snapshot(&self, _snapshot: &[NicProxySnapshot]) -> Result<(), CoreError> {
            if self.fail_restore {
                return Err(CoreError::Transport("restore failed".into()));
            }
            Ok(())
        }
        fn is_enabled(&self) -> Result<bool, CoreError> {
            Ok(false)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: dir.path().join("cfg"),
        data_dir: dir.path().join("data"),
    };
    let failing = CrashSafeSystemProxy::new(
        paths.clone(),
        Arc::new(FailingDriver {
            fail_restore: false,
        }),
    );
    assert!(failing.set_system_proxy("127.0.0.1", 7890, &[]).is_err());
    assert!(!failing.is_dirty());
    assert!(!paths.sysproxy_backup_file().exists());

    let rollback_failure = CrashSafeSystemProxy::new(
        paths.clone(),
        Arc::new(FailingDriver { fail_restore: true }),
    );
    assert!(rollback_failure
        .set_system_proxy("127.0.0.1", 7890, &[])
        .is_err());
    assert!(rollback_failure.is_dirty());
    assert!(paths.sysproxy_backup_file().is_file());
    failing.recover_if_dirty().unwrap();

    // Port hot-sync preserves original backup while updating DirtyLockRecord
    let initial = vec![NicProxySnapshot {
        interface_name: "Wi-Fi".into(),
        http_enabled: true,
        http_server: "10.0.0.1".into(),
        http_port: 9999,
        https_enabled: false,
        https_server: String::new(),
        https_port: 0,
        socks_enabled: false,
        socks_server: String::new(),
        socks_port: 0,
        bypass_domains: Vec::new(),
    }];
    let driver = Arc::new(MockSystemProxyDriver::new(initial.clone()));
    let proxy = CrashSafeSystemProxy::new(paths.clone(), driver.clone());
    proxy.set_system_proxy("127.0.0.1", 7890, &[]).unwrap();
    proxy.set_system_proxy("127.0.0.1", 7895, &[]).unwrap();
    assert_eq!(driver.state.lock().unwrap().nics[0].http_port, 7895);
    proxy.clear_system_proxy().unwrap();
    assert_eq!(driver.state.lock().unwrap().nics, initial);
}

#[cfg(target_os = "windows")]
#[test]
fn windows_proxy_resync_replaces_only_rclash_rules_and_restores_the_original_list() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: dir.path().join("cfg"),
        data_dir: dir.path().join("data"),
    };
    let original = vec![NicProxySnapshot {
        interface_name: "HKCU-InternetSettings".into(),
        http_enabled: false,
        http_server: String::new(),
        http_port: 0,
        https_enabled: false,
        https_server: String::new(),
        https_port: 0,
        socks_enabled: false,
        socks_server: String::new(),
        socks_port: 0,
        bypass_domains: vec![" *.ts.net ".into(), "100.*".into(), "<local>".into()],
    }];
    let driver = Arc::new(MockSystemProxyDriver::new(original.clone()));
    let proxy = CrashSafeSystemProxy::new(paths.clone(), driver.clone());
    proxy
        .set_system_proxy("127.0.0.1", 7897, &["10.0.0.0/8".into()])
        .unwrap();
    assert_eq!(
        driver.state.lock().unwrap().nics[0].bypass_domains,
        ["*.ts.net", "100.*", "<local>", "10.*"]
    );
    let backup = proxy.current_backup_json();
    let restarted = CrashSafeSystemProxy::new(paths, driver.clone());
    restarted
        .set_system_proxy("127.0.0.1", 7898, &["192.168.0.0/16".into()])
        .unwrap();
    assert_eq!(
        driver.state.lock().unwrap().nics[0].bypass_domains,
        ["*.ts.net", "100.*", "<local>", "192.168.*"]
    );
    assert_eq!(restarted.current_backup_json(), backup);
    restarted.clear_system_proxy().unwrap();
    assert_eq!(driver.state.lock().unwrap().nics, original);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_service_install_command_quotes_paths_and_sets_root_wheel_permissions() {
    use rclash_backend::service_install_command;
    let svc = PathBuf::from("/Users/apple/工作区/My App/Rclash's/rclash_service");
    let mihomo = PathBuf::from("/Users/apple/工作区/My App/mihomo");
    let cmd = service_install_command(&svc, Some(&mihomo));
    assert_eq!(cmd[0], "osascript");
    assert_eq!(cmd[1], "-e");
    let script = &cmd[2];
    assert!(script.contains("chown root:wheel"));
    assert!(script.contains("'/Library/Application Support/Rclash'"));
    assert!(script.contains("'/Library/Application Support/Rclash/service'"));
    assert!(script.contains("chmod 755"));
    assert!(script.contains("/Library/Application Support/Rclash/service/bin/mihomo"));
    assert!(script.contains("(launchctl bootout system"));
    assert!(script.contains("|| true; sleep 0.2)"));
    assert!(script.contains("launchctl bootstrap system"));
    assert!(script.contains("工作区"));
}

#[cfg(unix)]
#[test]
fn verge_controller_socket_candidates_include_service_and_tmpdir_paths() {
    use rclash_backend::verge_controller_socket_candidates;
    let candidates = verge_controller_socket_candidates(501, Some("/var/folders/tmp"));
    assert!(candidates.contains(&PathBuf::from(
        "/var/run/clash-verge-service/users/501/verge-mihomo.sock"
    )));
    assert!(candidates.contains(&PathBuf::from(
        "/run/clash-verge-service/users/501/verge-mihomo.sock"
    )));
    assert!(candidates.contains(&PathBuf::from("/tmp/verge/verge-mihomo.sock")));
    assert!(candidates.contains(&PathBuf::from("/var/folders/tmp/verge/verge-mihomo.sock")));
}

#[test]
fn meow_binary_resolution_and_release_selection_and_tar_gz_extraction() {
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use rclash_backend::{
        resolve_core_binary_with_context_for_engine, select_release_asset_for_engine,
        trusted_service_core_path, verify_and_extract_archive_for_engine, CoreBinarySource,
    };
    use rclash_core::config::CoreEngine;
    use ring::digest;
    use std::io::Write;

    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: tmp.path().join("cfg"),
        data_dir: tmp.path().join("data"),
    };
    let bundle_dir = tmp.path().join("bundle");
    let sidecar_dir = bundle_dir.join("sidecar");
    std::fs::create_dir_all(&sidecar_dir).unwrap();
    let bundled_meow = sidecar_dir.join(if cfg!(windows) { "meow.exe" } else { "meow" });
    std::fs::write(&bundled_meow, b"meow-bundled").unwrap();

    let resolved = resolve_core_binary_with_context_for_engine(
        &paths,
        CoreEngine::Meow,
        CoreChannel::Stable,
        None,
        None,
        &[bundle_dir],
    )
    .unwrap();
    assert_eq!(resolved.source, CoreBinarySource::Bundled);
    assert_eq!(resolved.path, bundled_meow);

    let trusted_meow = trusted_service_core_path(CoreEngine::Meow);
    let expected_name = if cfg!(windows) { "meow.exe" } else { "meow" };
    assert_eq!(
        trusted_meow.file_name().and_then(|s| s.to_str()),
        Some(expected_name)
    );

    let manifest = r#"{
        "tag_name": "v0.31.0",
        "assets": [
            {"name": "meow-v0.31.0-aarch64-apple-darwin.tar.gz", "browser_download_url": "https://example.com/mac.tar.gz"},
            {"name": "meow-v0.31.0-aarch64-apple-darwin.tar.gz.sha256", "browser_download_url": "https://example.com/mac.tar.gz.sha256"},
            {"name": "meow-v0.31.0-x86_64-pc-windows-msvc.zip", "browser_download_url": "https://example.com/win.zip"},
            {"name": "meow-v0.31.0-x86_64-unknown-linux-musl.tar.gz", "browser_download_url": "https://example.com/linux.tar.gz"}
        ]
    }"#;
    let (mac_asset, mac_sha_url) = select_release_asset_for_engine(
        manifest,
        CoreEngine::Meow,
        CoreChannel::Stable,
        "darwin",
        "arm64",
    )
    .unwrap();
    assert_eq!(mac_asset.version, "v0.31.0");
    assert_eq!(
        mac_asset.asset_name,
        "meow-v0.31.0-aarch64-apple-darwin.tar.gz"
    );
    assert_eq!(
        mac_sha_url.as_deref(),
        Some("https://example.com/mac.tar.gz.sha256")
    );

    // Build an in-memory POSIX ustar .tar.gz containing meow-cli and meow
    fn write_tar_entry(out: &mut Vec<u8>, path: &str, data: &[u8]) {
        let mut hdr = [0u8; 512];
        hdr[0..path.len()].copy_from_slice(path.as_bytes());
        hdr[100..108].copy_from_slice(b"0000755\0");
        hdr[108..116].copy_from_slice(b"0000000\0");
        hdr[116..124].copy_from_slice(b"0000000\0");
        let size_oct = format!("{:011o}\0", data.len());
        hdr[124..136].copy_from_slice(size_oct.as_bytes());
        hdr[136..148].copy_from_slice(b"00000000000\0");
        hdr[148..156].copy_from_slice(b"        ");
        hdr[156] = b'0';
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        let csum: u32 = hdr.iter().map(|&b| u32::from(b)).sum();
        let csum_str = format!("{:06o}\0 ", csum);
        hdr[148..156].copy_from_slice(csum_str.as_bytes());
        out.extend_from_slice(&hdr);
        out.extend_from_slice(data);
        let pad = (512 - (data.len() % 512)) % 512;
        out.extend(std::iter::repeat_n(0u8, pad));
    }

    let mut tar_raw = Vec::new();
    write_tar_entry(&mut tar_raw, "meow-v0.31.0/meow-cli", b"cli-binary");
    write_tar_entry(&mut tar_raw, "meow-v0.31.0/meow", b"real-meow-core");
    tar_raw.extend(std::iter::repeat_n(0u8, 1024));

    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&tar_raw).unwrap();
    let tgz_bytes = gz.finish().unwrap();
    let tgz_sha = hex::encode(digest::digest(&digest::SHA256, &tgz_bytes).as_ref());

    let extracted = verify_and_extract_archive_for_engine(
        "meow-v0.31.0-aarch64-apple-darwin.tar.gz",
        &tgz_bytes,
        Some(&tgz_sha),
        CoreEngine::Meow,
    )
    .unwrap();
    assert_eq!(extracted, b"real-meow-core");
}

#[test]
fn clash_rs_binary_resolution_and_release_selection_and_raw_payload_verification() {
    use rclash_backend::{
        resolve_core_binary_with_context_for_engine, select_release_asset_for_engine,
        trusted_service_core_path, verify_and_extract_archive_for_engine, CoreBinarySource,
    };
    use rclash_core::config::CoreEngine;
    use ring::digest;

    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: tmp.path().join("cfg"),
        data_dir: tmp.path().join("data"),
    };
    let bundle_dir = tmp.path().join("bundle");
    let sidecar_dir = bundle_dir.join("sidecar");
    std::fs::create_dir_all(&sidecar_dir).unwrap();
    let bundled_clash_rs = sidecar_dir.join(if cfg!(windows) {
        "clash-rs.exe"
    } else {
        "clash-rs"
    });
    std::fs::write(&bundled_clash_rs, b"clash-rs-bundled").unwrap();

    let resolved = resolve_core_binary_with_context_for_engine(
        &paths,
        CoreEngine::ClashRs,
        CoreChannel::Stable,
        None,
        None,
        &[bundle_dir],
    )
    .unwrap();
    assert_eq!(resolved.source, CoreBinarySource::Bundled);
    assert_eq!(resolved.path, bundled_clash_rs);

    let trusted_clash_rs = trusted_service_core_path(CoreEngine::ClashRs);
    let expected_name = if cfg!(windows) {
        "clash-rs.exe"
    } else {
        "clash-rs"
    };
    assert_eq!(
        trusted_clash_rs.file_name().and_then(|s| s.to_str()),
        Some(expected_name)
    );

    let manifest = r#"{
        "tag_name": "v0.11.0",
        "assets": [
            {"name": "clash-rs-aarch64-apple-darwin-static-crt", "browser_download_url": "https://example.com/mac-static", "digest": "sha256:0000"},
            {"name": "clash-rs-aarch64-apple-darwin", "browser_download_url": "https://example.com/mac", "digest": "sha256:abcd"},
            {"name": "clash-rs-x86_64-pc-windows-msvc-static-crt.exe", "browser_download_url": "https://example.com/win-static.exe"},
            {"name": "clash-rs-x86_64-pc-windows-msvc.exe", "browser_download_url": "https://example.com/win.exe"}
        ]
    }"#;
    let (mac_asset, sha_url) = select_release_asset_for_engine(
        manifest,
        CoreEngine::ClashRs,
        CoreChannel::Stable,
        "darwin",
        "arm64",
    )
    .unwrap();
    assert_eq!(mac_asset.version, "v0.11.0");
    assert_eq!(mac_asset.asset_name, "clash-rs-aarch64-apple-darwin");
    assert_eq!(mac_asset.expected_sha256.as_deref(), Some("abcd"));
    assert_eq!(sha_url, None);

    let (win_asset, _) = select_release_asset_for_engine(
        manifest,
        CoreEngine::ClashRs,
        CoreChannel::Stable,
        "windows",
        "amd64",
    )
    .unwrap();
    assert_eq!(win_asset.asset_name, "clash-rs-x86_64-pc-windows-msvc.exe");

    let raw_bin = b"raw-clash-rs-binary";
    let raw_sha = hex::encode(digest::digest(&digest::SHA256, raw_bin).as_ref());
    let extracted = verify_and_extract_archive_for_engine(
        "clash-rs-aarch64-apple-darwin",
        raw_bin,
        Some(&raw_sha),
        CoreEngine::ClashRs,
    )
    .unwrap();
    assert_eq!(extracted, raw_bin);
}

#[test]
fn proxy_env_conflict_detection_flags_mismatched_loopback_ports_and_ignores_matching() {
    use rclash_backend::{
        collect_proxy_env_conflicts, format_proxy_env_conflict_summary, ProxyEnvSource,
    };

    let entries = vec![
        (
            "HTTP_PROXY".to_string(),
            "http://127.0.0.1:7897".to_string(),
            ProxyEnvSource::MacosLaunchctl,
        ),
        (
            "all_proxy".to_string(),
            "socks5://localhost:7897/".to_string(),
            ProxyEnvSource::ProcessEnv,
        ),
        (
            "HTTPS_PROXY".to_string(),
            "http://[::1]:7898".to_string(),
            ProxyEnvSource::ProcessEnv,
        ),
        (
            "http_proxy".to_string(),
            "http://192.168.1.10:7897".to_string(),
            ProxyEnvSource::ProcessEnv,
        ),
    ];

    let conflicts = collect_proxy_env_conflicts(entries.clone(), 7898, true);
    assert_eq!(conflicts.len(), 2);
    assert_eq!(conflicts[0].var_name, "HTTP_PROXY");
    assert_eq!(conflicts[0].target_port, 7897);
    assert_eq!(conflicts[0].source, ProxyEnvSource::MacosLaunchctl);
    assert_eq!(conflicts[1].var_name, "all_proxy");
    assert_eq!(conflicts[1].target_port, 7897);

    let summary = format_proxy_env_conflict_summary(&conflicts, 7898, true).unwrap();
    assert!(summary.contains("active port 7898"));
    assert!(summary.contains("HTTP_PROXY=http://127.0.0.1:7897 (launchctl)"));
    assert!(summary.contains("all_proxy=socks5://localhost:7897/ (env)"));

    let tun_only_conflicts = collect_proxy_env_conflicts(entries, 0, true);
    assert_eq!(tun_only_conflicts.len(), 3);
    let tun_summary = format_proxy_env_conflict_summary(&tun_only_conflicts, 0, true).unwrap();
    assert!(tun_summary.contains("TUN"));
}

#[tokio::test]
async fn subscription_tunnel_failure_hides_proxy_response_and_preserves_routes() {
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = proxy.local_addr().unwrap().to_string();
    let server = tokio::spawn(async move {
        let (mut stream, _) = proxy.accept().await.unwrap();
        let mut buf = [0; 1024];
        let n = stream.read(&mut buf).await.unwrap();
        assert!(n >= 8 && buf[..n.min(8)].starts_with(b"CONNECT "));
        stream
            .write_all(b"HTTP/1.1 407 private-token\r\n\r\nprivate-token")
            .await
            .unwrap();
    });
    let err = SubscriptionFetcher::new()
        .fetch(
            "https://127.0.0.1:0/private-token",
            "",
            SubscriptionProxyMode::AutoFallback,
            Some(&addr),
        )
        .await
        .unwrap_err()
        .to_string();
    server.await.unwrap();
    for part in ["Direct", "ViaProxy", "CONNECT", "407"] {
        assert!(err.contains(part));
    }
    assert!(!err.contains("private-token"));
}

#[tokio::test]
async fn cancelled_tls_handshake_does_not_restart() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}/", listener.local_addr().unwrap());
    let download = tokio::spawn(async move {
        SubscriptionFetcher::new()
            .fetch(&url, "", SubscriptionProxyMode::Direct, None)
            .await
    });
    let (mut stream, _) = listener.accept().await.unwrap();
    let mut bytes = [0; 4096];
    assert!(stream.read(&mut bytes).await.unwrap() > 0);
    download.abort();
    assert!(download.await.unwrap_err().is_cancelled());
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn handshake_reset_retries_only_once() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.read_exact(&mut [0; 1]).await.unwrap();
            #[allow(deprecated)]
            stream.set_linger(Some(Duration::ZERO)).unwrap();
        }
    });
    let error = SubscriptionFetcher::new()
        .fetch(&url, "", SubscriptionProxyMode::Direct, None)
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(error.matches("ConnectionReset").count(), 2);
    server.await.unwrap();
}

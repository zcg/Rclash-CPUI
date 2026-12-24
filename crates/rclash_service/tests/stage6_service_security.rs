use rclash_core::CoreError;
use rclash_service::{
    prepare_isolated_runtime_dir, render_launchd_plist, render_systemd_unit,
    sanitize_runtime_config, windows_sc_create_args, windows_user_internet_settings_subkey,
    BinaryPolicy, CrashRecoveryHandler, PeerIdentity, ServiceControllerOverride,
};
#[cfg(unix)]
use rclash_service::{ServiceDaemon, ServiceRequest, ServiceResponse};
use ring::digest;
use std::fs;
use std::path::Path;
#[cfg(unix)]
use std::sync::Arc;
use std::sync::Mutex;
#[cfg(unix)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Default)]
#[allow(dead_code)]
struct RecordingRecovery {
    calls: Mutex<Vec<(PeerIdentity, Option<String>)>>,
}

impl CrashRecoveryHandler for RecordingRecovery {
    fn restore_sysproxy_on_eof(
        &self,
        peer: &PeerIdentity,
        backup_json: Option<&str>,
    ) -> Result<(), CoreError> {
        self.calls
            .lock()
            .unwrap()
            .push((peer.clone(), backup_json.map(ToOwned::to_owned)));
        Ok(())
    }
}

#[test]
fn binary_policy_rejects_untrusted_symlink_writable_traversal_and_bad_sha256() {
    let dir = tempfile::tempdir().unwrap();
    let trusted = dir.path().join("trusted_bin");
    let untrusted = dir.path().join("user_bin");
    fs::create_dir_all(&trusted).unwrap();
    fs::create_dir_all(&untrusted).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&trusted, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let valid_bin = trusted.join("mihomo");
    let payload = b"#!/bin/sh\nsleep 30\n";
    fs::write(&valid_bin, payload).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&valid_bin, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let valid_sha = hex::encode(digest::digest(&digest::SHA256, payload).as_ref());

    let policy = BinaryPolicy {
        trusted_dirs: vec![trusted.clone()],
        require_root_owner: false,
    };

    // Valid binary passes
    let verified = policy
        .verify_core_binary(&valid_bin, Some(&valid_sha))
        .unwrap();
    assert_eq!(verified.sha256, valid_sha);

    // SHA-256 mismatch rejected
    assert!(policy
        .verify_core_binary(&valid_bin, Some("deadbeef"))
        .is_err());

    // Untrusted directory rejected
    let bad_dir_bin = untrusted.join("mihomo");
    fs::write(&bad_dir_bin, payload).unwrap();
    assert!(policy.verify_core_binary(&bad_dir_bin, None).is_err());

    // Relative / '..' traversal rejected
    assert!(policy
        .verify_core_binary(Path::new("relative/mihomo"), None)
        .is_err());
    let trav = trusted.join("..").join("user_bin").join("mihomo");
    assert!(policy.verify_core_binary(&trav, None).is_err());

    // World/group writable binary rejected
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let writable = trusted.join("mihomo-writable");
        fs::write(&writable, payload).unwrap();
        fs::set_permissions(&writable, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(policy.verify_core_binary(&writable, None).is_err());

        // Symlink rejected
        let link = trusted.join("mihomo-link");
        std::os::unix::fs::symlink(&valid_bin, &link).unwrap();
        assert!(policy.verify_core_binary(&link, None).is_err());
    }

    // Root-owner enforcement rejects user-owned binary when enabled
    #[cfg(unix)]
    {
        let strict_policy = BinaryPolicy {
            trusted_dirs: vec![trusted],
            require_root_owner: true,
        };
        assert!(strict_policy.verify_core_binary(&valid_bin, None).is_err());
    }
}

#[test]
fn yaml_sanitization_rejects_traversal_symlinks_file_urls_and_unauthenticated_nonloopback() {
    let base_ok = r#"
mixed-port: 7890
mode: rule
external-controller: 127.0.0.1:9090
external-controller-unix: /tmp/hijack.sock
external-controller-pipe: \\.\pipe\hijack
proxy-providers:
  sub1:
    type: http
    url: https://example.com/sub.yaml
    path: providers/sub1.yaml
rule-providers:
  ad:
    type: http
    url: https://example.com/ad.yaml
    path: rules/ad.yaml
geox-url:
  mmdb: https://example.com/Country.mmdb
"#;
    let ov = ServiceControllerOverride {
        external_controller: None,
        external_controller_unix: Some("/var/run/rclash-mihomo.sock".into()),
        external_controller_pipe: None,
        secret: None,
    };
    let sanitized = sanitize_runtime_config(base_ok, Some(&ov)).unwrap();
    assert!(!sanitized.contains("/tmp/hijack.sock"));
    assert!(!sanitized.contains(r"\\.\pipe\hijack"));
    assert!(sanitized.contains("/var/run/rclash-mihomo.sock"));

    let bad_cases = [
        // '..' in proxy-providers path
        "mixed-port: 7890\nproxy-providers:\n  p:\n    path: ../../etc/passwd\n",
        // absolute path in rule-providers
        "mixed-port: 7890\nrule-providers:\n  r:\n    path: /etc/shadow\n",
        // file:// in geox-url
        "mixed-port: 7890\ngeox-url:\n  mmdb: file:///etc/passwd\n",
        // traversal in external-ui
        "mixed-port: 7890\nexternal-ui: ../ui\n",
        // absolute path in tls
        "mixed-port: 7890\ntls:\n  certificate: /etc/ssl/cert.pem\n",
        // traversal in listeners
        "mixed-port: 7890\nlisteners:\n  - name: l1\n    private-key: ../key.pem\n",
        // file:// in tunnels
        "mixed-port: 7890\ntunnels:\n  - file:///tmp/x\n",
        // non-loopback external-controller without secret
        "mixed-port: 7890\nexternal-controller: 0.0.0.0:9090\n",
    ];
    for case in bad_cases {
        assert!(
            sanitize_runtime_config(case, None).is_err(),
            "expected sanitization rejection for:\n{case}"
        );
    }

    // Non-loopback external-controller WITH secret is permitted
    let with_secret =
        "mixed-port: 7890\nexternal-controller: 0.0.0.0:9090\nsecret: strong-secret\n";
    assert!(sanitize_runtime_config(with_secret, None).is_ok());
}

#[test]
fn isolated_runtime_dir_copies_regular_geodb_and_rejects_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let runtime_root = dir.path().join("service_runtime");
    let src_dir = dir.path().join("user_geodb");
    fs::create_dir_all(&src_dir).unwrap();

    let real_mmdb = src_dir.join("Country.mmdb");
    fs::write(&real_mmdb, b"mmdb-bytes").unwrap();

    let (iso_dir, cfg_file) = prepare_isolated_runtime_dir(
        &runtime_root,
        "uid_501",
        "mixed-port: 7890\n",
        &[("Country.mmdb".into(), real_mmdb.clone())],
    )
    .unwrap();
    assert!(iso_dir.join("Country.mmdb").is_file());
    assert!(cfg_file.is_file());

    #[cfg(unix)]
    {
        let link_mmdb = src_dir.join("geoip.dat");
        std::os::unix::fs::symlink(&real_mmdb, &link_mmdb).unwrap();
        assert!(prepare_isolated_runtime_dir(
            &runtime_root,
            "uid_501",
            "mixed-port: 7890\n",
            &[("geoip.dat".into(), link_mmdb)],
        )
        .is_err());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn live_daemon_enforces_cross_user_isolation_and_kills_core_on_eof() {
    let dir = tempfile::tempdir().unwrap();
    let trusted = dir.path().join("trusted_bin");
    let runtime_root = dir.path().join("service_runtime");
    fs::create_dir_all(&trusted).unwrap();

    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&trusted, fs::Permissions::from_mode(0o755)).unwrap();

    // Benign long-running child process (reaped on EOF)
    let fake_core = trusted.join("mihomo");
    fs::write(&fake_core, b"#!/bin/sh\nsleep 30\n").unwrap();
    fs::set_permissions(&fake_core, fs::Permissions::from_mode(0o755)).unwrap();

    let recovery = Arc::new(RecordingRecovery::default());
    let daemon = Arc::new(ServiceDaemon::new(
        BinaryPolicy {
            trusted_dirs: vec![trusted.clone()],
            require_root_owner: false,
        },
        runtime_root,
        recovery.clone(),
    ));

    let (owner_client, owner_server) = tokio::io::duplex(64 * 1024);
    let owner_peer = PeerIdentity {
        uid: Some(501),
        gid: Some(20),
        pid: Some(1111),
        windows_sid: None,
    };
    let d_owner = daemon.clone();
    let owner_task = tokio::spawn(async move {
        d_owner.handle_connection(owner_server, owner_peer).await;
    });

    async fn roundtrip<S: AsyncReadExt + AsyncWriteExt + Unpin>(
        stream: &mut S,
        req: &ServiceRequest,
    ) -> ServiceResponse {
        let bytes = serde_json::to_vec(req).unwrap();
        let len = bytes.len() as u32;
        stream.write_all(&len.to_le_bytes()).await.unwrap();
        stream.write_all(&bytes).await.unwrap();
        stream.flush().await.unwrap();

        let mut lbuf = [0u8; 4];
        stream.read_exact(&mut lbuf).await.unwrap();
        let rlen = u32::from_le_bytes(lbuf) as usize;
        let mut rbuf = vec![0u8; rlen];
        stream.read_exact(&mut rbuf).await.unwrap();
        serde_json::from_slice(&rbuf).unwrap()
    }

    let mut client = owner_client;
    assert!(matches!(
        roundtrip(&mut client, &ServiceRequest::Ping).await,
        ServiceResponse::Pong { .. }
    ));

    let backup_json = r#"{"schema_version":1,"captured_at_secs":1,"interfaces":[]}"#.to_string();
    let start_resp = roundtrip(
        &mut client,
        &ServiceRequest::StartCore {
            binary_path: fake_core,
            expected_sha256: None,
            config_yaml: "mixed-port: 7890\nmode: rule\n".into(),
            geodb_sources: Vec::new(),
            sysproxy_backup_json: Some(backup_json.clone()),
            controller_addr: None,
        },
    )
    .await;
    let pid = match start_resp {
        ServiceResponse::Started { pid, .. } => pid,
        other => panic!("expected Started, got {other:?}"),
    };

    // Another user (uid=502) must be rejected with FORBIDDEN
    let (mut other_client, other_server) = tokio::io::duplex(16 * 1024);
    let other_peer = PeerIdentity {
        uid: Some(502),
        gid: Some(20),
        pid: Some(2222),
        windows_sid: None,
    };
    let d_other = daemon.clone();
    let other_task = tokio::spawn(async move {
        d_other.handle_connection(other_server, other_peer).await;
    });
    let forbidden = roundtrip(&mut other_client, &ServiceRequest::StopCore).await;
    assert!(
        matches!(forbidden, ServiceResponse::Error { ref code, .. } if code == "FORBIDDEN"),
        "expected FORBIDDEN, got {forbidden:?}"
    );
    drop(other_client);
    other_task.await.unwrap();

    // Simulate GUI SIGKILL by abruptly dropping owner's IPC client (EOF)
    drop(client);
    owner_task.await.unwrap();

    // Verify CrashRecoveryHandler was invoked with exact PeerIdentity + backup JSON
    let calls = recovery.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0.uid, Some(501));
    assert_eq!(calls[0].1.as_deref(), Some(backup_json.as_str()));
    drop(calls);

    // Verify child process was killed immediately (Status -> running=false)
    let (mut check_client, check_server) = tokio::io::duplex(16 * 1024);
    let d_check = daemon.clone();
    let check_task = tokio::spawn(async move {
        d_check
            .handle_connection(
                check_server,
                PeerIdentity {
                    uid: Some(501),
                    gid: Some(20),
                    pid: Some(3333),
                    windows_sid: None,
                },
            )
            .await;
    });
    let st = roundtrip(&mut check_client, &ServiceRequest::Status).await;
    assert!(
        matches!(st, ServiceResponse::Status { running: false, .. }),
        "expected core stopped after EOF (pid {pid}), got {st:?}"
    );
    drop(check_client);
    check_task.await.unwrap();
}

#[test]
fn service_descriptors_and_windows_hkey_users_sid_validation() {
    let plist = render_launchd_plist(
        Path::new("/Library/Application Support/Rclash/service/rclash_service"),
        Path::new("/var/run/rclash-service.sock"),
    );
    assert!(plist.contains("io.rclash.service"));
    assert!(plist.contains("/var/run/rclash-service.sock"));

    let unit = render_systemd_unit(
        Path::new("/usr/local/bin/rclash_service"),
        Path::new("/var/run/rclash-service.sock"),
    );
    assert!(unit
        .contains("ExecStart=/usr/local/bin/rclash_service --socket /var/run/rclash-service.sock"));

    let sc = windows_sc_create_args(Path::new(r"C:\ProgramData\Rclash\rclash_service.exe"));
    assert_eq!(sc[0], "create");
    assert_eq!(sc[1], "RclashService");

    // Windows HKEY_USERS\<client-SID> validation
    let subkey = windows_user_internet_settings_subkey("S-1-5-21-1001-2002-3003-1001").unwrap();
    assert_eq!(
        subkey,
        r"S-1-5-21-1001-2002-3003-1001\Software\Microsoft\Windows\CurrentVersion\Internet Settings"
    );
    assert!(windows_user_internet_settings_subkey(".DEFAULT").is_err());
    assert!(windows_user_internet_settings_subkey("S-1-5-18").is_err());
    assert!(windows_user_internet_settings_subkey(r"S-1-5-21-100\..\evil").is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn start_core_negotiates_controller_secret_and_reload_sends_put_configs() {
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::TcpListener;

    let dir = tempfile::tempdir().unwrap();
    let trusted = dir.path().join("trusted_bin");
    let runtime_root = dir.path().join("service_runtime");
    fs::create_dir_all(&trusted).unwrap();
    fs::set_permissions(&trusted, fs::Permissions::from_mode(0o755)).unwrap();

    let fake_core = trusted.join("mihomo");
    fs::write(&fake_core, b"#!/bin/sh\nsleep 30\n").unwrap();
    fs::set_permissions(&fake_core, fs::Permissions::from_mode(0o755)).unwrap();

    let daemon = Arc::new(ServiceDaemon::new(
        BinaryPolicy {
            trusted_dirs: vec![trusted],
            require_root_owner: false,
        },
        runtime_root,
        Arc::new(RecordingRecovery::default()),
    ));

    async fn roundtrip<S: AsyncReadExt + AsyncWriteExt + Unpin>(
        stream: &mut S,
        req: &ServiceRequest,
    ) -> ServiceResponse {
        let bytes = serde_json::to_vec(req).unwrap();
        let len = bytes.len() as u32;
        stream.write_all(&len.to_le_bytes()).await.unwrap();
        stream.write_all(&bytes).await.unwrap();
        stream.flush().await.unwrap();

        let mut lbuf = [0u8; 4];
        stream.read_exact(&mut lbuf).await.unwrap();
        let rlen = u32::from_le_bytes(lbuf) as usize;
        let mut rbuf = vec![0u8; rlen];
        stream.read_exact(&mut rbuf).await.unwrap();
        serde_json::from_slice(&rbuf).unwrap()
    }

    // 1. Dynamic controller_addr + 64-char hex secret when controller_addr is None
    let (mut client, server) = tokio::io::duplex(64 * 1024);
    let peer = PeerIdentity {
        uid: Some(501),
        gid: Some(20),
        pid: Some(4444),
        windows_sid: None,
    };
    let d1 = daemon.clone();
    let t1 = tokio::spawn(async move { d1.handle_connection(server, peer.clone()).await });

    let started = roundtrip(
        &mut client,
        &ServiceRequest::StartCore {
            binary_path: fake_core.clone(),
            expected_sha256: None,
            config_yaml: "mixed-port: 7890\nmode: rule\n".into(),
            geodb_sources: Vec::new(),
            sysproxy_backup_json: None,
            controller_addr: None,
        },
    )
    .await;
    let (iso_dir, ctrl_addr, ctrl_secret) = match started {
        ServiceResponse::Started {
            isolated_runtime_dir,
            controller_addr,
            controller_secret,
            ..
        } => (
            isolated_runtime_dir,
            controller_addr.expect("expected controller_addr"),
            controller_secret.expect("expected controller_secret"),
        ),
        other => panic!("expected Started, got {other:?}"),
    };
    assert!(ctrl_addr.starts_with("127.0.0.1:"));
    assert_eq!(ctrl_secret.len(), 64);
    let written = fs::read_to_string(iso_dir.join("runtime_config.yaml")).unwrap();
    assert!(written.contains(&ctrl_addr));
    assert!(written.contains(&ctrl_secret));
    let _ = roundtrip(&mut client, &ServiceRequest::StopCore).await;
    drop(client);
    t1.await.unwrap();

    // 2. ReloadConfig sends real PUT /configs?force=true with Authorization: Bearer <secret>
    let mock_ctrl = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_ctrl.local_addr().unwrap().to_string();
    let seen_req = Arc::new(Mutex::new(String::new()));
    let seen_clone = seen_req.clone();
    let ctrl_task = tokio::spawn(async move {
        if let Ok((mut sock, _)) = mock_ctrl.accept().await {
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            *seen_clone.lock().unwrap() = String::from_utf8_lossy(&buf[..n]).to_string();
            let _ = sock
                .write_all(
                    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
        }
    });

    let (mut client2, server2) = tokio::io::duplex(64 * 1024);
    let peer2 = PeerIdentity {
        uid: Some(501),
        gid: Some(20),
        pid: Some(5555),
        windows_sid: None,
    };
    let d2 = daemon.clone();
    let t2 = tokio::spawn(async move { d2.handle_connection(server2, peer2).await });

    let started2 = roundtrip(
        &mut client2,
        &ServiceRequest::StartCore {
            binary_path: fake_core,
            expected_sha256: None,
            config_yaml: "mixed-port: 7890\nmode: rule\n".into(),
            geodb_sources: Vec::new(),
            sysproxy_backup_json: None,
            controller_addr: Some(mock_addr.clone()),
        },
    )
    .await;
    let secret2 = match started2 {
        ServiceResponse::Started {
            controller_secret, ..
        } => controller_secret.unwrap(),
        other => panic!("expected Started, got {other:?}"),
    };

    let reloaded = roundtrip(
        &mut client2,
        &ServiceRequest::ReloadConfig {
            config_yaml: "mixed-port: 7895\nmode: global\n".into(),
        },
    )
    .await;
    assert!(
        matches!(reloaded, ServiceResponse::Reloaded),
        "got {reloaded:?}"
    );
    ctrl_task.await.unwrap();
    let captured = seen_req.lock().unwrap().clone();
    assert!(captured.starts_with("PUT /configs?force=true HTTP/1.1"));
    assert!(captured.contains(&format!("Authorization: Bearer {secret2}")));

    drop(client2);
    t2.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn stale_connection_stop_core_does_not_kill_newer_session() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let trusted = dir.path().join("trusted_bin");
    let runtime_root = dir.path().join("service_runtime");
    fs::create_dir_all(&trusted).unwrap();
    fs::set_permissions(&trusted, fs::Permissions::from_mode(0o755)).unwrap();

    let fake_core = trusted.join("mihomo");
    fs::write(&fake_core, b"#!/bin/sh\nsleep 30\n").unwrap();
    fs::set_permissions(&fake_core, fs::Permissions::from_mode(0o755)).unwrap();

    let daemon = Arc::new(ServiceDaemon::new(
        BinaryPolicy {
            trusted_dirs: vec![trusted.clone()],
            require_root_owner: false,
        },
        runtime_root,
        Arc::new(RecordingRecovery::default()),
    ));

    async fn roundtrip<S: AsyncReadExt + AsyncWriteExt + Unpin>(
        stream: &mut S,
        req: &ServiceRequest,
    ) -> ServiceResponse {
        let bytes = serde_json::to_vec(req).unwrap();
        let len = bytes.len() as u32;
        stream.write_all(&len.to_le_bytes()).await.unwrap();
        stream.write_all(&bytes).await.unwrap();
        stream.flush().await.unwrap();
        let mut lbuf = [0u8; 4];
        stream.read_exact(&mut lbuf).await.unwrap();
        let rlen = u32::from_le_bytes(lbuf) as usize;
        let mut rbuf = vec![0u8; rlen];
        stream.read_exact(&mut rbuf).await.unwrap();
        serde_json::from_slice(&rbuf).unwrap()
    }

    let peer = PeerIdentity {
        uid: Some(501),
        gid: Some(20),
        pid: Some(1111),
        windows_sid: None,
    };

    let (mut old_client, old_server) = tokio::io::duplex(64 * 1024);
    let d_old = daemon.clone();
    let p_old = peer.clone();
    let old_task = tokio::spawn(async move { d_old.handle_connection(old_server, p_old).await });

    let started1 = roundtrip(
        &mut old_client,
        &ServiceRequest::StartCore {
            binary_path: fake_core.clone(),
            expected_sha256: None,
            config_yaml: "mixed-port: 7890\nmode: rule\n".into(),
            geodb_sources: Vec::new(),
            sysproxy_backup_json: None,
            controller_addr: None,
        },
    )
    .await;
    assert!(matches!(started1, ServiceResponse::Started { .. }));

    // A newer connection from the same user supersedes the first session.
    let (mut new_client, new_server) = tokio::io::duplex(64 * 1024);
    let d_new = daemon.clone();
    let p_new = peer.clone();
    let new_task = tokio::spawn(async move { d_new.handle_connection(new_server, p_new).await });

    let started2 = roundtrip(
        &mut new_client,
        &ServiceRequest::StartCore {
            binary_path: fake_core,
            expected_sha256: None,
            config_yaml: "mixed-port: 7890\nmode: rule\n".into(),
            geodb_sources: Vec::new(),
            sysproxy_backup_json: None,
            controller_addr: None,
        },
    )
    .await;
    let pid2 = match started2 {
        ServiceResponse::Started { pid, .. } => pid,
        other => panic!("expected Started, got {other:?}"),
    };

    // Delayed StopCore from the stale connection must be a no-op.
    let stale_stop = roundtrip(&mut old_client, &ServiceRequest::StopCore).await;
    assert!(matches!(stale_stop, ServiceResponse::Stopped));

    let st = roundtrip(&mut new_client, &ServiceRequest::Status).await;
    assert!(
        matches!(st, ServiceResponse::Status { running: true, pid: Some(p), .. } if p == pid2),
        "expected newer session (pid {pid2}) to remain running, got {st:?}"
    );

    let real_stop = roundtrip(&mut new_client, &ServiceRequest::StopCore).await;
    assert!(matches!(real_stop, ServiceResponse::Stopped));
    let st_after = roundtrip(&mut new_client, &ServiceRequest::Status).await;
    assert!(matches!(
        st_after,
        ServiceResponse::Status { running: false, .. }
    ));

    drop(old_client);
    drop(new_client);
    old_task.await.unwrap();
    new_task.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn status_reports_stderr_tail_when_core_exits_early() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let trusted = dir.path().join("trusted_bin");
    let runtime_root = dir.path().join("service_runtime");
    fs::create_dir_all(&trusted).unwrap();
    fs::set_permissions(&trusted, fs::Permissions::from_mode(0o755)).unwrap();

    let fake_core = trusted.join("concord");
    fs::write(
        &fake_core,
        b"#!/bin/sh\necho 'Start TUN listening error: wintun busy' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&fake_core, fs::Permissions::from_mode(0o755)).unwrap();

    let daemon = Arc::new(ServiceDaemon::new(
        BinaryPolicy {
            trusted_dirs: vec![trusted.clone()],
            require_root_owner: false,
        },
        runtime_root,
        Arc::new(RecordingRecovery::default()),
    ));

    async fn roundtrip<S: AsyncReadExt + AsyncWriteExt + Unpin>(
        stream: &mut S,
        req: &ServiceRequest,
    ) -> ServiceResponse {
        let bytes = serde_json::to_vec(req).unwrap();
        let len = bytes.len() as u32;
        stream.write_all(&len.to_le_bytes()).await.unwrap();
        stream.write_all(&bytes).await.unwrap();
        stream.flush().await.unwrap();
        let mut lbuf = [0u8; 4];
        stream.read_exact(&mut lbuf).await.unwrap();
        let rlen = u32::from_le_bytes(lbuf) as usize;
        let mut rbuf = vec![0u8; rlen];
        stream.read_exact(&mut rbuf).await.unwrap();
        serde_json::from_slice(&rbuf).unwrap()
    }

    let (mut client, server) = tokio::io::duplex(64 * 1024);
    let peer = PeerIdentity {
        uid: Some(501),
        gid: Some(20),
        pid: Some(4444),
        windows_sid: None,
    };
    let d = daemon.clone();
    let task = tokio::spawn(async move { d.handle_connection(server, peer).await });

    let started = roundtrip(
        &mut client,
        &ServiceRequest::StartCore {
            binary_path: fake_core,
            expected_sha256: None,
            config_yaml: "mixed-port: 7890\ntun:\n  enable: true\n".into(),
            geodb_sources: Vec::new(),
            sysproxy_backup_json: None,
            controller_addr: None,
        },
    )
    .await;
    assert!(matches!(started, ServiceResponse::Started { .. }));

    let mut exit_err = None;
    for _ in 0..50 {
        match roundtrip(&mut client, &ServiceRequest::Status).await {
            ServiceResponse::Status {
                running: false,
                last_exit_error,
                ..
            } => {
                exit_err = last_exit_error;
                break;
            }
            ServiceResponse::Status { running: true, .. } => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            other => panic!("unexpected Status response: {other:?}"),
        }
    }
    let msg = exit_err.expect("expected last_exit_error after early exit");
    assert!(msg.contains("wintun busy"), "unexpected error: {msg}");

    drop(client);
    task.await.unwrap();
}

//! Isolated UI preview mode (`--ui-preview`).
//! Uses an in-memory mock backend in a temp data directory: never spawns a core process,
//! touches TUN, or modifies the system proxy.

use crate::app::{RclashApp, APP_NAME};
use cpui::Options;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use rclash_backend::ProfileStore;
use rclash_core::capabilities::BackendCapabilities;
use rclash_core::config::{AppPaths, Preferences, SupportedLocale, ThemeMode};
use rclash_core::error::CoreError;
use rclash_core::models::{
    ConnectionMetadata, ConnectionRecord, ConnectionSnapshot, CoreConfig, CoreConfigPatch,
    CoreEndpoint, CoreVersion, LogEntry, LogLevel, MemorySample, ProxiesSnapshot, ProxyGroup,
    ProxyNode, ProxyProvider, RoutingMode, RuleEntry, RuleProvider, SubscriptionUserinfo,
    TrafficSample,
};
use rclash_core::traits::CoreBackend;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

struct MockState {
    mode: RoutingMode,
    log_level: LogLevel,
    conns: Vec<ConnectionRecord>,
    tick: u64,
}

pub struct PreviewBackend {
    proxies: Arc<Mutex<ProxiesSnapshot>>,
    configs: Arc<Mutex<CoreConfig>>,
    mock: Arc<Mutex<MockState>>,
}

impl PreviewBackend {
    fn new() -> Self {
        let mut groups = Vec::new();
        let mut nodes = BTreeMap::new();
        let group_defs: Vec<(&str, &str, Vec<&str>, &str)> = vec![
            (
                "节点选择",
                "Selector",
                vec![
                    "香港 01 · IEPL",
                    "日本 02 · 软银",
                    "新加坡 01 · IPLC",
                    "美国 03 · 硅谷",
                    "台湾 01 · HiNet",
                    "韩国 01 · 直连",
                    "英国 01 · 伦敦",
                    "德国 01 · 法兰克福",
                ],
                "香港 01 · IEPL",
            ),
            (
                "流媒体",
                "Selector",
                vec![
                    "新加坡 01 · IPLC",
                    "香港 01 · IEPL",
                    "日本 02 · 软银",
                    "美国 03 · 硅谷",
                ],
                "新加坡 01 · IPLC",
            ),
            (
                "AI 服务",
                "Selector",
                vec![
                    "美国 03 · 硅谷",
                    "日本 02 · 软银",
                    "新加坡 01 · IPLC",
                    "香港 01 · IEPL",
                ],
                "美国 03 · 硅谷",
            ),
            (
                "自动选择",
                "URLTest",
                vec![
                    "香港 01 · IEPL",
                    "日本 02 · 软银",
                    "新加坡 01 · IPLC",
                    "韩国 01 · 直连",
                ],
                "香港 01 · IEPL",
            ),
        ];
        let delays = [28u32, 42, 56, 148, 64, 88, 192, 175];
        for (gname, gtype, members, current) in &group_defs {
            for m in members {
                let idx = group_defs[0].2.iter().position(|x| x == m).unwrap_or(0);
                nodes.entry((*m).to_owned()).or_insert_with(|| ProxyNode {
                    name: (*m).to_owned(),
                    node_type: if *gtype == "URLTest" {
                        "Trojan".into()
                    } else {
                        "VLESS".into()
                    },
                    alive: true,
                    udp: true,
                    delay: Some(delays[idx % delays.len()]),
                });
            }
            groups.push(ProxyGroup {
                name: (*gname).to_owned(),
                group_type: (*gtype).to_owned(),
                now: (*current).to_owned(),
                all: members.iter().map(|s| (*s).to_owned()).collect(),
                hidden: false,
                icon: String::new(),
                delay: Some(delays[0]),
            });
        }
        groups.push(ProxyGroup {
            name: "GLOBAL".into(),
            group_type: "Selector".into(),
            now: "节点选择".into(),
            all: groups[0].all.clone(),
            hidden: false,
            icon: String::new(),
            delay: Some(28),
        });
        let configs = CoreConfig {
            mixed_port: 7890,
            mode: RoutingMode::Rule,
            log_level: LogLevel::Info,
            tun: Some(rclash_core::models::TunConfig {
                enable: true,
                device: "Rclash-CPUI".into(),
                stack: "mixed".into(),
            }),
            ..CoreConfig::default()
        };
        let hosts = [
            (
                "github.com",
                "20.205.243.166",
                "443",
                "DOMAIN-SUFFIX",
                "宝可梦",
            ),
            (
                "api.openai.com",
                "104.18.7.192",
                "443",
                "DOMAIN-KEYWORD",
                "AI 服务",
            ),
            (
                "www.youtube.com",
                "142.250.190.46",
                "443",
                "GEOSITE",
                "流媒体",
            ),
            (
                "www.google.com",
                "142.250.72.14",
                "443",
                "DOMAIN-SUFFIX",
                "节点选择",
            ),
            ("pypi.org", "151.101.0.223", "443", "MATCH", "节点选择"),
            (
                "registry.npmjs.org",
                "104.16.26.34",
                "443",
                "DOMAIN-SUFFIX",
                "节点选择",
            ),
        ];
        let mut conns = Vec::new();
        for (i, (host, ip, port, rule, chain)) in hosts.iter().enumerate() {
            conns.push(ConnectionRecord {
                id: format!("{}", 1001 + i),
                metadata: ConnectionMetadata {
                    network: "tcp".into(),
                    conn_type: "HTTPS".into(),
                    source_ip: "172.19.0.2".into(),
                    destination_ip: (*ip).into(),
                    source_port: format!("{}", 51234 + i * 37).into(),
                    destination_port: (*port).to_string().into(),
                    host: (*host).into(),
                    process: ["chrome.exe", "msedge.exe", "Code.exe", "Telegram.exe"][i % 4].into(),
                    process_path: String::new(),
                    remote_destination: "".into(),
                },
                upload: 18_432 * (i as u64 + 1),
                download: 245_760 * (i as u64 + 2),
                start: format!("{}", now_secs() as i64 * 1000 - 12_000 - i as i64 * 9000),
                chains: vec![(*chain).into(), "DIRECT".into()],
                rule: (*rule).into(),
                rule_payload: (*host).into(),
                rule_index: Some(i as u32),
                failure: None,
                timing: Some(rclash_core::models::ConnectionTiming {
                    accepted: Some(1_760_000_000_000),
                    dns_start: Some(200),
                    dns_end: Some(14_000),
                    routed: Some(15_000),
                    dial_start: Some(16_000),
                    connected: Some(142_000),
                    tls: Some(168_000),
                }),
            });
        }
        Self {
            proxies: Arc::new(Mutex::new(ProxiesSnapshot { groups, nodes })),
            configs: Arc::new(Mutex::new(configs)),
            mock: Arc::new(Mutex::new(MockState {
                mode: RoutingMode::Rule,
                log_level: LogLevel::Info,
                conns,
                tick: 0,
            })),
        }
    }

    fn push_traffic(&self, tx: tokio::sync::mpsc::Sender<Result<TrafficSample, CoreError>>) {
        let mock = self.mock.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                let sample = {
                    let mut m = mock.lock().unwrap();
                    m.tick += 1;
                    let t = m.tick as f64;
                    let base_down =
                        1_450_000.0 + (t * 0.7).sin() * 620_000.0 + (t * 2.3).cos() * 210_000.0;
                    let base_up = 210_000.0 + (t * 0.9 + 1.2).sin() * 110_000.0;
                    TrafficSample {
                        down: base_down.max(40_000.0) as u64,
                        up: base_up.max(12_000.0) as u64,
                        timestamp_secs: now_secs(),
                    }
                };
                if tx.send(Ok(sample)).await.is_err() {
                    break;
                }
            }
        });
    }

    fn push_logs(&self, tx: tokio::sync::mpsc::Sender<Result<LogEntry, CoreError>>) {
        tokio::spawn(async move {
            let samples = [
                (LogLevel::Info, "[TCP] 172.19.0.2:51234 --> github.com:443 match DomainSuffix(github.com) using 节点选择"),
                (LogLevel::Info, "[DNS] resolve api.openai.com A from https://dns.google/dns-query"),
                (LogLevel::Info, "[TCP] 172.19.0.2:51240 --> api.openai.com:443 match DomainKeyword(openai) using AI 服务"),
                (LogLevel::Warning, "[TUN] packet buffer pool pressure low, reclaiming idle sessions"),
                (LogLevel::Info, "[TCP] 172.19.0.2:51288 --> www.youtube.com:443 match GeoSite(youtube) using 流媒体"),
                (LogLevel::Error, "[Proxy] handshake timeout to fallback node after 5000ms, retrying next"),
            ];
            let mut i = 0usize;
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(900)).await;
                let (level, payload) = samples[i % samples.len()];
                i += 1;
                if tx
                    .send(Ok(LogEntry {
                        level,
                        payload: payload.to_owned(),
                        timestamp_secs: now_secs(),
                    }))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
    }
}

impl CoreBackend for PreviewBackend {
    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            is_managed: true,
            is_remote: false,
            can_manage_profiles: true,
            can_control_sysproxy: true,
            can_control_tun: true,
            allow_runtime_config_patch: true,
            can_disable_rules: true,
            can_flush_caches: true,
            can_query_dns: true,
            can_inspect_connections: true,
            can_healthcheck_providers: true,
            can_manage_tailscale: true,
        }
    }

    fn endpoint(&self) -> Option<&CoreEndpoint> {
        None
    }

    fn get_version(&self) -> BoxFuture<'_, Result<CoreVersion, CoreError>> {
        Box::pin(async move {
            Ok(CoreVersion {
                meta: false,
                version: "Concord 2026.12-preview".into(),
            })
        })
    }

    fn get_configs(&self) -> BoxFuture<'_, Result<CoreConfig, CoreError>> {
        Box::pin(async move { Ok(self.configs.lock().unwrap().clone()) })
    }

    fn patch_configs(&self, patch: CoreConfigPatch) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            if let Some(mode) = patch.mode {
                self.configs.lock().unwrap().mode = mode;
                self.mock.lock().unwrap().mode = mode;
            }
            if let Some(l) = patch.log_level {
                self.configs.lock().unwrap().log_level = l;
                self.mock.lock().unwrap().log_level = l;
            }
            Ok(())
        })
    }

    fn get_proxies(&self) -> BoxFuture<'_, Result<ProxiesSnapshot, CoreError>> {
        Box::pin(async move { Ok(self.proxies.lock().unwrap().clone()) })
    }

    fn select_proxy(&self, group: String, node: String) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            if let Some(g) = self
                .proxies
                .lock()
                .unwrap()
                .groups
                .iter_mut()
                .find(|g| g.name == group)
            {
                g.now = node;
            }
            Ok(())
        })
    }

    fn test_group_delay(
        &self,
        _g: String,
        _u: String,
        _t: u32,
    ) -> BoxFuture<'_, Result<BTreeMap<String, u32>, CoreError>> {
        Box::pin(async move {
            let nodes = self.proxies.lock().unwrap().nodes.clone();
            Ok(nodes
                .into_iter()
                .map(|(k, v)| (k, v.delay.unwrap_or(64)))
                .collect())
        })
    }

    fn test_proxy_delay(
        &self,
        name: String,
        _u: String,
        _t: u32,
    ) -> BoxFuture<'_, Result<u32, CoreError>> {
        Box::pin(async move {
            Ok(self
                .proxies
                .lock()
                .unwrap()
                .nodes
                .get(&name)
                .and_then(|n| n.delay)
                .unwrap_or(64))
        })
    }

    fn get_proxy_providers(&self) -> BoxFuture<'_, Result<Vec<ProxyProvider>, CoreError>> {
        Box::pin(async move {
            Ok(vec![ProxyProvider {
                name: "premium-airport".into(),
                vehicle_type: "HTTP".into(),
                updated_at: Some("today".into()),
                proxy_count: 48,
                subscription_info: Some(SubscriptionUserinfo {
                    upload: 18_000_000_000,
                    download: 142_000_000_000,
                    total: 500_000_000_000,
                    expire: Some(now_secs() as i64 + 86400 * 30),
                }),
            }])
        })
    }

    fn refresh_proxy_provider(&self, _name: String) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move { Ok(()) })
    }

    fn get_connections(&self) -> BoxFuture<'_, Result<ConnectionSnapshot, CoreError>> {
        Box::pin(async move {
            let m = self.mock.lock().unwrap();
            Ok(ConnectionSnapshot {
                upload_total: 42_000_000,
                download_total: 3_200_000_000,
                connections: m.conns.clone(),
            })
        })
    }

    fn close_connection(&self, id: String) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            self.mock.lock().unwrap().conns.retain(|c| c.id != id);
            Ok(())
        })
    }

    fn close_all_connections(&self) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            self.mock.lock().unwrap().conns.clear();
            Ok(())
        })
    }

    fn get_rules(&self) -> BoxFuture<'_, Result<Vec<RuleEntry>, CoreError>> {
        Box::pin(async move {
            let raw = [
                ("DomainSuffix", "github.com", "节点选择"),
                ("DomainKeyword", "openai", "AI 服务"),
                ("GeoSite", "youtube", "流媒体"),
                ("DomainSuffix", "google.com", "节点选择"),
                ("GeoIP", "CN", "DIRECT"),
                ("Match", "", "节点选择"),
            ];
            Ok(raw
                .into_iter()
                .map(|(t, p, target)| RuleEntry {
                    rule_type: t.into(),
                    payload: p.into(),
                    proxy: target.into(),
                    size: None,
                    index: Some(0),
                    extra: Some(rclash_core::models::RuleExtra {
                        disabled: false,
                        hit_count: Some(42),
                        miss_count: Some(1),
                    }),
                })
                .collect())
        })
    }

    fn get_rule_providers(&self) -> BoxFuture<'_, Result<Vec<RuleProvider>, CoreError>> {
        Box::pin(async move {
            Ok(vec![RuleProvider {
                name: "geosite-cn".into(),
                vehicle_type: "HTTP".into(),
                behavior: "domain".into(),
                updated_at: Some("today".into()),
                rule_count: 128_400,
            }])
        })
    }

    fn refresh_rule_provider(&self, _name: String) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move { Ok(()) })
    }

    fn subscribe_traffic(&self) -> BoxStream<'static, Result<TrafficSample, CoreError>> {
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        self.push_traffic(tx);
        Box::pin(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|v| (v, rx))
        }))
    }

    fn subscribe_memory(&self) -> BoxStream<'static, Result<MemorySample, CoreError>> {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                if tx
                    .send(Ok(MemorySample {
                        inuse: 86_000_000,
                        oslimit: 0,
                    }))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        Box::pin(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|v| (v, rx))
        }))
    }

    fn subscribe_connections(&self) -> BoxStream<'static, Result<ConnectionSnapshot, CoreError>> {
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        let mock = self.mock.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                let snap = {
                    let mut m = mock.lock().unwrap();
                    let tick = m.tick;
                    for (idx, c) in m.conns.iter_mut().enumerate() {
                        let add = 18_000 + (idx as u64) * 9_500 + tick % 7 * 3000;
                        c.download += add;
                        c.upload += 1_800;
                    }
                    ConnectionSnapshot {
                        upload_total: 42_000_000 + m.tick * 12_000,
                        download_total: 3_200_000_000 + m.tick * 180_000,
                        connections: m.conns.clone(),
                    }
                };
                if tx.send(Ok(snap)).await.is_err() {
                    break;
                }
            }
        });
        Box::pin(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|v| (v, rx))
        }))
    }

    fn subscribe_logs(&self, _level: LogLevel) -> BoxStream<'static, Result<LogEntry, CoreError>> {
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        self.push_logs(tx);
        Box::pin(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|v| (v, rx))
        }))
    }
}

pub fn run_preview() -> Result<(), cpui::Error> {
    let root = std::env::temp_dir().join("rclash-cpui-ui-preview");
    let _ = std::fs::create_dir_all(&root);
    let paths = AppPaths::portable(root.clone());
    let prefs = Preferences {
        locale: Some(SupportedLocale::ZhCn),
        theme_mode: ThemeMode::System,
        palette: "default".to_string(),
        ui_zoom: 1.0,
        reduce_motion: false,
        managed_mode_enabled: false,
        tun_enabled: true,
        sysproxy_enabled: false,
        ..Default::default()
    };
    prefs.save_atomic(&paths.preferences_file()).ok();

    let store = ProfileStore::new(paths.clone());
    let mut index = rclash_core::config::ProfileIndex::default();
    for (name, yaml) in [
        (
            "主力机场 · 宝可梦",
            "mixed-port: 7890\nmode: rule\nrules:\n  - MATCH,DIRECT\n",
        ),
        (
            "备用 · DSOCKS UK",
            "mixed-port: 7891\nmode: rule\nrules:\n  - MATCH,DIRECT\n",
        ),
        (
            "本地自建节点",
            "mixed-port: 7892\nmode: global\nrules:\n  - MATCH,PROXY\n",
        ),
    ] {
        store.create_local_profile(&mut index, name, yaml).ok();
    }
    if let Some(first_id) = index.profiles.first().map(|p| p.id.clone()) {
        index.activate(&first_id).ok();
    }
    store.save_index(&index).ok();

    let instance = match cpui_desktop::SingleInstance::acquire("io.rclash.cpui.ui-preview") {
        Ok(cpui_desktop::Acquired::Held(i)) => Some(i),
        _ => None,
    };

    let mut app = RclashApp::new(paths, prefs, instance, false);
    app.client
        .preview_attach_backend(Arc::new(PreviewBackend::new()));
    app.client.page = rclash_core::navigation::NavPage::Home;

    let (light, dark) = crate::theme::theme_pair(
        &app.client.prefs.palette,
        &app.client.prefs.custom_theme,
        app.client.prefs.ui_zoom,
        app.client.prefs.reduce_motion,
    );
    let options = Options::new(format!("{APP_NAME} · UI 预览"))
        .size(1240.0, 820.0)
        .min_size(920.0, 640.0)
        .icon(crate::app::app_icon(64))
        .pause_loading_when_unfocused(true)
        .themes(light, dark);
    cpui::run(options, app)
}

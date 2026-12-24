use super::{card, format_bytes, status_label, t};
use crate::app::RclashApp;
use crate::client::{Health, ServiceProbeStatus};
use cpui::{Color, Rect, Sizing, Theme, Ui};
use rclash_core::models::{ProxyGroup, RoutingMode};

fn is_desktop() -> bool {
    !cfg!(any(target_os = "android", target_os = "ios"))
}

fn can_run_local_core() -> bool {
    is_desktop() || cfg!(target_os = "android")
}

fn delay_color(theme: Theme, delay: Option<u32>) -> Color {
    match delay {
        Some(ms) if ms < 150 => theme.success,
        Some(ms) if ms < 400 => theme.warning,
        Some(_) => theme.danger,
        None => theme.muted_foreground,
    }
}

fn delay_label(delay: Option<u32>) -> String {
    match delay {
        Some(ms) => format!("{ms} ms"),
        None => "—".into(),
    }
}

fn metric(ui: &mut Ui<'_>, label: &str, value: &str, sub: &str, color: Color) {
    ui.column().gap(2).children(|ui| {
        ui.text(label).text_sm().text_color(color);
        ui.text(value).text_size(26.0).font_bold();
        ui.text(sub).text_sm().muted();
    });
}

fn uptime_label(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    let zh = app.is_zh();
    ui.scroll().w_fill().fill().children(|ui| {
        ui.column().w_fill().gap(18).children(|ui| {
            hero(app, ui, zh, narrow);
            traffic(app, ui, zh);
            let stacked = narrow || ui.available_width() < 880.0;
            if stacked {
                quick_nodes(app, ui, zh, true);
                service_card(app, ui, zh);
                runtime_card(app, ui, zh);
            } else {
                ui.row().w_fill().gap(18).children(|ui| {
                    ui.column().fill().gap(18).children(|ui| {
                        quick_nodes(app, ui, zh, false);
                    });
                    ui.column().w(340.0).gap(18).children(|ui| {
                        service_card(app, ui, zh);
                        runtime_card(app, ui, zh);
                    });
                });
            }
        });
    });
}

fn hero(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, narrow: bool) {
    let theme = ui.theme();
    card(ui, |ui| {
        ui.row()
            .w_fill()
            .gap(10)
            .flex_wrap()
            .items_center()
            .children(|ui| {
                let badge = ui.badge(status_label(app.client.health, zh));
                match app.client.health {
                    Health::Connected => badge.success(),
                    Health::Error => badge.danger(),
                    Health::Connecting | Health::ManagedStarting | Health::ManagedStopping => {
                        badge.warning()
                    }
                    Health::Disconnected => badge,
                };
                if let Some(info) = &app.client.exit_ip {
                    if !info.country_code.is_empty() {
                        ui.badge(info.country_code.clone());
                    }
                }
                ui.spacer();
                if ui
                    .button(t(zh, "Refresh", "刷新"))
                    .ghost()
                    .small()
                    .clicked()
                {
                    app.client.refresh();
                    app.client.refresh_exit_ip();
                    app.client.probe_service_statuses(None);
                }
                if is_desktop() && app.has_tray() {
                    if ui
                        .button(t(zh, "Lightweight mode", "轻量模式"))
                        .outline()
                        .small()
                        .clicked()
                    {
                        app.client.enter_lightweight();
                        crate::platform::reclaim_memory();
                        ui.close_window();
                    }
                }
                if can_run_local_core() {
                    let connected = app.client.health == Health::Connected;
                    if connected {
                        let label = if is_desktop() {
                            t(zh, "Stop core", "停止内核")
                        } else {
                            t(zh, "Stop VPN", "停止 VPN")
                        };
                        if ui.button(label).danger().clicked() {
                            app.client.stop_managed();
                        }
                    } else {
                        let label = if is_desktop() {
                            t(zh, "Start core", "启动内核")
                        } else {
                            t(zh, "Start VPN", "启动 VPN")
                        };
                        if ui.button(label).primary().clicked() {
                            app.client.start_managed();
                        }
                    }
                }
            });
        ui.row().w_fill().gap(10).items_center().children(|ui| {
            let ip = if let Some(info) = &app.client.exit_ip {
                info.ip.clone()
            } else if app.client.exit_ip_loading {
                t(zh, "Loading...", "获取中...").to_owned()
            } else {
                t(zh, "Not fetched", "未获取").to_owned()
            };
            ui.text(ip)
                .text_size(if narrow { 26.0 } else { 30.0 })
                .font_bold();
            if ui
                .button(t(zh, "Refresh IP", "刷新 IP"))
                .ghost()
                .small()
                .loading(app.client.exit_ip_loading)
                .clicked()
            {
                app.client.refresh_exit_ip();
            }
        });
        if let Some(info) = &app.client.exit_ip {
            if !info.org.is_empty() {
                ui.text(format!("{} · {}", info.country_code, info.org))
                    .text_sm()
                    .muted();
            }
        } else if app.client.exit_ip_failed {
            ui.text(t(zh, "Exit IP lookup failed", "出口 IP 获取失败"))
                .text_sm()
                .text_color(theme.danger);
        }
        ui.row()
            .w_fill()
            .gap(14)
            .flex_wrap()
            .items_center()
            .children(|ui| {
                let modes = [
                    (RoutingMode::Rule, t(zh, "Rule", "规则")),
                    (RoutingMode::Global, t(zh, "Global", "全局")),
                    (RoutingMode::Direct, t(zh, "Direct", "直连")),
                ];
                let mut current = app.client.config.mode;
                let enabled = app.client.capabilities.allow_runtime_config_patch
                    && app.client.backend.is_some();
                let mut changed = false;
                ui.row()
                    .w(if narrow { 210.0 } else { 280.0 })
                    .children(|ui| {
                        changed = ui.segmented(&mut current).w_fill().children(|g| {
                            for (mode, label) in modes {
                                g.item(mode, label).disabled(!enabled);
                            }
                        });
                    });
                if changed && enabled && current != app.client.config.mode {
                    app.client.set_routing_mode(current);
                }
                if is_desktop() {
                    let can_sys = app.client.capabilities.can_control_sysproxy
                        && app.client.backend.is_some();
                    let mut sys = app.client.prefs.sysproxy_enabled;
                    ui.switch(&mut sys, t(zh, "System proxy", "系统代理"))
                        .disabled(!can_sys || app.client.sysproxy_busy);
                    if sys != app.client.prefs.sysproxy_enabled {
                        app.client.toggle_system_proxy();
                    }
                }
                // Desktop-only TUN switch: on Android, VpnService TUN IS the VPN connection itself,
                // so a separate switch duplicated Start/Stop VPN and confused users. Android uses
                // the Rule / Global / Direct segmented control above to choose how traffic is routed.
                if is_desktop() && can_run_local_core() {
                    let mut tun = app.client.prefs.tun_enabled;
                    ui.switch(&mut tun, t(zh, "TUN", "虚拟网卡"))
                        .disabled(app.client.tun_busy);
                    if tun != app.client.prefs.tun_enabled {
                        app.client.toggle_tun();
                    }
                }
            });
    });
}

fn traffic(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let (upload_color, download_color) = crate::theme::semantic();
    card(ui, |ui| {
        ui.row().w_fill().items_center().children(|ui| {
            ui.text(t(zh, "Live traffic", "实时流量"))
                .text_size(16.0)
                .font_bold();
            ui.spacer();
            ui.text(t(zh, "60s", "60 秒")).text_sm().muted();
        });
        ui.row().w_fill().gap(32).items_center().children(|ui| {
            metric(
                ui,
                &format!("↓ {}", t(zh, "Download", "下载速率")),
                &format!("{}/s", format_bytes(app.client.latest_traffic.down)),
                &format!(
                    "{} {}",
                    t(zh, "Total", "累计"),
                    format_bytes(app.client.total_down)
                ),
                download_color,
            );
            metric(
                ui,
                &format!("↑ {}", t(zh, "Upload", "上传速率")),
                &format!("{}/s", format_bytes(app.client.latest_traffic.up)),
                &format!(
                    "{} {}",
                    t(zh, "Total", "累计"),
                    format_bytes(app.client.total_up)
                ),
                upload_color,
            );
        });
        ui.canvas(Sizing::FILL, 180.0).paint(|p| {
            let (w, h) = p.size();
            let bg = p.theme().background;
            let border = p.theme().border;
            p.rect(Rect::new(0.0, 0.0, w, h), bg);
            for i in 1..4 {
                let y = h * i as f32 / 4.0;
                p.line((0.0, y), (w, y), 1.0, border.alpha(0.45));
            }
            let len = app.client.traffic.len();
            if len > 1 {
                let max = app
                    .client
                    .traffic
                    .iter()
                    .map(|(up, down)| (*up).max(*down))
                    .max()
                    .unwrap_or(1)
                    .max(1024) as f32;
                let mut prev: Option<((f32, f32), (f32, f32))> = None;
                for (i, (up, down)) in app.client.traffic.iter().enumerate() {
                    let x = i as f32 / (super::super::client::TRAFFIC_HISTORY - 1) as f32 * w;
                    let yu = h - (*up as f32 / max * (h - 8.0)).clamp(0.0, h);
                    let yd = h - (*down as f32 / max * (h - 8.0)).clamp(0.0, h);
                    if let Some((pu, pd)) = prev {
                        p.line(pu, (x, yu), 2.0, upload_color);
                        p.line(pd, (x, yd), 2.0, download_color);
                    }
                    prev = Some(((x, yu), (x, yd)));
                }
            }
        });
        ui.row().w_fill().justify_between().children(|ui| {
            ui.text(t(zh, "60s ago", "60 秒前")).text_sm().muted();
            ui.text(t(zh, "Now", "现在")).text_sm().muted();
        });
    });
}

fn quick_nodes(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, narrow: bool) {
    card(ui, |ui| {
        let groups: Vec<ProxyGroup> = app
            .client
            .proxies
            .groups
            .iter()
            .filter(|g| g.is_selector() && !g.hidden && g.name != "GLOBAL")
            .cloned()
            .collect();
        let groups = if groups.is_empty() {
            app.client
                .proxies
                .groups
                .iter()
                .filter(|g| !g.hidden && g.name != "GLOBAL")
                .cloned()
                .collect::<Vec<_>>()
        } else {
            groups
        };
        let Some(group) = groups
            .iter()
            .find(|g| Some(g.name.as_str()) == app.client.proxies_group.as_deref())
            .or_else(|| groups.first())
            .cloned()
        else {
            ui.text(t(zh, "No proxy groups yet", "暂无代理分组"))
                .text_sm()
                .muted();
            return;
        };
        ui.row()
            .w_fill()
            .gap(10)
            .flex_wrap()
            .items_center()
            .children(|ui| {
                ui.text(t(zh, "Node selection", "节点选择"))
                    .font_bold()
                    .text_size(16.0)
                    .font_bold();
                let options: Vec<(String, String)> = groups
                    .iter()
                    .map(|g| (g.name.clone(), g.name.clone()))
                    .collect();
                let mut selected = group.name.clone();
                if ui
                    .select(&mut selected, &options)
                    .w(if narrow { 150.0 } else { 220.0 })
                    .changed()
                {
                    app.client.proxies_group = Some(selected);
                }
                ui.spacer();
                let testing = app.client.testing_groups.contains(&group.name);
                if ui
                    .button(t(zh, "Test", "测速"))
                    .ghost()
                    .small()
                    .loading(testing)
                    .clicked()
                {
                    app.client.test_group_delay(group.name.clone());
                }
                if ui
                    .button(t(zh, "All proxies →", "查看所有 →"))
                    .ghost()
                    .small()
                    .clicked()
                {
                    app.client.page = rclash_core::navigation::NavPage::Proxies;
                }
            });
        let mut names: Vec<String> = group
            .all
            .iter()
            .filter(|name| {
                app.client.proxies.nodes.is_empty() || app.client.proxies.nodes.contains_key(*name)
            })
            .cloned()
            .collect();
        if names.is_empty() {
            names = group.all.clone();
        }
        match app.client.prefs.proxy_sort_mode {
            rclash_core::config::ProxySortMode::DelayAsc => names.sort_by_key(|name| {
                app.client
                    .delays
                    .get(name)
                    .copied()
                    .flatten()
                    .or_else(|| app.client.proxies.nodes.get(name).and_then(|n| n.delay))
                    .unwrap_or(u32::MAX)
            }),
            rclash_core::config::ProxySortMode::NameAsc => names.sort(),
            rclash_core::config::ProxySortMode::Default => {}
        }
        names.truncate(8);
        if names.is_empty() {
            ui.text(t(zh, "No nodes in this group", "该分组暂无节点"))
                .text_sm()
                .muted();
            return;
        }
        let avail = ui.available_width();
        let columns = (((avail + 10.0) / 240.0).floor() as usize).clamp(1, 5);
        for chunk in names.chunks(columns) {
            ui.row().w_fill().gap(10).children(|ui| {
                for name in chunk {
                    node_cell(app, ui, &group, name, zh);
                }
            });
        }
    });
}

fn node_cell(app: &mut RclashApp, ui: &mut Ui<'_>, group: &ProxyGroup, name: &str, _zh: bool) {
    let theme = ui.theme();
    let selected = group.now == name;
    let delay = app
        .client
        .delays
        .get(name)
        .copied()
        .flatten()
        .or_else(|| app.client.proxies.nodes.get(name).and_then(|n| n.delay));
    let bg = if selected {
        theme.accent.alpha(0.20)
    } else {
        theme.background
    };
    let hover = theme.accent.alpha(0.14);
    let active = theme.accent.alpha(0.28);
    let text_color = if selected {
        theme.accent
    } else {
        theme.foreground
    };
    let (_, resp) = ui
        .row()
        .w_fill()
        .p(12)
        .gap(8)
        .items_center()
        .rounded(10)
        .bg(bg)
        .bordered()
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(active))
        .children_with_response(|ui| {
            ui.text(name).w_fill().text_color(text_color);
            ui.text(delay_label(delay))
                .text_sm()
                .mono()
                .text_color(delay_color(theme, delay));
        });
    if resp.clicked() {
        app.client.select_proxy(group.name.clone(), name.to_owned());
    }
}

fn service_card(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let theme = ui.theme();
    card(ui, |ui| {
        let any_probing = app
            .client
            .service_probes
            .iter()
            .any(|p| p.status == ServiceProbeStatus::Probing);
        ui.row().w_fill().items_center().children(|ui| {
            ui.text(t(zh, "Service connectivity", "服务连通性"))
                .text_size(16.0)
                .font_bold();
            ui.spacer();
            if ui
                .button(t(zh, "Test", "测试"))
                .ghost()
                .small()
                .loading(any_probing)
                .clicked()
            {
                app.client.probe_service_statuses(None);
            }
        });
        let probes = app.client.service_probes.clone();
        for chunk in probes.chunks(2) {
            ui.row().w_fill().gap(10).children(|ui| {
                for probe in chunk {
                    let (text, color) = match probe.status {
                        ServiceProbeStatus::Idle => ("—".to_owned(), theme.muted_foreground),
                        ServiceProbeStatus::Probing => ("…".to_owned(), theme.muted_foreground),
                        ServiceProbeStatus::Ok(ms) => {
                            (format!("{ms} ms"), delay_color(theme, Some(ms)))
                        }
                        ServiceProbeStatus::Failed => {
                            (t(zh, "Failed", "失败").to_owned(), theme.danger)
                        }
                    };
                    ui.row()
                        .w_fill()
                        .p(10)
                        .gap(8)
                        .items_center()
                        .rounded(8)
                        .bg(theme.background)
                        .children(|ui| {
                            ui.text(probe.name).w_fill().text_sm();
                            ui.text(text).text_sm().mono().text_color(color);
                        });
                }
            });
        }
    });
}

fn runtime_card(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let theme = ui.theme();
    card(ui, |ui| {
        let uptime = app.client.started_at.elapsed().as_secs();
        ui.row().w_fill().items_center().children(|ui| {
            ui.text(t(zh, "Runtime status", "运行状态"))
                .text_size(16.0)
                .font_bold();
            ui.spacer();
            ui.text(format!(
                "{} {}",
                t(zh, "Uptime", "运行时长"),
                uptime_label(uptime)
            ))
            .text_sm()
            .muted();
        });
        let memory = if app.client.latest_memory.inuse > 0 {
            format_bytes(app.client.latest_memory.inuse)
        } else {
            "—".into()
        };
        let active = app.client.connections.active_count().to_string();
        let rules = app.client.rules.len().to_string();
        ui.row().w_fill().gap(12).children(|ui| {
            if is_desktop() {
                mini_stat(ui, t(zh, "Core memory", "内核内存"), &memory);
            } else {
                // On Android Concord runs inside the UI process, so VmRSS includes UI + core.
                mini_stat(
                    ui,
                    t(zh, "App memory (incl. UI)", "进程内存(含界面)"),
                    &memory,
                );
            }
            mini_stat(ui, t(zh, "Active connections", "活跃连接"), &active);
            mini_stat(ui, t(zh, "Rules", "规则"), &rules);
        });
    });
    let _ = theme;
}

fn mini_stat(ui: &mut Ui<'_>, label: &str, value: &str) {
    let theme = ui.theme();
    ui.column().w_fill().gap(2).children(|ui| {
        ui.text(label).text_sm().muted();
        ui.text(value)
            .text_size(18.0)
            .font_bold()
            .text_color(theme.foreground);
    });
}

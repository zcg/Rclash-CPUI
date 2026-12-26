use super::{
    block, divider, dot, expiry_text, format_bytes, format_rate, global_now, health_color,
    is_builtin_outbound, profile_userinfo, status_label, t, tone_color, traffic_text, unix_now,
};
use crate::app::RclashApp;
use crate::client::{Health, ServiceProbeStatus};
use crate::theme::{chart_colors, delay_color};
use cpui::{Color, FillRule, GradientShape, IconName, Path, Rect, Sizing, StrokeStyle, Style, Ui};
use rclash_core::models::{ProxyGroup, RoutingMode};

fn is_desktop() -> bool {
    !cfg!(any(target_os = "android", target_os = "ios"))
}

fn can_run_local_core() -> bool {
    is_desktop() || cfg!(target_os = "android")
}

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    let zh = app.is_zh();
    hero(app, ui, zh, narrow);
    traffic_section(app, ui, zh, narrow);
    let stacked = narrow || ui.available_width() < 900.0;
    if stacked {
        quick_nodes(app, ui, zh);
        service_section(app, ui, zh);
        runtime_section(app, ui, zh);
    } else {
        ui.row().w_fill().gap(32).items_start().children(|ui| {
            ui.column().w(Sizing::Grow(1.55)).gap(32).children(|ui| {
                quick_nodes(app, ui, zh);
            });
            ui.column().w(Sizing::Grow(1.0)).gap(32).children(|ui| {
                service_section(app, ui, zh);
                runtime_section(app, ui, zh);
            });
        });
    }
}

fn hero(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, narrow: bool) {
    let theme = ui.theme();
    let panel = Style::column()
        .w_fill()
        .p(if narrow { 16.0 } else { 22.0 })
        .gap(16.0)
        .bg(theme.muted)
        .rounded(theme.radius_lg)
        .border(1, theme.border);

    ui.container(panel).children(|ui| {
        ui.row()
            .w_fill()
            .gap(20)
            .flex_wrap()
            .items_center()
            .children(|ui| {
                ui.column()
                    .w(Sizing::Grow(1.0))
                    .min_w(220)
                    .gap(6)
                    .children(|ui| {
                        ui.row().gap(8).items_center().children(|ui| {
                            let c = health_color(&theme, app.client.health);
                            dot(ui, c);
                            ui.text(status_label(app.client.health, zh))
                                .text_sm()
                                .font_medium();
                            if let Some(info) = &app.client.exit_ip {
                                if !info.country_code.is_empty() {
                                    ui.text("·").text_sm().muted();
                                    ui.text(&info.country_code).text_sm().mono().muted();
                                }
                            }
                        });
                        let ip = if let Some(info) = &app.client.exit_ip {
                            info.ip.clone()
                        } else if app.client.exit_ip_loading {
                            t(zh, "Looking up…", "正在获取出口…").to_owned()
                        } else {
                            t(zh, "Not fetched", "未获取").to_owned()
                        };
                        ui.row().gap(8).items_center().children(|ui| {
                            ui.text(ip)
                                .text_size(if narrow { 24.0 } else { 30.0 })
                                .font_semibold()
                                .mono()
                                .selectable();
                            if ui
                                .button("")
                                .icon(IconName::Refresh)
                                .icon_only()
                                .small()
                                .ghost()
                                .tooltip(t(zh, "Refresh exit IP", "刷新出口 IP"))
                                .loading(app.client.exit_ip_loading)
                                .clicked()
                            {
                                app.client.refresh_exit_ip();
                            }
                        });
                        if let Some(info) = &app.client.exit_ip {
                            if !info.org.is_empty() {
                                ui.text(&info.org).text_sm().muted().truncate();
                            }
                        } else if app.client.exit_ip_failed {
                            ui.text(t(zh, "Exit IP lookup failed", "出口 IP 获取失败"))
                                .text_sm()
                                .text_color(theme.danger);
                        } else {
                            ui.text(t(zh, "Exit address unavailable", "暂无出口地址"))
                                .text_sm()
                                .muted();
                        }
                    });

                ui.column()
                    .w(Sizing::Grow(1.0))
                    .min_w(260)
                    .gap(12)
                    .items_end()
                    .children(|ui| {
                        let modes = [
                            (RoutingMode::Rule, t(zh, "Rule", "规则")),
                            (RoutingMode::Global, t(zh, "Global", "全局")),
                            (RoutingMode::Direct, t(zh, "Direct", "直连")),
                        ];
                        let mut current = app.client.config.mode;
                        let enabled = app.client.capabilities.allow_runtime_config_patch
                            && app.client.backend.is_some();
                        let seg_w = ui.available_width().min(320.0);
                        let changed = ui.row().w(seg_w).children(|ui| {
                            ui.segmented(&mut current)
                                .w_fill()
                                .aria_label("Routing mode")
                                .children(|g| {
                                    for (mode, label) in modes {
                                        g.item(mode, label).disabled(!enabled);
                                    }
                                })
                        });
                        if changed && enabled && current != app.client.config.mode {
                            app.client.set_routing_mode(current);
                        }

                        ui.row()
                            .w_fill()
                            .justify_end()
                            .gap(20)
                            .flex_wrap()
                            .items_center()
                            .children(|ui| {
                                if is_desktop() {
                                    let can_sys = app.client.capabilities.can_control_sysproxy
                                        && app.client.backend.is_some();
                                    let mut sys = app.client.prefs.sysproxy_enabled;
                                    if ui
                                        .switch(&mut sys, t(zh, "System proxy", "系统代理"))
                                        .disabled(!can_sys || app.client.sysproxy_busy)
                                        .changed()
                                    {
                                        app.client.toggle_system_proxy();
                                    }
                                    if can_run_local_core() {
                                        let mut tun = app.client.prefs.tun_enabled;
                                        if ui
                                            .switch(&mut tun, t(zh, "TUN", "虚拟网卡"))
                                            .disabled(app.client.tun_busy)
                                            .changed()
                                        {
                                            app.client.toggle_tun();
                                        }
                                    }
                                }
                            });
                    });
            });

        divider(ui);

        ui.row()
            .w_fill()
            .gap(8)
            .flex_wrap()
            .items_center()
            .children(|ui| {
                ui.text(format!(
                    ":{} · {}",
                    app.client.config.mixed_port,
                    t(zh, "Mixed port", "混合端口")
                ))
                .text_sm()
                .mono()
                .muted();
                if let Some(profile) = app.client.profile_index.profiles.iter().find(|p| {
                    Some(p.id.as_str()) == app.client.profile_index.active_profile_id.as_deref()
                }) {
                    if let Some(info) = profile_userinfo(profile) {
                        let now = unix_now();
                        if let Some((txt, tone)) = expiry_text(info, now, zh) {
                            ui.text("·").text_sm().muted();
                            ui.text(format!("{} {txt}", t(zh, "Expires", "到期")))
                                .text_sm()
                                .mono()
                                .text_color(if tone == 0 {
                                    theme.muted_foreground
                                } else {
                                    tone_color(&theme, tone)
                                });
                        }
                        if let Some((txt, _, tone)) = traffic_text(info, zh) {
                            ui.text("·").text_sm().muted();
                            ui.text(txt).text_sm().mono().text_color(if tone == 0 {
                                theme.muted_foreground
                            } else {
                                tone_color(&theme, tone)
                            });
                        }
                    }
                }
                ui.spacer();
                if ui
                    .button(t(zh, "Refresh", "刷新"))
                    .icon(IconName::Refresh)
                    .outline()
                    .small()
                    .clicked()
                {
                    app.client.refresh();
                    app.client.refresh_exit_ip();
                    app.client.probe_service_statuses(None);
                }
                if is_desktop() && app.has_tray() {
                    if ui
                        .button(t(zh, "Lightweight", "轻量模式"))
                        .outline()
                        .small()
                        .icon(IconName::Moon)
                        .clicked()
                    {
                        app.client.enter_lightweight();
                        #[cfg(not(any(target_os = "android", target_os = "ios")))]
                        crate::platform::reclaim_memory();
                        #[cfg(not(any(target_os = "android", target_os = "ios")))]
                        ui.close_window();
                    }
                }
                if can_run_local_core() {
                    let connected = app.client.health == Health::Connected;
                    let busy = matches!(
                        app.client.health,
                        Health::ManagedStarting | Health::ManagedStopping
                    );
                    if connected {
                        let label = if is_desktop() {
                            t(zh, "Stop core", "停止内核")
                        } else {
                            t(zh, "Stop VPN", "停止 VPN")
                        };
                        if ui
                            .button(label)
                            .icon(IconName::Power)
                            .danger()
                            .small()
                            .disabled(busy)
                            .clicked()
                        {
                            app.client.stop_managed();
                        }
                    } else {
                        let label = if is_desktop() {
                            t(zh, "Start core", "启动内核")
                        } else {
                            t(zh, "Start VPN", "启动 VPN")
                        };
                        if ui
                            .button(label)
                            .icon(IconName::Play)
                            .primary()
                            .small()
                            .disabled(busy)
                            .clicked()
                        {
                            app.client.start_managed();
                        }
                    }
                }
            });
    });
}

fn nice_peak(raw: f32) -> f32 {
    if raw <= 1024.0 {
        return 1024.0;
    }
    let exp = raw.log10().floor();
    let base = 10f32.powf(exp);
    let frac = raw / base;
    let mult = if frac <= 1.0 {
        1.0
    } else if frac <= 2.0 {
        2.0
    } else if frac <= 5.0 {
        5.0
    } else {
        10.0
    };
    mult * base
}

fn traffic_section(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, narrow: bool) {
    let note = t(zh, "60s window", "60 秒窗口");
    block(ui, t(zh, "Live traffic", "实时流量"), note, |ui| {
        let dark = ui.theme().is_dark();
        let (up_col, down_col) = chart_colors(
            &app.client.prefs.palette,
            dark,
            &app.client.prefs.custom_theme,
        );
        // History in B/s
        let history: Vec<(f32, f32)> = app
            .client
            .traffic
            .iter()
            .map(|(u, d)| (*u as f32 * 1024.0, *d as f32 * 1024.0))
            .collect();
        let max_v = nice_peak(
            history
                .iter()
                .map(|(u, d)| u.max(*d))
                .fold(1.0_f32, f32::max),
        );

        let draw_chart = move |ui: &mut Ui<'_>| {
            ui.canvas(Sizing::FILL, 168.0).paint(move |p| {
                let (w, h) = p.size();
                let border = p.theme().border.alpha(0.6);
                for i in 0..=2 {
                    let y = (h - 1.0 - (h - 10.0) * (i as f32 / 2.0)).max(0.5);
                    p.line((0.0, y), (w, y), 1.0, border);
                }
                let n = history.len();
                if n < 2 {
                    return;
                }
                let coords = |down: bool| -> Vec<(f32, f32)> {
                    history
                        .iter()
                        .enumerate()
                        .map(|(i, pair)| {
                            let x =
                                i as f32 / (crate::client::TRAFFIC_HISTORY.max(2) - 1) as f32 * w;
                            let v = if down { pair.1 } else { pair.0 };
                            let y = h - 1.0 - (v / max_v).clamp(0.0, 1.0) * (h - 10.0);
                            (x, y)
                        })
                        .collect()
                };
                let smooth = |pts: &[(f32, f32)]| -> Path {
                    let mut path = Path::new();
                    path.move_to(pts[0].0, pts[0].1);
                    for i in 0..pts.len() - 1 {
                        let (x0, y0) = pts[i];
                        let (x1, y1) = pts[i + 1];
                        let dx = (x1 - x0) / 2.0;
                        path.cubic_to(x0 + dx, y0, x1 - dx, y1, x1, y1);
                    }
                    path
                };
                for (pts, col) in [(coords(true), down_col), (coords(false), up_col)] {
                    let mut area = smooth(&pts);
                    area.line_to(pts[pts.len() - 1].0, h);
                    area.line_to(pts[0].0, h);
                    area.close();
                    let stops = [
                        cpui::ColorStop::new(col.alpha(0.18), 0.0),
                        cpui::ColorStop::new(col.alpha(0.0), 1.0),
                    ];
                    p.fill_path_gradient(
                        &area,
                        FillRule::NonZero,
                        GradientShape::Linear(180.0),
                        &stops,
                        Rect::new(0.0, 0.0, w, h),
                    );
                    p.stroke_path(&smooth(&pts), StrokeStyle::new(1.8), col);
                }
            });
            ui.row().w_fill().justify_between().children(|ui| {
                ui.text(t(zh, "60s ago", "60 秒前")).text_sm().muted();
                ui.text(t(zh, "Now", "现在")).text_sm().muted();
            });
        };

        if narrow {
            draw_chart(ui);
            ui.row().w_fill().gap(24).children(|ui| {
                rate_stat(
                    ui,
                    zh,
                    true,
                    app.client.latest_traffic.down,
                    app.client.total_down,
                    down_col,
                );
                rate_stat(
                    ui,
                    zh,
                    false,
                    app.client.latest_traffic.up,
                    app.client.total_up,
                    up_col,
                );
            });
        } else {
            ui.row().w_fill().gap(24).items_stretch().children(|ui| {
                ui.column().w(Sizing::Grow(1.0)).gap(6).children(draw_chart);
                ui.column()
                    .w(240)
                    .px(18)
                    .gap(16)
                    .justify_center()
                    .children(|ui| {
                        rate_stat(
                            ui,
                            zh,
                            true,
                            app.client.latest_traffic.down,
                            app.client.total_down,
                            down_col,
                        );
                        divider(ui);
                        rate_stat(
                            ui,
                            zh,
                            false,
                            app.client.latest_traffic.up,
                            app.client.total_up,
                            up_col,
                        );
                    });
            });
        }
    });
}

fn rate_stat(ui: &mut Ui<'_>, zh: bool, down: bool, bps: u64, total: u64, color: Color) {
    ui.column().w_fill().gap(2).children(|ui| {
        ui.row().gap(6).items_center().children(|ui| {
            ui.icon(if down {
                IconName::ArrowDown
            } else {
                IconName::ArrowUp
            })
            .size(13)
            .text_color(color);
            ui.text(if down {
                t(zh, "Download", "下载速率")
            } else {
                t(zh, "Upload", "上传速率")
            })
            .text_sm()
            .muted();
        });
        ui.text(format_rate(bps))
            .text_size(22.0)
            .font_semibold()
            .mono()
            .tabular_nums(true)
            .text_color(color);
        ui.text(format!(
            "{} {}",
            t(zh, "Total", "累计"),
            format_bytes(total)
        ))
        .text_sm()
        .mono()
        .muted();
    });
}

fn quick_nodes(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    ui.column().w_fill().gap(14).children(|ui| {
        match app.client.config.mode {
            RoutingMode::Direct => {
                divider(ui);
                ui.text(t(zh, "Nodes", "节点选择")).font_medium();
                ui.text(t(
                    zh,
                    "Direct mode: all traffic connects directly; no proxy node or strategy group is used.",
                    "直连模式：所有流量直接连接，不经过代理节点或策略组。",
                ))
                .text_sm()
                .muted();
                return;
            }
            RoutingMode::Global => {
                quick_global_nodes(app, ui, zh);
                return;
            }
            RoutingMode::Rule => {}
        }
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
            divider(ui);
            ui.text(t(zh, "Nodes", "节点选择")).font_medium();
            ui.text(t(
                zh,
                "No proxy groups yet — start the core or connect an endpoint.",
                "暂无代理分组，请启动内核或连接端点。",
            ))
            .text_sm()
            .muted();
            return;
        };

        divider(ui);
        ui.row()
            .w_fill()
            .gap(10)
            .flex_wrap()
            .items_center()
            .children(|ui| {
                ui.text(t(zh, "Nodes", "节点选择")).font_medium();
                let options: Vec<(String, String)> = groups
                    .iter()
                    .map(|g| (g.name.clone(), g.name.clone()))
                    .collect();
                let mut selected = group.name.clone();
                if ui.select(&mut selected, &options).w(200).small().changed() {
                    app.client.proxies_group = Some(selected);
                }
                ui.spacer();
                let testing = app.client.testing_groups.contains(&group.name);
                if ui
                    .button(t(zh, "Test", "测速"))
                    .icon(IconName::Zap)
                    .outline()
                    .small()
                    .loading(testing)
                    .clicked()
                {
                    app.client.test_group_delay(group.name.clone());
                }
                if ui
                    .button(t(zh, "All", "全部"))
                    .icon_end(IconName::ChevronRight)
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
        let columns = (((avail + 12.0) / 215.0).floor() as usize).clamp(1, 4);
        for chunk in names.chunks(columns) {
            ui.row().w_fill().gap(10).children(|ui| {
                for name in chunk {
                    home_node_cell(app, ui, &group, name, zh);
                }
                for _ in chunk.len()..columns {
                    ui.container(Style::default().w_fill().h(40))
                        .children(|_| {});
                }
            });
        }
    });
}

fn home_node_cell(app: &mut RclashApp, ui: &mut Ui<'_>, group: &ProxyGroup, name: &str, _zh: bool) {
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
        theme.accent.alpha(0.14)
    } else {
        theme.surface
    };
    let hover = if selected {
        theme.accent.alpha(0.2)
    } else {
        theme.muted
    };
    let border = if selected {
        theme.accent.alpha(0.45)
    } else {
        theme.border
    };
    let fg = if selected {
        theme.accent
    } else {
        theme.foreground
    };
    let (_, resp) = ui
        .row()
        .w_fill()
        .h(40)
        .px(11)
        .gap(8)
        .items_center()
        .rounded(theme.radius)
        .bg(bg)
        .border(1, border)
        .hover(move |s| s.bg(hover))
        .children_with_response(|ui| {
            ui.text(name)
                .w_fill()
                .text_sm()
                .truncate()
                .font_medium()
                .text_color(fg);
            ui.text(delay_label(delay))
                .text_sm()
                .mono()
                .tabular_nums(true)
                .text_color(delay_color(&theme, delay));
        });
    if resp.clicked() {
        app.client.select_proxy(group.name.clone(), name.to_owned());
        if group.name == "GLOBAL" {
            app.client.notice = Some(format!("{}: {}", t(_zh, "Global node", "全局节点"), name));
        }
    }
}

fn quick_global_nodes(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    divider(ui);
    ui.row()
        .w_fill()
        .gap(10)
        .flex_wrap()
        .items_center()
        .children(|ui| {
            ui.text(t(zh, "Global node", "全局出口")).font_medium();
            ui.text(t(
                zh,
                "Global mode bypasses all strategy groups",
                "全局模式：跳过所有策略组，直接使用所选节点",
            ))
            .text_sm()
            .muted();
            ui.spacer();
            if ui
                .button(t(zh, "All", "全部"))
                .icon_end(IconName::ChevronRight)
                .ghost()
                .small()
                .clicked()
            {
                app.client.page = rclash_core::navigation::NavPage::Proxies;
            }
        });
    let now = global_now(app);
    let group_names: Vec<&str> = app
        .client
        .proxies
        .groups
        .iter()
        .map(|g| g.name.as_str())
        .collect();
    let mut names: Vec<String> = app
        .client
        .proxies
        .nodes
        .keys()
        .filter(|n| !is_builtin_outbound(n) && !group_names.contains(&n.as_str()))
        .cloned()
        .collect();
    names.sort();
    if matches!(
        app.client.prefs.proxy_sort_mode,
        rclash_core::config::ProxySortMode::DelayAsc
    ) {
        names.sort_by_key(|name| {
            app.client
                .delays
                .get(name)
                .copied()
                .flatten()
                .or_else(|| app.client.proxies.nodes.get(name).and_then(|n| n.delay))
                .unwrap_or(u32::MAX)
        });
    }
    names.truncate(8);
    if names.is_empty() {
        ui.text(t(zh, "No nodes", "暂无节点")).text_sm().muted();
        return;
    }
    let synthetic = ProxyGroup {
        name: "GLOBAL".to_owned(),
        group_type: "Selector".to_owned(),
        now,
        all: names.clone(),
        hidden: false,
        icon: String::new(),
        delay: None,
    };
    let avail = ui.available_width();
    let columns = (((avail + 12.0) / 215.0).floor() as usize).clamp(1, 4);
    for chunk in names.chunks(columns) {
        ui.row().w_fill().gap(10).children(|ui| {
            for name in chunk {
                home_node_cell(app, ui, &synthetic, name, zh);
            }
            for _ in chunk.len()..columns {
                ui.container(Style::default().w_fill().h(40))
                    .children(|_| {});
            }
        });
    }
}

fn delay_label(delay: Option<u32>) -> String {
    match delay {
        Some(ms) => format!("{ms} ms"),
        None => "—".into(),
    }
}

fn service_section(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let probes = app.client.service_probes.clone();
    let any_probing = probes
        .iter()
        .any(|p| p.status == ServiceProbeStatus::Probing);
    ui.column().w_fill().gap(10).children(|ui| {
        divider(ui);
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .children(|ui| {
                ui.text(t(zh, "Connectivity", "服务连通性")).font_medium();
                if ui
                    .button(t(zh, "Test", "测试"))
                    .icon(IconName::Refresh)
                    .ghost()
                    .small()
                    .loading(any_probing)
                    .clicked()
                {
                    app.client.probe_service_statuses(None);
                }
            });
        if probes.is_empty() {
            ui.text(t(zh, "No services configured", "暂无探测项"))
                .text_sm()
                .muted();
        }
        let cols = if ui.available_width() < 420.0 { 1 } else { 2 };
        for chunk in probes.chunks(cols) {
            ui.row().w_fill().gap(12).children(|ui| {
                for probe in chunk {
                    let theme = ui.theme();
                    let (text, color) = match probe.status {
                        ServiceProbeStatus::Idle => ("—".to_owned(), theme.muted_foreground),
                        ServiceProbeStatus::Probing => ("…".to_owned(), theme.muted_foreground),
                        ServiceProbeStatus::Ok(ms) => {
                            (format!("{ms} ms"), delay_color(&theme, Some(ms)))
                        }
                        ServiceProbeStatus::Failed => {
                            (t(zh, "Failed", "失败").to_owned(), theme.danger)
                        }
                    };
                    let id = probe.id;
                    let (_, resp) = ui
                        .row()
                        .w_fill()
                        .h(36)
                        .px(10)
                        .gap(8)
                        .items_center()
                        .rounded(theme.radius)
                        .bg(theme.surface)
                        .border(1, theme.border)
                        .hover(move |s| s.bg(theme.muted))
                        .children_with_response(|ui| {
                            ui.text(probe.name).w_fill().text_sm().truncate();
                            ui.text(text)
                                .text_sm()
                                .mono()
                                .tabular_nums(true)
                                .text_color(color);
                        });
                    if resp.clicked() {
                        app.client.probe_service_statuses(Some(id));
                    }
                }
                for _ in chunk.len()..cols {
                    ui.container(Style::default().w_fill().h(36))
                        .children(|_| {});
                }
            });
        }
    });
}

fn runtime_section(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let uptime = uptime_label(app.client.started_at.elapsed().as_secs());
    block(ui, t(zh, "Runtime", "运行状态"), &uptime, |ui| {
        ui.description_list().children(|list| {
            list.item(t(zh, "Core memory", "内核内存"))
                .text(format_bytes(app.client.latest_memory.inuse));
            list.item(t(zh, "Active connections", "活跃连接"))
                .text(app.client.connections.active_count().to_string());
            list.item(t(zh, "Loaded rules", "已加载规则"))
                .text(app.client.rules.len().to_string());
            list.item(t(zh, "Engine", "内核引擎")).text(format!(
                "{} {}",
                app.client.prefs.core_engine.display_name(),
                app.client
                    .version
                    .as_ref()
                    .map(|v| v.version.as_str())
                    .unwrap_or("")
            ));
        });
    });
}

fn uptime_label(secs: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

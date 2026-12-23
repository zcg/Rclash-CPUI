use super::{format_bytes, t};
use crate::app::RclashApp;
use crate::client::Health;
use cpui::{Rect, Sizing, Ui};
use rclash_core::models::RoutingMode;

fn is_desktop() -> bool {
    !cfg!(any(target_os = "android", target_os = "ios"))
}

fn stat(ui: &mut Ui<'_>, label: &str, value: &str) {
    let theme = ui.theme();
    ui.column()
        .w_fill()
        .p(10)
        .rounded(8)
        .bg(theme.surface)
        .gap(2)
        .children(|ui| {
            ui.text(label).text_sm().muted();
            ui.text(value).text_size(18.0).font_bold();
        });
}

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    let zh = app.is_zh();
    let theme = ui.theme();
    ui.scroll().w_fill().fill().children(|ui| {
        ui.column().w_fill().gap(12).children(|ui| {
            // Status card
            ui.column()
                .w_fill()
                .gap(8)
                .p(14)
                .rounded(10)
                .bg(theme.surface)
                .children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.heading(t(zh, "Dashboard", "概览"));
                        ui.badge(super::status_label(app.client.health, zh))
                            .primary();
                    });
                    let connected = app.client.health == Health::Connected;
                    let is_managed = app.client.capabilities.is_managed;
                    ui.row().w_fill().gap(8).children(|ui| {
                        if is_desktop() {
                            if connected && is_managed {
                                if ui.button(t(zh, "Stop core", "停止内核")).danger().clicked()
                                {
                                    app.client.stop_managed();
                                }
                            } else if ui
                                .button(t(zh, "Start managed core", "启动托管内核"))
                                .primary()
                                .clicked()
                            {
                                app.client.start_managed();
                            }
                        }
                        if ui.button(t(zh, "Refresh", "刷新")).clicked() {
                            app.client.refresh();
                        }
                    });
                    if let Some(status) = app.client.health_error.clone() {
                        ui.text(status).text_sm().text_color(theme.danger);
                    }
                });

            // Counters
            let up = format!("{}/s", format_bytes(app.client.latest_traffic.up));
            let down = format!("{}/s", format_bytes(app.client.latest_traffic.down));
            let conns = app.client.connections.active_count().to_string();
            let rules = app.client.rules.len().to_string();
            let memory = if app.client.latest_memory.inuse > 0 {
                format_bytes(app.client.latest_memory.inuse)
            } else {
                "—".into()
            };
            let cards = [
                (t(zh, "Upload", "上传"), up.as_str()),
                (t(zh, "Download", "下载"), down.as_str()),
                (t(zh, "Connections", "连接"), conns.as_str()),
                (t(zh, "Rules", "规则"), rules.as_str()),
                (t(zh, "Memory", "内存"), memory.as_str()),
            ];
            if narrow {
                ui.column().w_fill().gap(8).children(|ui| {
                    for chunk in cards.chunks(2) {
                        ui.row().w_fill().gap(8).children(|ui| {
                            for (label, value) in chunk {
                                stat(ui, label, value);
                            }
                        });
                    }
                });
            } else {
                ui.row().w_fill().gap(8).children(|ui| {
                    for (label, value) in &cards {
                        stat(ui, label, value);
                    }
                });
            }

            // Routing mode
            ui.column()
                .w_fill()
                .gap(8)
                .p(14)
                .rounded(10)
                .bg(theme.surface)
                .children(|ui| {
                    ui.text(t(zh, "Routing mode", "路由模式")).font_bold();
                    let modes = [
                        (RoutingMode::Rule, t(zh, "Rule", "规则")),
                        (RoutingMode::Global, t(zh, "Global", "全局")),
                        (RoutingMode::Direct, t(zh, "Direct", "直连")),
                    ];
                    let mut current = app.client.config.mode;
                    let enabled = app.client.capabilities.allow_runtime_config_patch
                        && app.client.backend.is_some();
                    let mut changed = false;
                    if ui
                        .segmented(&mut current)
                        .w_fill()
                        .disabled(!enabled)
                        .children(|g| {
                            for (mode, label) in modes {
                                g.item(mode, label);
                            }
                        })
                    {
                        changed = true;
                    }
                    if changed && current != app.client.config.mode {
                        app.client.set_routing_mode(current);
                    }
                });

            // Traffic chart
            ui.column()
                .w_fill()
                .gap(6)
                .p(14)
                .rounded(10)
                .bg(theme.surface)
                .children(|ui| {
                    ui.row().w_fill().gap(10).children(|ui| {
                        ui.text(t(zh, "Traffic", "流量")).font_bold();
                        ui.text(format!(
                            "↑ {}/s   ↓ {}/s",
                            format_bytes(app.client.latest_traffic.up),
                            format_bytes(app.client.latest_traffic.down)
                        ))
                        .text_sm()
                        .muted();
                    });
                    let (upload_color, download_color) = crate::theme::semantic();
                    ui.canvas(Sizing::FILL, 130.0).paint(|p| {
                        let (w, h) = p.size();
                        let accent = p.theme().accent;
                        let border = p.theme().border;
                        p.rect(Rect::new(0.0, 0.0, w, h), p.theme().background);
                        for i in 1..4 {
                            let y = h * i as f32 / 4.0;
                            p.line((0.0, y), (w, y), 1.0, border.alpha(0.5));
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
                                let x = i as f32
                                    / (super::super::client::TRAFFIC_HISTORY - 1) as f32
                                    * w;
                                let yu = h - (*up as f32 / max * (h - 6.0)).clamp(0.0, h);
                                let yd = h - (*down as f32 / max * (h - 6.0)).clamp(0.0, h);
                                if let Some((pu, pd)) = prev {
                                    p.line(pu, (x, yu), 1.6, upload_color);
                                    p.line(pd, (x, yd), 1.6, download_color);
                                }
                                prev = Some(((x, yu), (x, yd)));
                            }
                        }
                        let _ = accent;
                    });
                    ui.row().gap(12).children(|ui| {
                        ui.text(format!("■ {}", t(zh, "Upload", "上传")))
                            .text_sm()
                            .text_color(upload_color);
                        ui.text(format!("■ {}", t(zh, "Download", "下载")))
                            .text_sm()
                            .text_color(download_color);
                    });
                });

            // Secondary navigation shortcuts (also the mobile path to Connections / Rules / Logs)
            ui.row().w_fill().gap(8).children(|ui| {
                for (page, label) in [
                    (
                        rclash_core::navigation::NavPage::Connections,
                        t(zh, "Connections", "连接"),
                    ),
                    (
                        rclash_core::navigation::NavPage::Rules,
                        t(zh, "Rules", "规则"),
                    ),
                    (
                        rclash_core::navigation::NavPage::Logs,
                        t(zh, "Logs", "日志"),
                    ),
                ] {
                    if ui.button(format!("{label} →")).w_fill().clicked() {
                        app.client.page = page;
                    }
                }
            });

            // Quick proxy selection
            ui.column()
                .w_fill()
                .gap(8)
                .p(14)
                .rounded(10)
                .bg(theme.surface)
                .children(|ui| {
                    ui.text(t(zh, "Quick proxies", "快捷节点")).font_bold();
                    let groups: Vec<_> = app
                        .client
                        .proxies
                        .groups
                        .iter()
                        .filter(|g| g.is_selector() && !g.hidden && g.name != "GLOBAL")
                        .take(3)
                        .cloned()
                        .collect();
                    if groups.is_empty() {
                        ui.text(t(
                            zh,
                            "Connect to a core to see proxy groups.",
                            "连接内核后显示代理分组。",
                        ))
                        .text_sm()
                        .muted();
                    }
                    for group in groups {
                        ui.column().w_fill().gap(4).children(|ui| {
                            ui.text(format!("{} · {}", group.name, group.now))
                                .text_sm()
                                .muted();
                            for chunk in group.all.iter().take(12).collect::<Vec<_>>().chunks(3) {
                                ui.row().w_fill().gap(6).children(|ui| {
                                    for node in chunk {
                                        let selected = **node == group.now;
                                        let button = ui.button(*node).w_fill().small();
                                        let clicked = if selected {
                                            button.primary().clicked()
                                        } else {
                                            button.outline().clicked()
                                        };
                                        if clicked {
                                            app.client
                                                .select_proxy(group.name.clone(), (*node).clone());
                                        }
                                    }
                                });
                            }
                        });
                    }
                });
        });
    });
}

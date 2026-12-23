use super::t;
use crate::app::RclashApp;
use cpui::Ui;
use rclash_core::models::ProxyGroup;

fn delay_text(delay: Option<u32>) -> String {
    match delay {
        Some(ms) => format!("{ms} ms"),
        None => "—".into(),
    }
}

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let zh = app.is_zh();
    let theme = ui.theme();
    if app.client.backend.is_none() {
        ui.column().w_fill().p(16).gap(8).children(|ui| {
            ui.empty(t(zh, "No core connected", "未连接内核"));
            ui.text(t(
                zh,
                "Start the managed core or configure an endpoint in Profiles.",
                "请在“配置”中启动托管内核或配置端点。",
            ))
            .text_sm()
            .muted();
            if ui
                .button(t(zh, "Open Profiles", "前往配置"))
                .primary()
                .clicked()
            {
                app.client.page = rclash_core::navigation::NavPage::Profiles;
            }
        });
        return;
    }

    ui.row().w_fill().gap(8).items_center().children(|ui| {
        ui.text_input(&mut app.client.proxies_search)
            .placeholder(t(zh, "Search nodes...", "搜索节点..."))
            .w_fill();
        if ui.button(t(zh, "Refresh", "刷新")).clicked() {
            app.client.refresh();
        }
    });

    let groups: Vec<ProxyGroup> = app.client.proxies.groups.clone();
    if groups.is_empty() {
        ui.empty(t(zh, "No proxy groups", "暂无代理分组"));
        return;
    }
    if app.client.proxies_group.is_none() {
        app.client.proxies_group = groups.first().map(|g| g.name.clone());
    }
    ui.scroll().w_fill().fill().children(|ui| {
        ui.column().w_fill().gap(10).children(|ui| {
            // Group chips
            ui.row().w_fill().gap(6).children(|ui| {
                let mut selected = app.client.proxies_group.clone().unwrap_or_default();
                for group in groups.iter().filter(|g| !g.hidden) {
                    let is_current = selected == group.name;
                    let button = ui.button(group.name.clone()).small();
                    let clicked = if is_current {
                        button.primary().clicked()
                    } else {
                        button.outline().clicked()
                    };
                    if clicked {
                        selected = group.name.clone();
                    }
                }
                if app.client.proxies_group.as_deref() != Some(selected.as_str()) {
                    app.client.proxies_group = Some(selected);
                }
            });

            let Some(group) = groups
                .iter()
                .find(|g| Some(g.name.as_str()) == app.client.proxies_group.as_deref())
                .cloned()
            else {
                return;
            };

            ui.column()
                .w_fill()
                .gap(10)
                .p(14)
                .rounded(10)
                .bg(theme.surface)
                .children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.heading(&group.name);
                        ui.text(format!("{} · {}", group.group_type, group.now))
                            .text_sm()
                            .muted();
                        let testing = app.client.testing_groups.contains(&group.name);
                        let label = if testing {
                            t(zh, "Testing...", "测速中...").to_owned()
                        } else {
                            t(zh, "Test group", "测速分组").to_owned()
                        };
                        if ui.button(label).small().loading(testing).clicked() {
                            app.client.test_group_delay(group.name.clone());
                        }
                    });

                    let query = app.client.proxies_search.trim().to_lowercase();
                    let nodes: Vec<(String, String, bool, Option<u32>)> = group
                        .all
                        .iter()
                        .filter(|name| query.is_empty() || name.to_lowercase().contains(&query))
                        .map(|name| {
                            let node = app.client.proxies.nodes.get(name);
                            let kind = node.map(|n| n.node_type.clone()).unwrap_or_default();
                            let alive = node.map(|n| n.alive).unwrap_or(true);
                            let delay = app
                                .client
                                .delays
                                .get(name)
                                .copied()
                                .flatten()
                                .or_else(|| node.and_then(|n| n.delay));
                            (name.clone(), kind, alive, delay)
                        })
                        .collect();

                    if group.is_selector() {
                        ui.column().w_fill().gap(4).children(|ui| {
                            for (name, kind, alive, delay) in nodes {
                                let is_now = name == group.now;
                                ui.row()
                                    .w_fill()
                                    .gap(8)
                                    .items_center()
                                    .p(8)
                                    .rounded(6)
                                    .bg(if is_now {
                                        theme.muted
                                    } else {
                                        theme.background
                                    })
                                    .children(|ui| {
                                        let title = if kind.is_empty() {
                                            name.clone()
                                        } else {
                                            format!("{name}  [{kind}]")
                                        };
                                        if ui.button(title).ghost().w_fill().clicked() {
                                            app.client
                                                .select_proxy(group.name.clone(), name.clone());
                                        }
                                        if is_now {
                                            ui.badge(t(zh, "Active", "当前")).primary();
                                        }
                                        if !alive {
                                            ui.badge(t(zh, "Offline", "不可用")).danger();
                                        }
                                        ui.text(delay_text(delay)).text_sm().mono();
                                        let testing = app.client.testing_nodes.contains(&name);
                                        if ui.button("⚡").small().loading(testing).clicked() {
                                            app.client.test_node_delay(name.clone());
                                        }
                                    });
                            }
                        });
                    } else {
                        ui.text(t(
                            zh,
                            "Automatic group (URLTest / Fallback / LoadBalance)",
                            "自动策略组（URLTest / Fallback / LoadBalance）",
                        ))
                        .text_sm()
                        .muted();
                        ui.column().w_fill().gap(4).children(|ui| {
                            for (name, _kind, _alive, delay) in nodes {
                                ui.row().w_fill().gap(8).p(6).items_center().children(|ui| {
                                    ui.text(if name == group.now {
                                        format!("★ {name}")
                                    } else {
                                        name
                                    })
                                    .w_fill();
                                    ui.text(delay_text(delay)).text_sm().mono();
                                });
                            }
                        });
                    }
                });

            if !app.client.proxy_providers.is_empty() {
                ui.column()
                    .w_fill()
                    .gap(6)
                    .p(14)
                    .rounded(10)
                    .bg(theme.surface)
                    .children(|ui| {
                        ui.text(t(zh, "Proxy providers", "代理提供者")).font_bold();
                        let providers = app.client.proxy_providers.clone();
                        for provider in providers {
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                ui.text(format!(
                                    "{} ({} nodes)",
                                    provider.name, provider.proxy_count
                                ))
                                .w_fill();
                                if ui.button(t(zh, "Refresh", "刷新")).small().clicked() {
                                    app.client.refresh_proxy_provider(provider.name.clone());
                                }
                            });
                        }
                    });
            }
        });
    });
}

use super::{card, t};
use crate::app::RclashApp;
use cpui::{Color, Theme, Ui};
use rclash_core::config::ProxySortMode;
use rclash_core::models::ProxyGroup;

fn delay_color(theme: Theme, delay: Option<u32>) -> Color {
    match delay {
        Some(ms) if ms < 150 => theme.success,
        Some(ms) if ms < 400 => theme.warning,
        Some(_) => theme.danger,
        None => theme.muted_foreground,
    }
}

fn delay_text(delay: Option<u32>) -> String {
    match delay {
        Some(ms) => format!("{ms} ms"),
        None => "—".into(),
    }
}

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let zh = app.is_zh();
    if app.client.backend.is_none() {
        card(ui, |ui| {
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

    ui.row().w_fill().gap(10).items_center().children(|ui| {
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
        app.client.proxies_group = groups
            .iter()
            .find(|g| !g.hidden && g.name != "GLOBAL")
            .or_else(|| groups.first())
            .map(|g| g.name.clone());
    }
    ui.scroll().w_fill().fill().children(|ui| {
        ui.column().w_fill().gap(16).children(|ui| {
            ui.row().w_fill().gap(8).flex_wrap().children(|ui| {
                let mut selected = app.client.proxies_group.clone().unwrap_or_default();
                for group in groups.iter().filter(|g| !g.hidden) {
                    let is_current = selected == group.name;
                    if group_chip(ui, &group.name, is_current) {
                        selected = group.name.clone();
                    }
                }
                if app.client.proxies_group.as_deref() != Some(selected.as_str()) {
                    app.client.proxies_group = Some(selected);
                }
            });
            ui.row().w_fill().gap(10).items_center().children(|ui| {
                ui.text(t(zh, "Sort", "排序")).text_sm().muted();
                let mut sort_index = match app.client.prefs.proxy_sort_mode {
                    ProxySortMode::Default => 0usize,
                    ProxySortMode::DelayAsc => 1,
                    ProxySortMode::NameAsc => 2,
                };
                let mut changed = false;
                ui.row().w(260.0).children(|ui| {
                    changed = ui.segmented(&mut sort_index).w_fill().children(|g| {
                        g.item(0usize, t(zh, "Default", "默认"));
                        g.item(1usize, t(zh, "Latency", "延迟"));
                        g.item(2usize, t(zh, "Name", "名称"));
                    });
                });
                if changed {
                    app.client.prefs.proxy_sort_mode = match sort_index {
                        1 => ProxySortMode::DelayAsc,
                        2 => ProxySortMode::NameAsc,
                        _ => ProxySortMode::Default,
                    };
                    app.client.save_prefs();
                }
                let before = app.client.prefs.hide_unavailable_proxies;
                ui.switch(
                    &mut app.client.prefs.hide_unavailable_proxies,
                    t(zh, "Hide unavailable", "隐藏不可用"),
                );
                if app.client.prefs.hide_unavailable_proxies != before {
                    app.client.save_prefs();
                }
            });

            let Some(group) = groups
                .iter()
                .find(|g| Some(g.name.as_str()) == app.client.proxies_group.as_deref())
                .cloned()
            else {
                return;
            };

            card(ui, |ui| {
                let theme = ui.theme();
                ui.row().w_fill().gap(12).items_center().children(|ui| {
                    ui.text(&group.name).text_size(18.0).font_bold();
                    ui.text(format!("{} · {}", group.group_type, group.now))
                        .text_sm()
                        .muted();
                    ui.spacer();
                    let testing = app.client.testing_groups.contains(&group.name);
                    if ui
                        .button(if testing {
                            t(zh, "Testing...", "测速中...")
                        } else {
                            t(zh, "Test group", "测速分组")
                        })
                        .small()
                        .outline()
                        .loading(testing)
                        .clicked()
                    {
                        app.client.test_group_delay(group.name.clone());
                    }
                });

                let query = app.client.proxies_search.trim().to_lowercase();
                let mut nodes: Vec<(String, String, bool, Option<u32>)> = group
                    .all
                    .iter()
                    .filter(|name| query.is_empty() || name.to_lowercase().contains(&query))
                    .filter(|name| {
                        !app.client.prefs.hide_unavailable_proxies
                            || name.as_str() == group.now
                            || app.client.proxies.nodes.get(*name).is_none_or(|n| n.alive)
                    })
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
                match app.client.prefs.proxy_sort_mode {
                    ProxySortMode::DelayAsc => {
                        nodes.sort_by_key(|(_, _, _, delay)| delay.unwrap_or(u32::MAX))
                    }
                    ProxySortMode::NameAsc => nodes.sort_by(|a, b| a.0.cmp(&b.0)),
                    ProxySortMode::Default => {}
                }

                let avail = ui.available_width();
                let columns = (((avail + 10.0) / 240.0).floor() as usize).clamp(1, 6);
                if group.is_selector() {
                    for chunk in nodes.chunks(columns) {
                        ui.row().w_fill().gap(10).children(|ui| {
                            for (name, kind, alive, delay) in chunk {
                                node_card(app, ui, &group, name, kind, *alive, *delay, zh, theme);
                            }
                        });
                    }
                } else {
                    ui.text(t(
                        zh,
                        "Automatic group (URLTest / Fallback / LoadBalance)",
                        "自动策略组（URLTest / Fallback / LoadBalance）",
                    ))
                    .text_sm()
                    .muted();
                    for chunk in nodes.chunks(columns) {
                        ui.row().w_fill().gap(10).children(|ui| {
                            for (name, _kind, _alive, delay) in chunk {
                                ui.row()
                                    .w_fill()
                                    .p(12)
                                    .gap(8)
                                    .items_center()
                                    .rounded(10)
                                    .bg(theme.background)
                                    .bordered()
                                    .children(|ui| {
                                        ui.text(if *name == group.now {
                                            format!("★ {name}")
                                        } else {
                                            name.clone()
                                        })
                                        .w_fill();
                                        ui.text(delay_text(*delay))
                                            .text_sm()
                                            .mono()
                                            .text_color(delay_color(theme, *delay));
                                    });
                            }
                        });
                    }
                }
            });

            if !app.client.proxy_providers.is_empty() {
                card(ui, |ui| {
                    ui.text(t(zh, "Proxy providers", "代理提供者"))
                        .text_size(16.0)
                        .font_bold();
                    let providers = app.client.proxy_providers.clone();
                    for provider in providers {
                        ui.row().w_fill().gap(10).items_center().children(|ui| {
                            ui.text(format!(
                                "{} ({} nodes)",
                                provider.name, provider.proxy_count
                            ))
                            .w_fill();
                            if ui
                                .button(t(zh, "Refresh", "刷新"))
                                .small()
                                .outline()
                                .clicked()
                            {
                                app.client.refresh_proxy_provider(provider.name.clone());
                            }
                        });
                    }
                });
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn node_card(
    app: &mut RclashApp,
    ui: &mut Ui<'_>,
    group: &ProxyGroup,
    name: &str,
    kind: &str,
    alive: bool,
    delay: Option<u32>,
    zh: bool,
    theme: Theme,
) {
    let selected = name == group.now;
    let bg = if selected {
        theme.accent.alpha(0.20)
    } else {
        theme.background
    };
    let hover = theme.accent.alpha(0.14);
    let active = theme.accent.alpha(0.28);
    let title_color = if selected {
        theme.accent
    } else {
        theme.foreground
    };
    ui.row().w_fill().gap(8).items_center().children(|ui| {
        let (_, resp) = ui
            .row()
            .w_fill()
            .p(12)
            .gap(10)
            .items_center()
            .rounded(10)
            .bg(bg)
            .bordered()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(active))
            .children_with_response(|ui| {
                ui.column().w_fill().gap(2).children(|ui| {
                    ui.text(name).text_color(title_color);
                    if !kind.is_empty() {
                        ui.text(kind).text_sm().muted();
                    }
                });
                if !alive {
                    ui.badge(t(zh, "Offline", "不可用")).danger();
                }
                ui.text(delay_text(delay))
                    .text_sm()
                    .mono()
                    .text_color(delay_color(theme, delay));
            });
        if resp.clicked() {
            app.client.select_proxy(group.name.clone(), name.to_owned());
        }
        let testing = app.client.testing_nodes.contains(name);
        if ui.button("⚡").small().outline().loading(testing).clicked() {
            app.client.test_node_delay(name.to_owned());
        }
    });
}

fn group_chip(ui: &mut Ui<'_>, label: &str, selected: bool) -> bool {
    let theme = ui.theme();
    let bg = if selected {
        theme.accent
    } else {
        theme.background
    };
    let fg = if selected {
        theme.accent_foreground
    } else {
        theme.foreground
    };
    let hover = if selected {
        theme.accent_hover
    } else {
        theme.accent.alpha(0.14)
    };
    let active = if selected {
        theme.accent_active
    } else {
        theme.accent.alpha(0.28)
    };
    let (_, resp) = ui
        .row()
        .px(14)
        .py(7)
        .items_center()
        .rounded(999)
        .bg(bg)
        .bordered()
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(active))
        .children_with_response(|ui| {
            ui.text(label).text_sm().text_color(fg);
        });
    resp.clicked()
}

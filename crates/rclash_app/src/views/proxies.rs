use super::{global_now, is_builtin_outbound, t};
use crate::app::RclashApp;
use crate::theme::delay_color;
use cpui::{IconName, Style, Ui};
use rclash_core::config::{ProxySortMode, ProxyViewMode};
use rclash_core::models::{ProxyGroup, ProxyProvider, RoutingMode};

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let zh = app.is_zh();
    if app.client.backend.is_none() && app.client.proxies.groups.is_empty() {
        empty_proxies(app, ui, zh);
        return;
    }

    if app.client.config.mode == RoutingMode::Direct {
        direct_mode_notice(app, ui, zh);
        return;
    }

    toolbar(app, ui, zh);

    if app.client.config.mode == RoutingMode::Global {
        render_all_nodes(app, ui, zh);
        let providers = real_providers(app);
        if !providers.is_empty() {
            provider_section(app, ui, zh, &providers);
        }
        return;
    }

    let groups: Vec<ProxyGroup> = app
        .client
        .proxies
        .groups
        .iter()
        .filter(|g| !g.hidden)
        .cloned()
        .collect();
    if groups.is_empty() {
        ui.empty(t(zh, "No proxy groups", "暂无代理分组"));
        return;
    }
    if !groups
        .iter()
        .any(|g| Some(&g.name) == app.client.proxies_group.as_ref())
    {
        app.client.proxies_group = groups.first().map(|g| g.name.clone());
    }

    // Group selector strip (hairline-bordered chips in a horizontal scroll strip)
    let current = app.client.proxies_group.clone().unwrap_or_default();
    let chip_theme = ui.theme();
    ui.scroll().flex_row().w_fill().children(|ui| {
        ui.row().gap(6).py(2).children(|ui| {
            for group in &groups {
                let selected = group.name == current;
                let bg = if selected {
                    chip_theme.accent.alpha(0.15)
                } else {
                    chip_theme.surface
                };
                let fg = if selected {
                    chip_theme.accent
                } else {
                    chip_theme.foreground
                };
                let border = if selected {
                    chip_theme.accent.alpha(0.45)
                } else {
                    chip_theme.border
                };
                let hover = if selected {
                    chip_theme.accent.alpha(0.2)
                } else {
                    chip_theme.muted
                };
                let label = if group.is_selector() {
                    group.name.clone()
                } else {
                    format!("{} · {}", group.name, group.group_type)
                };
                let ((), resp) = ui
                    .row()
                    .h(28)
                    .px(10)
                    .items_center()
                    .gap(6)
                    .rounded(chip_theme.radius)
                    .bg(bg)
                    .border(1, border)
                    .hover(move |s| s.bg(hover))
                    .children_with_response(|ui| {
                        ui.text(label).text_sm().font_medium().text_color(fg);
                    });
                if resp.clicked() {
                    app.client.proxies_group = Some(group.name.clone());
                }
            }
        });
    });

    let Some(group) = groups
        .iter()
        .find(|g| g.name == app.client.proxies_group.as_deref().unwrap_or(""))
        .cloned()
    else {
        return;
    };

    // Group summary bar
    ui.row()
        .w_fill()
        .gap(10)
        .flex_wrap()
        .items_center()
        .children(|ui| {
            ui.text(&group.name).font_semibold();
            ui.text(format!("{} · {}", group.group_type, group.now))
                .text_sm()
                .muted()
                .truncate();
            ui.spacer();
            ui.text(format!("{}", group.all.len()))
                .text_sm()
                .mono()
                .muted();
            let testing = app.client.testing_groups.contains(&group.name);
            if ui
                .button(t(zh, "Test group", "测速分组"))
                .icon(IconName::Zap)
                .outline()
                .small()
                .loading(testing)
                .clicked()
            {
                app.client.test_group_delay(group.name.clone());
            }
        });

    // Node list virtualized so thousands of proxies cost only visible rows.
    let query = app.client.proxies_search.trim().to_lowercase();
    let mut nodes: Vec<NodeEntry> = group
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
            NodeEntry {
                name: name.clone(),
                kind,
                alive,
                delay,
            }
        })
        .collect();
    match app.client.prefs.proxy_sort_mode {
        ProxySortMode::DelayAsc => nodes.sort_by_key(|n| n.delay.unwrap_or(u32::MAX)),
        ProxySortMode::NameAsc => nodes.sort_by(|a, b| a.name.cmp(&b.name)),
        ProxySortMode::Default => {}
    }

    let is_selector = group.is_selector();
    if is_selector && nodes.is_empty() {
        ui.column().w_fill().fill().center().children(|ui| {
            ui.empty(t(zh, "No matching nodes", "没有匹配的节点"));
        });
    } else if matches!(app.client.prefs.proxy_view_mode, ProxyViewMode::List) || !is_selector {
        render_list_mode(app, ui, zh, &group, &nodes, is_selector);
    } else {
        render_grid_mode(app, ui, zh, &group, &nodes);
    }

    // Concord/Mihomo always returns a synthetic `default` provider that bundles inline
    // nodes plus every strategy group; it is not a subscription and cannot be refreshed, so
    // only real proxy-providers (HTTP/File subscriptions) are worth showing here.
    let providers = real_providers(app);
    if !providers.is_empty() {
        provider_section(app, ui, zh, &providers);
    }
}

/// Real proxy-providers from the profile; the synthetic `default` entry that Concord/Mihomo
/// bundles (inline nodes plus every strategy group) is not a subscription and is skipped.
fn real_providers(app: &RclashApp) -> Vec<ProxyProvider> {
    app.client
        .proxy_providers
        .iter()
        .filter(|p| p.name != "default")
        .cloned()
        .collect()
}

/// Deduplicated leaf proxy nodes from the live snapshot (inline + provider nodes), excluding
/// strategy groups and built-in outbounds. Names are map keys, so duplicates collapse.
fn all_proxy_nodes(app: &RclashApp) -> Vec<NodeEntry> {
    let group_names: Vec<&str> = app
        .client
        .proxies
        .groups
        .iter()
        .map(|g| g.name.as_str())
        .collect();
    let mut entries: Vec<NodeEntry> = app
        .client
        .proxies
        .nodes
        .values()
        .filter(|n| !is_builtin_outbound(&n.name) && !group_names.contains(&n.name.as_str()))
        .map(|n| NodeEntry {
            name: n.name.clone(),
            kind: n.node_type.clone(),
            alive: n.alive,
            delay: app
                .client
                .delays
                .get(&n.name)
                .copied()
                .flatten()
                .or(n.delay),
        })
        .collect();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    entries
}

fn global_pick_notice(zh: bool, node: &str) -> String {
    format!("{}: {}", t(zh, "Global node", "全局节点"), node)
}

fn render_all_nodes(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let now = global_now(app);
    let query = app.client.proxies_search.trim().to_lowercase();
    let mut nodes: Vec<NodeEntry> = all_proxy_nodes(app)
        .into_iter()
        .filter(|n| query.is_empty() || n.name.to_lowercase().contains(&query))
        .filter(|n| !app.client.prefs.hide_unavailable_proxies || n.name == now || n.alive)
        .collect();
    match app.client.prefs.proxy_sort_mode {
        ProxySortMode::DelayAsc => nodes.sort_by_key(|n| n.delay.unwrap_or(u32::MAX)),
        ProxySortMode::NameAsc => nodes.sort_by(|a, b| a.name.cmp(&b.name)),
        ProxySortMode::Default => {}
    }

    ui.row()
        .w_fill()
        .gap(10)
        .items_center()
        .flex_wrap()
        .children(|ui| {
            ui.text(format!(
                "{} {}",
                nodes.len(),
                t(zh, "deduplicated nodes", "个去重节点")
            ))
            .text_sm()
            .mono()
            .muted();
            ui.text(format!(
                "{}: {}",
                t(zh, "Global node", "全局节点"),
                if now.is_empty() { "—" } else { now.as_str() }
            ))
            .text_sm()
            .mono()
            .muted();
            ui.spacer();
            ui.badge(t(zh, "Global mode", "全局模式")).success();
        });
    ui.text(t(
        zh,
        "Picking a node here sets the GLOBAL target: traffic skips every strategy group and uses it directly.",
        "点选节点即设为 GLOBAL 全局出口：流量会跳过所有策略组，直接使用该节点。",
    ))
    .text_sm()
    .muted();

    if nodes.is_empty() {
        ui.column().w_fill().fill().center().children(|ui| {
            ui.empty(t(zh, "No matching nodes", "没有匹配的节点"));
        });
        return;
    }
    let synthetic = ProxyGroup {
        name: "GLOBAL".to_owned(),
        group_type: "Selector".to_owned(),
        now,
        all: nodes.iter().map(|n| n.name.clone()).collect(),
        hidden: false,
        icon: String::new(),
        delay: None,
    };
    if matches!(app.client.prefs.proxy_view_mode, ProxyViewMode::List) {
        render_list_mode(app, ui, zh, &synthetic, &nodes, true);
    } else {
        render_grid_mode(app, ui, zh, &synthetic, &nodes);
    }
}

fn direct_mode_notice(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let enabled = app.client.session_can_change_mode();
    ui.column().w_fill().fill().center().gap(10).children(|ui| {
        ui.text(t(zh, "Direct mode", "直连模式")).font_semibold();
        ui.text(t(
            zh,
            "All traffic connects directly; no proxy node or strategy group is used.",
            "当前所有流量直接连接，不经过任何代理节点或策略组。",
        ))
        .text_sm()
        .muted();
        ui.row().gap(8).children(|ui| {
            if ui
                .button(t(zh, "Switch to Rule mode", "切换到规则模式"))
                .outline()
                .small()
                .disabled(!enabled)
                .clicked()
            {
                app.client.set_routing_mode(RoutingMode::Rule);
            }
            if ui
                .button(t(zh, "Switch to Global mode", "切换到全局模式"))
                .outline()
                .small()
                .disabled(!enabled)
                .clicked()
            {
                app.client.set_routing_mode(RoutingMode::Global);
            }
        });
    });
}

struct NodeEntry {
    name: String,
    kind: String,
    alive: bool,
    delay: Option<u32>,
}

fn toolbar(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let narrow = ui.available_width() < 640.0;
    if narrow {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.client.proxies_search)
                .placeholder(t(zh, "Filter nodes…", "搜索节点…"))
                .icon(IconName::Search)
                .clearable()
                .w_fill();
            refresh_button(app, ui, zh);
        });
        ui.row().w_fill().children(|ui| {
            sort_segmented(app, ui, zh, true);
        });
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            hide_switch(app, ui, zh);
            ui.spacer();
            view_segmented(app, ui, zh);
        });
    } else {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.client.proxies_search)
                .placeholder(t(zh, "Filter nodes…", "搜索节点…"))
                .icon(IconName::Search)
                .clearable()
                .w_fill();
            sort_segmented(app, ui, zh, false);
            hide_switch(app, ui, zh);
            view_segmented(app, ui, zh);
            refresh_button(app, ui, zh);
        });
    }
}

fn sort_segmented(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, fill: bool) {
    let mut sort_index = match app.client.prefs.proxy_sort_mode {
        ProxySortMode::Default => 0usize,
        ProxySortMode::DelayAsc => 1,
        ProxySortMode::NameAsc => 2,
    };
    let before_sort = sort_index;
    let w = if fill { ui.available_width() } else { 220.0 };
    ui.row().w(w).children(|ui| {
        ui.segmented(&mut sort_index)
            .small()
            .w_fill()
            .aria_label("Sort")
            .children(|g| {
                g.item(0usize, t(zh, "Default", "默认"));
                g.item(1usize, t(zh, "Delay", "延迟"));
                g.item(2usize, t(zh, "Name", "名称"));
            });
    });
    if sort_index != before_sort {
        app.client.prefs.proxy_sort_mode = match sort_index {
            1 => ProxySortMode::DelayAsc,
            2 => ProxySortMode::NameAsc,
            _ => ProxySortMode::Default,
        };
        app.client.save_prefs();
    }
}

fn hide_switch(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let before_hide = app.client.prefs.hide_unavailable_proxies;
    ui.switch(
        &mut app.client.prefs.hide_unavailable_proxies,
        t(zh, "Available only", "仅可用"),
    );
    if app.client.prefs.hide_unavailable_proxies != before_hide {
        app.client.save_prefs();
    }
}

fn view_segmented(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let mut view = match app.client.prefs.proxy_view_mode {
        ProxyViewMode::Grid => 0usize,
        ProxyViewMode::List => 1usize,
    };
    let vc = ui
        .segmented(&mut view)
        .small()
        .aria_label("View")
        .children(|g| {
            g.item(0usize, "")
                .icon(IconName::Modules)
                .icon_only()
                .tooltip(t(zh, "Grid view", "网格视图"));
            g.item(1usize, "")
                .icon(IconName::List)
                .icon_only()
                .tooltip(t(zh, "List view", "列表视图"));
        });
    if vc {
        app.client.prefs.proxy_view_mode = if view == 1 {
            ProxyViewMode::List
        } else {
            ProxyViewMode::Grid
        };
        app.client.save_prefs();
    }
}

fn refresh_button(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    if ui
        .button("")
        .icon(IconName::Refresh)
        .icon_only()
        .outline()
        .small()
        .tooltip(t(zh, "Refresh", "刷新"))
        .clicked()
    {
        app.client.refresh();
    }
}

fn empty_proxies(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    ui.column().w_fill().fill().center().gap(12).children(|ui| {
        ui.empty(t(
            zh,
            "Connect a core or endpoint to see proxies",
            "启动内核或连接端点后显示代理节点",
        ));
        ui.row().gap(8).children(|ui| {
            if ui
                .button(t(zh, "Open Profiles", "前往配置"))
                .primary()
                .clicked()
            {
                app.client.page = rclash_core::navigation::NavPage::Profiles;
            }
            if ui.button(t(zh, "Retry", "重试")).outline().clicked() {
                app.client.refresh();
            }
        });
    });
}

fn render_grid_mode(
    app: &mut RclashApp,
    ui: &mut Ui<'_>,
    zh: bool,
    group: &ProxyGroup,
    nodes: &[NodeEntry],
) {
    let avail = ui.available_width();
    let cols = (((avail + 10.0) / 236.0).floor() as usize).clamp(1, 6);
    let row_count = nodes.len().div_ceil(cols);
    let group_name = group.name.clone();
    ui.list(row_count)
        .row_height(50)
        .h_fill()
        .scrollbar_gutter()
        .show(move |ui, r| {
            ui.row().w_fill().h_fill().gap(8).px(2).children(|ui| {
                for c in 0..cols {
                    let idx = r * cols + c;
                    if idx >= nodes.len() {
                        ui.container(Style::default().w_fill().h(44))
                            .children(|_| {});
                        continue;
                    }
                    let node = &nodes[idx];
                    ui.row().w_fill().gap(4).items_center().children(|ui| {
                        let is_now = group.now == node.name;
                        let _ = &group_name;
                        let theme = ui.theme();
                        let bg = if is_now {
                            theme.accent.alpha(0.14)
                        } else {
                            theme.surface
                        };
                        let hover = if is_now {
                            theme.accent.alpha(0.2)
                        } else {
                            theme.muted
                        };
                        let border = if is_now {
                            theme.accent.alpha(0.5)
                        } else {
                            theme.border
                        };
                        let fg = if is_now {
                            theme.accent
                        } else {
                            theme.foreground
                        };
                        let name = node.name.clone();
                        let kind = node.kind.clone();
                        let delay = node.delay;
                        let alive = node.alive;
                        let (_, resp) = ui
                            .row()
                            .w_fill()
                            .h(44)
                            .px(11)
                            .gap(8)
                            .items_center()
                            .rounded(theme.radius)
                            .bg(bg)
                            .border(1, border)
                            .hover(move |s| s.bg(hover))
                            .children_with_response(|ui| {
                                ui.column().w_fill().gap(1).children(|ui| {
                                    ui.text(&name)
                                        .text_sm()
                                        .truncate()
                                        .text_color(fg)
                                        .font_medium();
                                    ui.text(if kind.is_empty() {
                                        "Proxy".to_owned()
                                    } else {
                                        kind
                                    })
                                    .text_sm()
                                    .muted()
                                    .truncate();
                                });
                                if !alive {
                                    ui.badge(t(zh, "Down", "离线")).danger();
                                } else {
                                    ui.text(delay_text(delay))
                                        .text_sm()
                                        .mono()
                                        .tabular_nums(true)
                                        .text_color(delay_color(&theme, delay));
                                }
                            });
                        if resp.clicked() {
                            app.client
                                .select_proxy(group_name.clone(), node.name.clone());
                            if group_name == "GLOBAL" {
                                app.client.notice = Some(global_pick_notice(zh, &node.name));
                            }
                        }
                        let testing = app.client.testing_nodes.contains(&node.name);
                        if ui
                            .button("")
                            .icon(IconName::Zap)
                            .icon_only()
                            .ghost()
                            .small()
                            .tooltip(t(zh, "Test delay", "测试延迟"))
                            .loading(testing)
                            .clicked()
                        {
                            app.client.test_node_delay(node.name.clone());
                        }
                    });
                }
            });
        });
}

fn render_list_mode(
    app: &mut RclashApp,
    ui: &mut Ui<'_>,
    zh: bool,
    group: &ProxyGroup,
    nodes: &[NodeEntry],
    selectable: bool,
) {
    let count = nodes.len();
    let group_name = group.name.clone();
    let current_now = group.now.clone();
    ui.list(count)
        .row_height(if selectable { 36 } else { 32 })
        .h_fill()
        .bordered()
        .rounded_md()
        .scrollbar_gutter()
        .show(move |ui, i| {
            let node = &nodes[i];
            let is_now = node.name == current_now;
            let theme = ui.theme();
            if !selectable {
                ui.row()
                    .w_fill()
                    .h_fill()
                    .px(10)
                    .gap(10)
                    .items_center()
                    .children(|ui| {
                        if is_now {
                            ui.icon(IconName::Check).size(13).text_color(theme.accent);
                        } else {
                            ui.container(Style::default().size(13, 13)).children(|_| {});
                        }
                        ui.text(&node.name).w_fill().text_sm().truncate();
                        ui.text(&node.kind).text_sm().muted();
                        ui.text(delay_text(node.delay))
                            .w(72)
                            .text_sm()
                            .mono()
                            .text_color(delay_color(&theme, node.delay));
                    });
                return;
            }
            let bg = if is_now {
                theme.accent.alpha(0.12)
            } else {
                theme.surface
            };
            let hover = theme.muted;
            let fg = if is_now {
                theme.accent
            } else {
                theme.foreground
            };
            ui.row()
                .w_fill()
                .h_fill()
                .gap(8)
                .items_center()
                .bg(bg)
                .children(|ui| {
                    let name = node.name.clone();
                    let kind = node.kind.clone();
                    let delay = node.delay;
                    let alive = node.alive;
                    let (_, resp) = ui
                        .row()
                        .w_fill()
                        .h_fill()
                        .px(10)
                        .gap(10)
                        .items_center()
                        .hover(move |s| s.bg(hover))
                        .children_with_response(|ui| {
                            if is_now {
                                ui.icon(IconName::Check).size(13).text_color(theme.accent);
                            } else {
                                ui.container(Style::default().size(13, 13)).children(|_| {});
                            }
                            ui.text(&name)
                                .w_fill()
                                .text_sm()
                                .truncate()
                                .text_color(fg)
                                .font_medium();
                            ui.text(kind).text_sm().mono().muted().w(90).truncate();
                            if !alive {
                                ui.badge(t(zh, "Offline", "不可用")).danger();
                            } else {
                                ui.text(delay_text(delay))
                                    .w(76)
                                    .text_sm()
                                    .mono()
                                    .tabular_nums(true)
                                    .text_color(delay_color(&theme, delay));
                            }
                        });
                    if resp.clicked() {
                        app.client
                            .select_proxy(group_name.clone(), node.name.clone());
                        if group_name == "GLOBAL" {
                            app.client.notice = Some(global_pick_notice(zh, &node.name));
                        }
                    }
                    let testing = app.client.testing_nodes.contains(&node.name);
                    if ui
                        .button("")
                        .icon(IconName::Zap)
                        .icon_only()
                        .ghost()
                        .small()
                        .tooltip(t(zh, "Test delay", "测试延迟"))
                        .loading(testing)
                        .clicked()
                    {
                        app.client.test_node_delay(node.name.clone());
                    }
                });
        });
}

fn delay_text(delay: Option<u32>) -> String {
    match delay {
        Some(ms) => format!("{ms} ms"),
        None => "—".into(),
    }
}

fn provider_section(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, providers: &[ProxyProvider]) {
    let can_health = app.client.capabilities.can_healthcheck_providers;
    let border = ui.theme().border;
    ui.container(Style::default().w_fill().h(1).bg(border))
        .children(|_| {});
    ui.row()
        .w_fill()
        .items_center()
        .justify_between()
        .children(|ui| {
            ui.text(t(zh, "Proxy providers", "代理提供者"))
                .font_medium();
            ui.text(format!("{}", providers.len()))
                .text_sm()
                .mono()
                .muted();
        });
    let narrow = ui.available_width() < 640.0;
    let row_h = if narrow { 56.0 } else { 36.0 };
    let height = (providers.len() as f32 * row_h).min(if narrow { 168.0 } else { 144.0 });
    ui.list(providers.len())
        .row_height(row_h)
        .h(height)
        .bordered()
        .rounded_md()
        .show(|ui, i| {
            let p = &providers[i];
            if narrow {
                ui.row()
                    .w_fill()
                    .h_fill()
                    .px(10)
                    .gap(6)
                    .items_center()
                    .children(|ui| {
                        ui.column().w_fill().gap(2).children(|ui| {
                            ui.text(&p.name).font_medium().truncate();
                            let mut bits: Vec<String> = vec![
                                p.vehicle_type.clone(),
                                format!("{} {}", p.proxy_count, t(zh, "nodes", "节点")),
                            ];
                            if let Some(info) = &p.subscription_info {
                                let used = info.upload.saturating_add(info.download);
                                if info.total > 0 {
                                    bits.push(format!(
                                        "{}/{}",
                                        super::format_bytes(used),
                                        super::format_bytes(info.total)
                                    ));
                                }
                                if let Some(exp) = info.expire.filter(|&e| e > 0) {
                                    bits.push(format!(
                                        "{} {}",
                                        t(zh, "expires", "到期"),
                                        super::format_unix_date(exp)
                                    ));
                                }
                            }
                            ui.text(bits.join(" · ")).text_sm().muted().truncate();
                        });
                        if can_health {
                            let pname = p.name.clone();
                            if ui
                                .button("")
                                .icon(IconName::Zap)
                                .icon_only()
                                .small()
                                .outline()
                                .tooltip(t(zh, "Healthcheck", "健康检查"))
                                .clicked()
                            {
                                app.client.healthcheck_provider(pname);
                            }
                        }
                        if ui
                            .button("")
                            .icon(IconName::Refresh)
                            .icon_only()
                            .small()
                            .outline()
                            .tooltip(t(zh, "Refresh", "刷新"))
                            .clicked()
                        {
                            app.client.refresh_proxy_provider(p.name.clone());
                        }
                    });
                return;
            }
            ui.row()
                .w_fill()
                .h_fill()
                .px(10)
                .gap(10)
                .items_center()
                .children(|ui| {
                    ui.text(&p.name).font_medium().w(150).truncate();
                    ui.text(&p.vehicle_type).text_sm().mono().muted();
                    ui.text(format!("{} {}", p.proxy_count, t(zh, "nodes", "节点")))
                        .text_sm()
                        .muted();
                    if let Some(info) = &p.subscription_info {
                        let used = info.upload.saturating_add(info.download);
                        if info.total > 0 {
                            ui.text(format!(
                                "{}/{}",
                                super::format_bytes(used),
                                super::format_bytes(info.total)
                            ))
                            .text_sm()
                            .mono()
                            .muted();
                        }
                        if let Some(exp) = info.expire.filter(|&e| e > 0) {
                            ui.text(format!(
                                "{} {}",
                                t(zh, "expires", "到期"),
                                super::format_unix_date(exp)
                            ))
                            .text_sm()
                            .muted();
                        }
                    }
                    if let Some(updated) = p
                        .updated_at
                        .as_deref()
                        .filter(|s| s.len() >= 10 && s.starts_with("20"))
                    {
                        ui.text(format!("{} {}", t(zh, "updated", "更新"), &updated[..10]))
                            .text_sm()
                            .muted();
                    }
                    ui.spacer();
                    if can_health {
                        let pname = p.name.clone();
                        if ui
                            .button(t(zh, "Healthcheck", "健康检查"))
                            .small()
                            .outline()
                            .icon(IconName::Zap)
                            .clicked()
                        {
                            app.client.healthcheck_provider(pname);
                        }
                    }
                    if ui
                        .button(t(zh, "Refresh", "刷新"))
                        .icon(IconName::Refresh)
                        .outline()
                        .small()
                        .clicked()
                    {
                        app.client.refresh_proxy_provider(p.name.clone());
                    }
                });
        });
}

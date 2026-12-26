use super::t;
use crate::app::RclashApp;
use cpui::{Align, IconName, Sort, SortDirection as UiSortDir, TableColumn, Ui};
use std::sync::Arc;

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    let zh = app.is_zh();
    ui.row()
        .w_fill()
        .gap(8)
        .flex_wrap()
        .items_center()
        .children(|ui| {
            ui.text_input(&mut app.client.rules_search)
                .placeholder(t(
                    zh,
                    "Filter rules (type, payload, target)…",
                    "搜索规则（类型、内容、目标）…",
                ))
                .icon(IconName::Search)
                .clearable()
                .w_fill();
            if ui
                .button(t(zh, "Refresh", "刷新"))
                .icon(IconName::Refresh)
                .outline()
                .small()
                .clicked()
            {
                app.client.refresh();
            }
        });

    let total_rules = app.client.rules.len();
    let now_ms = ui.elapsed().as_millis() as u64;
    let cache: Arc<(u64, usize, Vec<usize>)> = ui.local_mut(
        "rules-hits-cache",
        || Arc::new((0u64, 0usize, Vec::new())),
        |c| {
            if now_ms.saturating_sub(c.0) > 1000 || c.2.len() != total_rules {
                *c = Arc::new(compute_hits(app, total_rules, now_ms));
            }
            Arc::clone(c)
        },
    );
    let attributed = cache.1;
    let hits = &cache.2;
    let pct_of = |h: usize| -> f32 {
        if attributed == 0 {
            0.0
        } else {
            (h as f32 / attributed as f32) * 100.0
        }
    };

    let query = app.client.rules_search.trim().to_lowercase();
    let mut sort_mode: i32 = ui.local("rules-sort-mode", || 0);
    let mut indices: Vec<usize> = app
        .client
        .rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| {
            query.is_empty()
                || rule.rule_type.to_lowercase().contains(&query)
                || rule.payload.to_lowercase().contains(&query)
                || rule.proxy.to_lowercase().contains(&query)
        })
        .map(|(i, _)| i)
        .collect();
    // Always sort the collected indices for the current frame's sort_mode; otherwise after
    // the click frame the freshly collected indices would fall back to config order.
    apply_sort(&mut indices, sort_mode, app, hits);

    ui.row()
        .w_fill()
        .gap(12)
        .flex_wrap()
        .items_center()
        .justify_between()
        .children(|ui| {
            ui.text(format!(
                "{} {} / {}   ·   {}: {}",
                t(zh, "Showing", "显示"),
                indices.len(),
                total_rules,
                t(zh, "Total hits", "总命中"),
                attributed
            ))
            .text_sm()
            .mono()
            .muted();
            ui.row().gap(8).items_center().flex_wrap().children(|ui| {
                let label = match sort_mode {
                    1 => t(zh, "Hits ↓ (click for ↑)", "命中率 ↓（点此升序）"),
                    2 => t(zh, "Hits ↑ (click to reset)", "命中率 ↑（点此恢复原顺序）"),
                    _ => t(zh, "Sort by hit rate", "按命中率排序"),
                };
                if ui
                    .button(label)
                    .outline()
                    .small()
                    .icon(IconName::Sort)
                    .clicked()
                {
                    sort_mode = match sort_mode {
                        1 => 2,
                        2 => 0,
                        _ => 1,
                    };
                }
                if sort_mode != 0
                    && ui
                        .button(t(zh, "Reset", "恢复原顺序"))
                        .ghost()
                        .small()
                        .clicked()
                {
                    sort_mode = 0;
                }
            });
        });

    if sort_mode != ui.local("rules-sort-mode", || 0) {
        ui.local_mut("rules-sort-mode", || 0, |v| *v = sort_mode);
        apply_sort(&mut indices, sort_mode, app, hits);
    }

    network_tools(app, ui, zh);

    if !app.client.rule_providers.is_empty() {
        providers_accordion(app, ui, zh);
    }

    let can_toggle = app.client.capabilities.can_disable_rules;
    let narrow = narrow || ui.available_width() < 640.0;
    if narrow {
        let rules: Vec<_> = app.client.rules.iter().cloned().collect();
        ui.list(indices.len())
            .row_height(52)
            .h_fill()
            .bordered()
            .rounded_md()
            .scrollbar_gutter()
            .show(move |ui, i| {
                let ri = indices[i];
                let rule = &rules[ri];
                let h = hits[ri];
                let disabled = rule.extra.as_ref().is_some_and(|e| e.disabled);
                let target = rule.index.unwrap_or(ri);
                ui.row()
                    .w_fill()
                    .h_fill()
                    .px(10)
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        ui.column().w_fill().justify_center().gap(3).children(|ui| {
                            let label = if rule.payload.is_empty() {
                                "—"
                            } else {
                                rule.payload.as_str()
                            };
                            ui.text(label)
                                .text_sm()
                                .mono()
                                .font_medium()
                                .w_fill()
                                .truncate();
                            ui.text(format!(
                                "{} → {} · {:.1}% ({}){}",
                                rule.rule_type,
                                rule.proxy,
                                pct_of(h),
                                h,
                                if disabled {
                                    t(zh, " · disabled", " · 已禁用")
                                } else {
                                    ""
                                }
                            ))
                            .text_sm()
                            .muted()
                            .truncate();
                        });
                        if can_toggle
                            && ui
                                .button(if disabled {
                                    t(zh, "Enable", "启用")
                                } else {
                                    t(zh, "Disable", "禁用")
                                })
                                .ghost()
                                .small()
                                .clicked()
                        {
                            app.client.set_rule_disabled(target, !disabled);
                        }
                    });
            });
        return;
    }

    let mut columns = vec![
        TableColumn::new(t(zh, "Type", "类型")).sortable().w(124),
        TableColumn::new(t(zh, "Payload", "匹配内容"))
            .sortable()
            .w_fill(),
        TableColumn::new(t(zh, "Target", "目标策略"))
            .align(Align::End)
            .w(150),
        TableColumn::new(t(zh, "Hits", "命中率"))
            .sortable()
            .align(Align::End)
            .w(136),
    ];
    if can_toggle {
        columns.push(
            TableColumn::new(t(zh, "Action", "操作"))
                .align(Align::End)
                .w(86),
        );
    }
    let mut sort: Option<Sort> = match sort_mode {
        1 => Some(Sort::descending(3)),
        2 => Some(Sort::ascending(3)),
        3 => Some(Sort::ascending(0)),
        4 => Some(Sort::ascending(1)),
        _ => None,
    };
    let rules: Vec<_> = app.client.rules.iter().cloned().collect();
    let res = ui
        .table(&columns, indices.len())
        .row_height(30)
        .h_fill()
        .scrollbar_gutter()
        .sort(&mut sort)
        .show(move |row, i| {
            let ri = indices[i];
            let rule = &rules[ri];
            let h = hits[ri];
            let disabled = rule.extra.as_ref().is_some_and(|e| e.disabled);
            row.cell(|ui| {
                let theme = ui.theme();
                let color = if disabled {
                    theme.muted_foreground
                } else {
                    theme.accent
                };
                ui.text(&rule.rule_type).text_sm().mono().text_color(color);
            });
            if disabled {
                row.text(&rule.payload).muted().mono().truncate();
            } else {
                row.text(&rule.payload).mono().truncate();
            }
            if disabled {
                row.text(&rule.proxy).font_medium().muted();
            } else {
                row.text(&rule.proxy).font_medium();
            }
            row.text(format!("{:.1}% ({})", pct_of(h), h))
                .mono()
                .text_sm();
            if can_toggle {
                let target = rule.index.unwrap_or(ri);
                row.cell(|ui| {
                    if ui
                        .button(if disabled {
                            t(zh, "Enable", "启用")
                        } else {
                            t(zh, "Disable", "禁用")
                        })
                        .ghost()
                        .small()
                        .clicked()
                    {
                        app.client.set_rule_disabled(target, !disabled);
                    }
                });
            }
        });
    if res.sort_changed() {
        let m = match sort {
            Some(s) if s.column == 3 && matches!(s.direction, UiSortDir::Descending) => 1,
            Some(s) if s.column == 3 => 2,
            Some(s) if s.column == 0 && matches!(s.direction, UiSortDir::Ascending) => 3,
            Some(s) if s.column == 1 => 4,
            _ => 0,
        };
        ui.local_mut("rules-sort-mode", || 0, |v| *v = m);
    }
}

fn network_tools(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let can_cache = app.client.capabilities.can_flush_caches;
    let can_dns_q = app.client.capabilities.can_query_dns;
    if !can_cache && !can_dns_q {
        return;
    }

    ui.row()
        .w_fill()
        .gap(8)
        .flex_wrap()
        .items_center()
        .children(|ui| {
            if can_cache {
                if ui
                    .button(t(zh, "Flush DNS", "清 DNS 缓存"))
                    .outline()
                    .small()
                    .icon(IconName::Refresh)
                    .clicked()
                {
                    app.client.flush_dns_cache();
                }
                if ui
                    .button(t(zh, "Flush fake-ip", "清 fake-ip"))
                    .outline()
                    .small()
                    .icon(IconName::Eraser)
                    .clicked()
                {
                    app.client.flush_fake_ip_cache();
                }
            }
            if can_dns_q {
                let mut domain: String = ui.local("rules-dns-q", String::new);
                let mut changed = false;
                ui.row().w(240).children(|ui| {
                    changed = ui
                        .text_input(&mut domain)
                        .placeholder(t(zh, "Domain…", "域名…"))
                        .small()
                        .w_fill()
                        .changed();
                    if ui
                        .button(t(zh, "Query", "DNS查询"))
                        .outline()
                        .small()
                        .disabled(domain.trim().is_empty())
                        .clicked()
                    {
                        app.client.query_dns(&domain, "A");
                    }
                });
                if changed {
                    ui.local_mut("rules-dns-q", String::new, |v| *v = domain.clone());
                }
            }
        });
}

fn apply_sort(indices: &mut Vec<usize>, mode: i32, app: &RclashApp, hits: &[usize]) {
    match mode {
        1 => indices.sort_by(|&a, &b| hits[b].cmp(&hits[a]).then(a.cmp(&b))),
        2 => indices.sort_by(|&a, &b| hits[a].cmp(&hits[b]).then(a.cmp(&b))),
        3 => indices.sort_by(|&a, &b| {
            app.client.rules[a]
                .rule_type
                .cmp(&app.client.rules[b].rule_type)
                .then(a.cmp(&b))
        }),
        4 => indices.sort_by(|&a, &b| {
            app.client.rules[a]
                .payload
                .cmp(&app.client.rules[b].payload)
                .then(a.cmp(&b))
        }),
        _ => {}
    }
}

fn compute_hits(app: &RclashApp, total_rules: usize, now_ms: u64) -> (u64, usize, Vec<usize>) {
    let has_kernel_hits = app
        .client
        .rules
        .iter()
        .any(|r| r.extra.as_ref().and_then(|e| e.hit_count).is_some());
    if has_kernel_hits {
        let mut hits = vec![0usize; total_rules];
        let mut sum = 0usize;
        for (i, r) in app.client.rules.iter().enumerate().take(total_rules) {
            if let Some(cnt) = r.extra.as_ref().and_then(|e| e.hit_count) {
                let c = cnt.min(usize::MAX as u64) as usize;
                hits[i] = c;
                sum = sum.saturating_add(c);
            }
        }
        return (now_ms, sum, hits);
    }

    let mut hits = vec![0usize; total_rules];
    let all_conns = app
        .client
        .connections
        .rows_for_status(rclash_core::models::ConnectionStatusFilter::All);
    let mut attributed = 0usize;
    for c in &all_conns {
        if let Some(idx) = c.record.rule_index {
            let idx = idx as usize;
            if idx < total_rules {
                hits[idx] += 1;
                attributed += 1;
            }
        }
    }
    for c in &all_conns {
        if c.record.rule_index.is_some() {
            continue;
        }
        let rtype = c.record.rule.as_str();
        let payload = c.record.rule_payload.as_str();
        if let Some(pos) = app.client.rules.iter().position(|r| {
            r.rule_type.as_str().eq_ignore_ascii_case(rtype)
                && (payload.is_empty() || r.payload.as_str() == payload)
        }) {
            hits[pos] += 1;
            attributed += 1;
        }
    }
    (now_ms, attributed, hits)
}

fn providers_accordion(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let providers = app.client.rule_providers.clone();
    let title = format!(
        "{} ({})",
        t(zh, "Rule providers", "规则提供者"),
        providers.len()
    );
    let can_health = app.client.capabilities.can_healthcheck_providers;
    ui.accordion().children(|a| {
        a.item(title).children(|ui| {
            ui.column().w_fill().gap(4).children(|ui| {
                for p in &providers {
                    ui.row()
                        .w_fill()
                        .gap(8)
                        .flex_wrap()
                        .items_center()
                        .children(|ui| {
                            ui.text(&p.name).text_sm().w_fill().truncate();
                            ui.text(format!("{} ({})", p.rule_count, p.behavior))
                                .text_sm()
                                .mono()
                                .muted();
                            if ui
                                .button(t(zh, "Refresh", "刷新"))
                                .outline()
                                .small()
                                .clicked()
                            {
                                app.client.refresh_rule_provider(p.name.clone());
                            }
                            let _ = can_health;
                        });
                }
            });
        });
    });
}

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
            if now_ms.saturating_sub(c.0) > 500 || c.2.len() != total_rules {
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
    // Sort mode: 0 = config order, 1 = hits desc, 2 = hits asc, 3 = type asc, 4 = payload asc.
    let mut sort_mode: i32 = ui.local("rules-sort-mode", || 0);
    let mut sort_changed = false;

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
                t(zh, "Tracked connections", "统计连接数"),
                attributed
            ))
            .text_sm()
            .mono()
            .muted();
            ui.row().gap(8).items_center().flex_wrap().children(|ui| {
                let label = match sort_mode {
                    1 => t(zh, "Hits ↓ (click for ↑)", "命中率 ↓（点此切为升序）"),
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
                    sort_changed = true;
                }
                if sort_mode != 0
                    && ui
                        .button(t(zh, "Reset", "恢复原顺序"))
                        .ghost()
                        .small()
                        .clicked()
                {
                    sort_mode = 0;
                    sort_changed = true;
                }
            });
        });
    if sort_changed {
        ui.local_mut("rules-sort-mode", || 0, |v| *v = sort_mode);
        apply_sort(&mut indices, sort_mode, app, hits);
    }

    if !app.client.rule_providers.is_empty() {
        providers_accordion(app, ui, zh);
    }

    if narrow || ui.available_width() < 600.0 {
        let rules = &app.client.rules;
        ui.list(indices.len())
            .row_height(48)
            .h_fill()
            .bordered()
            .rounded_md()
            .scrollbar_gutter()
            .show(|ui, i| {
                let ri = indices[i];
                let rule = &rules[ri];
                let h = hits[ri];
                ui.column()
                    .w_fill()
                    .h_fill()
                    .px(10)
                    .justify_center()
                    .gap(3)
                    .children(|ui| {
                        ui.text(if rule.payload.is_empty() {
                            "—"
                        } else {
                            rule.payload.as_str()
                        })
                        .text_sm()
                        .mono()
                        .font_medium()
                        .w_fill()
                        .truncate();
                        ui.text(format!(
                            "{}  →  {}   ·   {:.1}% ({})",
                            rule.rule_type,
                            rule.proxy,
                            pct_of(h),
                            h
                        ))
                        .text_sm()
                        .muted()
                        .truncate();
                    });
            });
        return;
    }

    let columns = [
        TableColumn::new(t(zh, "Type", "类型")).sortable().w(136),
        TableColumn::new(t(zh, "Payload", "匹配内容"))
            .sortable()
            .w_fill(),
        TableColumn::new(t(zh, "Target", "目标策略"))
            .align(Align::End)
            .w(170),
        TableColumn::new(t(zh, "Hits", "命中率"))
            .sortable()
            .align(Align::End)
            .w(148),
    ];
    let mut sort: Option<Sort> = match sort_mode {
        1 => Some(Sort::descending(3)),
        2 => Some(Sort::ascending(3)),
        3 => Some(Sort::ascending(0)),
        4 => Some(Sort::ascending(1)),
        _ => None,
    };
    let rules = &app.client.rules;
    let res = ui
        .table(&columns, indices.len())
        .row_height(28)
        .h_fill()
        .scrollbar_gutter()
        .sort(&mut sort)
        .show(|row, i| {
            let ri = indices[i];
            let rule = &rules[ri];
            let h = hits[ri];
            row.cell(|ui| {
                let accent = ui.theme().accent;
                ui.text(&rule.rule_type).text_sm().mono().text_color(accent);
            });
            row.text(&rule.payload).mono().truncate();
            row.text(&rule.proxy).font_medium();
            row.text(format!("{:.1}% ({})", pct_of(h), h))
                .mono()
                .text_sm();
        });
    if res.sort_changed() {
        let new_mode = match sort {
            Some(s) if s.column == 3 && matches!(s.direction, UiSortDir::Descending) => 1,
            Some(s) if s.column == 3 => 2,
            Some(s) if s.column == 0 && matches!(s.direction, UiSortDir::Ascending) => 3,
            Some(s) if s.column == 0 => 5, // type desc -> keep simple config order
            Some(s) if s.column == 1 => 4,
            _ => 0,
        };
        let new_mode = if new_mode == 5 { 0 } else { new_mode };
        ui.local_mut("rules-sort-mode", || 0, |v| *v = new_mode);
    }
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
                        });
                }
            });
        });
    });
}

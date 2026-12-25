use super::t;
use crate::app::RclashApp;
use cpui::{Align, IconName, Sort, SortDirection as UiSortDir, TableColumn, Ui};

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
    // Cache hit counts for 500ms so we never re-allocate connection vectors on every frame.
    let now_ms = ui.elapsed().as_millis() as u64;
    let cache: std::sync::Arc<(u64, usize, Vec<usize>)> = ui.local_mut(
        "rules-hits-cache",
        || std::sync::Arc::new((0u64, 0usize, Vec::new())),
        |c| {
            if now_ms.saturating_sub(c.0) > 500 || c.2.len() != total_rules {
                *c = std::sync::Arc::new(compute_hits(app, total_rules));
            }
            std::sync::Arc::clone(c)
        },
    );
    let attributed = cache.1;
    let hits = &cache.2;

    let query = app.client.rules_search.trim().to_lowercase();
    let mut sort: Option<Sort> = ui.local("rules-sort", || None::<Sort>);
    // Local toggle state for sort-by-hits button (works on narrow too)
    let sort_hits_only: bool = ui.local("rules-sort-hits-only", || false);

    // Build row view list of (rule_index, hits)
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
        .take(20_000)
        .map(|(i, _)| i)
        .collect();

    let mut sort_hits = sort_hits_only;
    let mut sort_desc = true;
    if let Some(s) = sort {
        if s.column == 3 {
            sort_hits = true;
            sort_desc = matches!(s.direction, UiSortDir::Descending);
        } else {
            sort_hits = false;
        }
    }
    if sort_hits {
        indices.sort_by_key(|&i| (hits[i], std::cmp::Reverse(i)));
        if !sort_desc {
            indices.reverse();
        }
    }

    let pct_of = |h: usize| -> f32 {
        if attributed == 0 {
            0.0
        } else {
            (h as f32 / attributed as f32) * 100.0
        }
    };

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
            ui.row().gap(8).items_center().children(|ui| {
                if sort_hits {
                    let label = if sort_desc {
                        t(
                            zh,
                            "Hits ↓ (click to restore order)",
                            "按命中率排序 ↓（点此恢复原顺序）",
                        )
                    } else {
                        t(
                            zh,
                            "Hits ↑ (click to restore order)",
                            "按命中率排序 ↑（点此恢复原顺序）",
                        )
                    };
                    if ui
                        .button(label)
                        .outline()
                        .small()
                        .icon(IconName::Sort)
                        .clicked()
                    {
                        ui.local_mut("rules-sort-hits-only", || false, |v| *v = false);
                        ui.local_mut("rules-sort", || None::<Sort>, |s| *s = None);
                    }
                } else if ui
                    .button(t(zh, "Sort by hit rate", "按命中率排序"))
                    .ghost()
                    .small()
                    .icon(IconName::Sort)
                    .clicked()
                {
                    ui.local_mut("rules-sort-hits-only", || false, |v| *v = true);
                    ui.local_mut(
                        "rules-sort",
                        || None::<Sort>,
                        |s| *s = Some(Sort::descending(3)),
                    );
                }
                if let Some(target) = app.client.rules.catch_all_target() {
                    ui.text(format!("{} → {}", t(zh, "Final", "兜底"), target))
                        .text_sm()
                        .mono()
                        .muted();
                }
            });
        });

    let narrow = narrow || ui.available_width() < 600.0;
    if !app.client.rule_providers.is_empty() {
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
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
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

    if narrow {
        ui.list(indices.len())
            .row_height(48)
            .h_fill()
            .bordered()
            .rounded_md()
            .scrollbar_gutter()
            .show(|ui, i| {
                let ri = indices[i];
                let rule = &app.client.rules[ri];
                let h = hits[ri];
                ui.column()
                    .w_fill()
                    .h_fill()
                    .px(10)
                    .justify_center()
                    .gap(3)
                    .children(|ui| {
                        ui.row().w_fill().gap(6).items_center().children(|ui| {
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
                        });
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

    let col_type = t(zh, "Type", "类型");
    let col_payload = t(zh, "Payload", "匹配内容");
    let col_proxy = t(zh, "Target", "目标策略");
    let col_hits = t(zh, "Hits", "命中率");
    let columns = [
        TableColumn::new(col_type).w(136),
        TableColumn::new(col_payload).w_fill(),
        TableColumn::new(col_proxy).align(Align::End).w(170),
        TableColumn::new(col_hits)
            .sortable()
            .align(Align::End)
            .w(148),
    ];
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
        ui.local_mut("rules-sort", || None::<Sort>, |s| *s = sort);
        ui.local_mut("rules-sort-hits-only", || false, |v| *v = sort_hits);
    }
}

fn compute_hits(app: &RclashApp, total_rules: usize) -> (u64, usize, Vec<usize>) {
    let now_ms = app.client.started_at.elapsed().as_millis() as u64;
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

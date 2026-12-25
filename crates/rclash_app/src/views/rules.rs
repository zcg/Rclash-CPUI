use super::{divider, t};
use crate::app::RclashApp;
use cpui::{Align, IconName, Style, TableColumn, Ui};

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let zh = app.is_zh();
    ui.row().w_fill().gap(8).items_center().children(|ui| {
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

    let query = app.client.rules_search.trim().to_lowercase();
    // Keep a fixed slice of row indices (cheap integers) for virtualization.
    let indices: Vec<usize> = app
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
        .take(10_000)
        .map(|(i, _)| i)
        .collect();

    ui.row()
        .w_fill()
        .items_center()
        .justify_between()
        .children(|ui| {
            ui.text(format!(
                "{} {} / {}",
                t(zh, "Showing", "显示"),
                indices.len(),
                app.client.rules.len()
            ))
            .text_sm()
            .mono()
            .muted();
            if let Some(target) = app.client.rules.catch_all_target() {
                ui.text(format!("{} → {}", t(zh, "Final", "兜底"), target))
                    .text_sm()
                    .mono()
                    .muted();
            }
        });

    if !app.client.rule_providers.is_empty() {
        providers_block(app, ui, zh);
    }

    if ui.available_width() < 560.0 || cfg!(any(target_os = "android", target_os = "ios")) {
        let rules = &app.client.rules;
        ui.list(indices.len())
            .row_height(44)
            .h_fill()
            .bordered()
            .rounded_md()
            .scrollbar_gutter()
            .show(|ui, i| {
                let rule = &rules[indices[i]];
                ui.column()
                    .w_fill()
                    .h_fill()
                    .px(10)
                    .justify_center()
                    .gap(2)
                    .children(|ui| {
                        ui.text(&rule.payload).text_sm().mono().truncate();
                        ui.text(format!("{}  →  {}", rule.rule_type, rule.proxy))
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
    let columns = [
        TableColumn::new(col_type).w(140),
        TableColumn::new(col_payload).w_fill(),
        TableColumn::new(col_proxy).align(Align::End).w(180),
    ];
    let rules = &app.client.rules;
    ui.table(&columns, indices.len())
        .row_height(28)
        .h_fill()
        .scrollbar_gutter()
        .show(|row, i| {
            let rule = &rules[indices[i]];
            row.cell(|ui| {
                let accent = ui.theme().accent;
                ui.text(&rule.rule_type).text_sm().mono().text_color(accent);
            });
            row.text(&rule.payload).mono().truncate();
            row.text(&rule.proxy).font_medium();
        });
}

fn providers_block(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let providers = app.client.rule_providers.clone();
    ui.column().w_fill().gap(8).children(|ui| {
        divider(ui);
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .children(|ui| {
                ui.text(t(zh, "Rule providers", "规则提供者")).font_medium();
                ui.text(format!("{}", providers.len()))
                    .text_sm()
                    .mono()
                    .muted();
            });
        let h = (providers.len() as f32 * 36.0).min(144.0);
        ui.list(providers.len())
            .row_height(36)
            .h(h)
            .bordered()
            .rounded_md()
            .show(|ui, i| {
                let p = &providers[i];
                ui.row()
                    .w_fill()
                    .h_fill()
                    .px(10)
                    .gap(10)
                    .items_center()
                    .children(|ui| {
                        ui.text(&p.name).w(180).truncate();
                        ui.badge(&p.behavior);
                        ui.text(format!("{} {}", p.rule_count, t(zh, "rules", "条规则")))
                            .text_sm()
                            .mono()
                            .muted();
                        ui.spacer();
                        if ui
                            .button(t(zh, "Refresh", "刷新"))
                            .icon(IconName::Refresh)
                            .outline()
                            .small()
                            .clicked()
                        {
                            app.client.refresh_rule_provider(p.name.clone());
                        }
                    });
            });
        ui.container(Style::default().w_fill().h(2))
            .children(|_| {});
    });
}

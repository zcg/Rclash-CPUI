use super::t;
use crate::app::RclashApp;
use cpui::Ui;

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let zh = app.is_zh();
    let theme = ui.theme();
    ui.row().w_fill().gap(8).items_center().children(|ui| {
        ui.text_input(&mut app.client.rules_search)
            .placeholder(t(
                zh,
                "Search rules (type, payload, target)...",
                "搜索规则（类型、内容、目标）...",
            ))
            .w_fill();
        if ui.button(t(zh, "Refresh", "刷新")).clicked() {
            app.client.refresh();
        }
    });
    let query = app.client.rules_search.trim().to_lowercase();
    let rows: Vec<_> = app
        .client
        .rules
        .iter()
        .filter(|rule| {
            query.is_empty()
                || rule.rule_type.to_lowercase().contains(&query)
                || rule.payload.to_lowercase().contains(&query)
                || rule.proxy.to_lowercase().contains(&query)
        })
        .take(1000)
        .collect();
    ui.text(format!(
        "{} {} / {}",
        t(zh, "Showing", "显示"),
        rows.len(),
        app.client.rules.len()
    ))
    .text_sm()
    .muted();

    ui.scroll().w_fill().fill().children(|ui| {
        ui.column().w_fill().gap(8).children(|ui| {
            if rows.is_empty() {
                ui.empty(t(zh, "No rules", "暂无规则"));
            }
            for rule in rows {
                ui.row()
                    .w_fill()
                    .p(12)
                    .gap(10)
                    .items_center()
                    .rounded(10)
                    .bg(theme.surface)
                    .bordered()
                    .children(|ui| {
                        ui.badge(rule.rule_type.as_str());
                        ui.text(rule.payload.as_str()).text_sm().mono().w_fill();
                        ui.text(rule.proxy.as_str()).text_sm().font_bold();
                    });
            }
        });
    });

    if !app.client.rule_providers.is_empty() {
        ui.text(t(zh, "Rule providers", "规则提供者")).font_bold();
        ui.scroll().w_fill().h(120.0).children(|ui| {
            ui.column().w_fill().gap(4).children(|ui| {
                let providers = app.client.rule_providers.clone();
                for provider in providers {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text(&provider.name).w_fill();
                        ui.badge(provider.behavior.clone());
                        ui.text(format!("{} rules", provider.rule_count))
                            .text_sm()
                            .muted();
                        if ui.button(t(zh, "Refresh", "刷新")).small().clicked() {
                            app.client.refresh_rule_provider(provider.name.clone());
                        }
                    });
                }
            });
        });
    }
}

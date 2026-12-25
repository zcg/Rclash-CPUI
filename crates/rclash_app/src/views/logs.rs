use super::t;
use crate::app::RclashApp;
use cpui::{IconName, Style, Ui};
use rclash_core::models::LogLevel;

fn level_label(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Silent => "silent",
        LogLevel::Error => "error",
        LogLevel::Warning => "warn",
        LogLevel::Info => "info",
        LogLevel::Debug => "debug",
    }
}

fn level_rank(level: LogLevel) -> u8 {
    match level {
        LogLevel::Silent => 0,
        LogLevel::Error => 1,
        LogLevel::Warning => 2,
        LogLevel::Info => 3,
        LogLevel::Debug => 4,
    }
}

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let zh = app.is_zh();
    ui.row().w_fill().gap(8).items_center().children(|ui| {
        ui.text_input(&mut app.client.logs_search)
            .placeholder(t(zh, "Search log messages…", "搜索日志内容…"))
            .icon(IconName::Search)
            .clearable()
            .w_fill();
        let options = [
            (LogLevel::Error, "Error"),
            (LogLevel::Warning, "Warning"),
            (LogLevel::Info, "Info"),
            (LogLevel::Debug, "Debug"),
        ];
        let mut level = app.client.logs_level;
        if ui.select(&mut level, &options).w(124).small().changed() {
            app.client.logs_level = level;
        }
        if app.client.logs_paused {
            if ui
                .button(t(zh, "Resume", "继续"))
                .icon(IconName::Play)
                .primary()
                .small()
                .clicked()
            {
                app.client.set_log_paused(false);
            }
        } else if ui
            .button(t(zh, "Pause", "暂停"))
            .icon(IconName::Pause)
            .outline()
            .small()
            .clicked()
        {
            app.client.set_log_paused(true);
        }
        if ui
            .button("")
            .icon(IconName::Eraser)
            .icon_only()
            .small()
            .outline()
            .tooltip(t(zh, "Clear logs", "清空日志"))
            .clicked()
        {
            app.client.logs.clear();
        }
    });

    let min = level_rank(app.client.logs_level);
    let query = app.client.logs_search.trim().to_lowercase();
    let indices: Vec<usize> = app
        .client
        .logs
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            let r = level_rank(entry.level);
            r <= min && r >= 1
        })
        .filter(|(_, entry)| query.is_empty() || entry.payload.to_lowercase().contains(&query))
        .map(|(i, _)| i)
        .collect();

    ui.row()
        .w_fill()
        .items_center()
        .justify_between()
        .children(|ui| {
            ui.text(format!("{} {}", indices.len(), t(zh, "entries", "条日志")))
                .text_sm()
                .mono()
                .muted();
            if app.client.logs_paused {
                ui.badge(t(zh, "Paused", "已暂停")).warning();
            }
        });

    let count = indices.len();
    let logs = &app.client.logs;
    let theme = ui.theme();
    let list = ui
        .list(count)
        .row_height(26)
        .h_fill()
        .bordered()
        .rounded_md()
        .stick_to_end()
        .scrollbar_gutter();
    list.show(|ui, i| {
        let entry = &logs[indices[i]];
        let color = match entry.level {
            LogLevel::Error => theme.danger,
            LogLevel::Warning => theme.warning,
            _ => theme.muted_foreground,
        };
        ui.row()
            .w_fill()
            .h_fill()
            .px(10)
            .gap(10)
            .items_center()
            .children(|ui| {
                ui.text(level_label(entry.level))
                    .w(44)
                    .text_sm()
                    .mono()
                    .text_color(color);
                ui.text(&entry.payload).text_sm().mono().w_fill().truncate();
            });
    });
    if count == 0 {
        // overlay empty message subtly below list top using a compact hint bar? Keep list clean.
        ui.container(Style::default().h(0)).children(|_| {});
    }
}

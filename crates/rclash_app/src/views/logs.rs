use super::t;
use crate::app::RclashApp;
use cpui::Ui;
use rclash_core::models::LogLevel;

fn level_label(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Silent => "silent",
        LogLevel::Error => "error",
        LogLevel::Warning => "warning",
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
    let theme = ui.theme();
    ui.row().w_fill().gap(10).items_center().children(|ui| {
        ui.text_input(&mut app.client.logs_search)
            .placeholder(t(zh, "Search logs...", "搜索日志..."))
            .w_fill();
        let options = [
            (LogLevel::Error, level_label(LogLevel::Error)),
            (LogLevel::Warning, level_label(LogLevel::Warning)),
            (LogLevel::Info, level_label(LogLevel::Info)),
            (LogLevel::Debug, level_label(LogLevel::Debug)),
        ];
        let mut level = app.client.logs_level;
        if ui.select(&mut level, &options).w(110.0).changed() {
            app.client.logs_level = level;
        }
        if ui
            .button(if app.client.logs_paused {
                t(zh, "Resume", "继续")
            } else {
                t(zh, "Pause", "暂停")
            })
            .small()
            .clicked()
        {
            app.client.set_log_paused(!app.client.logs_paused);
        }
        if ui.button(t(zh, "Clear", "清空")).small().clicked() {
            app.client.logs.clear();
        }
    });
    let min = level_rank(app.client.logs_level);
    let query = app.client.logs_search.trim().to_lowercase();
    let logs: Vec<_> = app
        .client
        .logs
        .iter()
        .filter(|entry| level_rank(entry.level) <= min && level_rank(entry.level) >= 1)
        .filter(|entry| query.is_empty() || entry.payload.to_lowercase().contains(&query))
        .cloned()
        .collect();
    ui.text(format!("{} {}", logs.len(), t(zh, "entries", "条")))
        .text_sm()
        .muted();
    ui.scroll().w_fill().fill().stick_to_end().children(|ui| {
        ui.column().w_fill().gap(4).p(4).children(|ui| {
            if logs.is_empty() {
                ui.empty(t(zh, "No log entries", "暂无日志"));
            }
            for entry in logs.iter().rev().take(1000) {
                let color = match entry.level {
                    LogLevel::Error => theme.danger,
                    LogLevel::Warning => theme.warning,
                    _ => theme.foreground,
                };
                ui.text(format!("[{}] {}", level_label(entry.level), entry.payload))
                    .text_sm()
                    .mono()
                    .text_color(color);
            }
        });
    });
}

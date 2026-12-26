use super::t;
use crate::app::RclashApp;
use cpui::{IconName, Ui};
use rclash_core::models::LogLevel;

fn toolbar(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let narrow = ui.available_width() < 640.0;
    if narrow {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.client.logs_search)
                .placeholder(t(zh, "Search log messages…", "搜索日志内容…"))
                .icon(IconName::Search)
                .clearable()
                .w_fill();
            pause_button(app, ui, zh);
            clear_button(app, ui, zh);
        });
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text(t(zh, "Output:", "输出级别:")).text_sm().muted();
            level_select(app, ui, zh, true);
        });
    } else {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.client.logs_search)
                .placeholder(t(zh, "Search log messages…", "搜索日志内容…"))
                .icon(IconName::Search)
                .clearable()
                .w_fill();
            ui.text(t(zh, "Output:", "输出级别:")).text_sm().muted();
            level_select(app, ui, zh, false);
            pause_button(app, ui, zh);
            clear_button(app, ui, zh);
        });
    }
}

fn level_select(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, fill: bool) {
    let options = [
        (LogLevel::Silent, t(zh, "Silent (off)", "Silent（静默）")),
        (LogLevel::Error, "Error"),
        (LogLevel::Warning, "Warning"),
        (LogLevel::Info, "Info"),
        (LogLevel::Debug, "Debug"),
    ];
    let mut level = app.client.prefs.managed_log_level;
    let w = if fill { ui.available_width() } else { 165.0 };
    if ui
        .select(&mut level, &options)
        .w(w)
        .small()
        .aria_label("Core log level (synced with Settings)")
        .tooltip(t(
            zh,
            "Controls core log output; synced with Settings",
            "直接控制内核日志输出级别，与设置页双向同步",
        ))
        .changed()
    {
        app.client.set_core_log_level(level);
    }
}

fn pause_button(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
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
}

fn clear_button(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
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
}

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
    toolbar(app, ui, zh);

    let min = level_rank(app.client.prefs.managed_log_level);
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

    if app.client.prefs.managed_log_level == LogLevel::Silent {
        ui.alert(t(
            zh,
            "Silent mode is on: core log output is disabled and nothing is collected.",
            "当前为 Silent（静默）模式：内核已停止输出日志，客户端也不收集任何日志。切换到 Info/Warning/Error 即可恢复。",
        ));
    }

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
}

//! Immediate-mode CPUI views. Every page reads the same [`crate::client::Client`]
//! state so desktop and mobile layouts stay in lockstep.

use crate::app::RclashApp;
use crate::client::Health;
use cpui::{IconName, Ui};
use rclash_core::navigation::NavPage;

pub mod connections;
pub mod home;
pub mod logs;
pub mod profiles;
pub mod proxies;
pub mod rules;
pub mod settings;

pub fn t<'a>(zh: bool, en: &'a str, zh_s: &'a str) -> &'a str {
    if zh {
        zh_s
    } else {
        en
    }
}

pub fn nav_label(page: NavPage, zh: bool) -> &'static str {
    match page {
        NavPage::Home => t(zh, "Home", "首页"),
        NavPage::Proxies => t(zh, "Proxies", "代理"),
        NavPage::Profiles => t(zh, "Profiles", "配置"),
        NavPage::Connections => t(zh, "Connections", "连接"),
        NavPage::Rules => t(zh, "Rules", "规则"),
        NavPage::Logs => t(zh, "Logs", "日志"),
        NavPage::Settings => t(zh, "Settings", "设置"),
    }
}

fn nav_icon(page: NavPage) -> IconName {
    match page {
        NavPage::Home => IconName::Home,
        NavPage::Proxies => IconName::Globe,
        NavPage::Profiles => IconName::Folder,
        NavPage::Connections => IconName::Link,
        NavPage::Rules => IconName::Brackets,
        NavPage::Logs => IconName::FileText,
        NavPage::Settings => IconName::Settings,
    }
}

pub fn status_label(health: Health, zh: bool) -> &'static str {
    match health {
        Health::Connected => t(zh, "Connected", "已连接"),
        Health::Connecting => t(zh, "Connecting", "连接中"),
        Health::Disconnected => t(zh, "Disconnected", "未连接"),
        Health::Error => t(zh, "Error", "错误"),
        Health::ManagedStarting => t(zh, "Starting core", "正在启动内核"),
        Health::ManagedStopping => t(zh, "Stopping core", "正在停止内核"),
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn notices(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let zh = app.is_zh();
    if let Some(err) = app.client.last_error.clone() {
        let closed = ui
            .alert(err)
            .title(t(zh, "Operation failed", "操作失败"))
            .danger()
            .closable()
            .closed();
        if closed {
            app.client.last_error = None;
        }
    }
    if let Some(notice) = app.client.notice.clone() {
        let closed = ui.alert(notice).primary().closable().closed();
        if closed {
            app.client.notice = None;
        }
    }
    if app.client.health == Health::Error {
        if let Some(err) = app.client.health_error.clone() {
            ui.alert(err)
                .title(t(zh, "Connection error", "连接错误"))
                .danger();
        }
    }
}

fn sidebar(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let zh = app.is_zh();
    let theme = ui.theme();
    ui.column()
        .w(196)
        .h_fill()
        .p(12)
        .gap(3)
        .bg(theme.surface)
        .children(|ui| {
            ui.heading(crate::app::APP_NAME);
            ui.text(t(zh, "Proxy control panel", "代理控制面板"))
                .text_sm()
                .muted();
            ui.column().w_fill().pt(10).gap(2).children(|ui| {
                let mut page = app.client.page;
                for nav in NavPage::ALL {
                    ui.sidebar_item(&mut page, nav, nav_label(nav, zh))
                        .icon(nav_icon(nav));
                }
                if page != app.client.page {
                    app.client.page = page;
                }
            });
            ui.column().w_fill().pt(8).gap(4).children(|ui| {
                ui.text(format!(
                    "{}: {}",
                    t(zh, "Status", "状态"),
                    status_label(app.client.health, zh)
                ))
                .text_sm()
                .muted();
                if let Some(version) = &app.client.version {
                    ui.text(format!("Core {}", version.version))
                        .text_sm()
                        .muted();
                }
                ui.text(format!("v{}", env!("CARGO_PKG_VERSION")))
                    .text_sm()
                    .muted();
            });
        });
}

fn bottom_nav(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let zh = app.is_zh();
    let theme = ui.theme();
    let current = app.client.page.primary();
    ui.row()
        .w_fill()
        .p(6)
        .gap(4)
        .bg(theme.surface)
        .children(|ui| {
            for nav in NavPage::PRIMARY {
                let label = nav_label(nav, zh);
                let button = ui.button(label).w_fill().small();
                let clicked = if current == nav {
                    button.primary().clicked()
                } else {
                    button.ghost().clicked()
                };
                if clicked {
                    app.client.page = nav;
                }
            }
        });
}

pub fn page_header(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    let zh = app.is_zh();
    let page = app.client.page;
    ui.row().w_fill().gap(8).items_center().children(|ui| {
        if narrow && !NavPage::PRIMARY.contains(&page) {
            if ui
                .button(format!("< {}", t(zh, "Back", "返回")))
                .ghost()
                .clicked()
            {
                app.client.page = page.primary();
            }
        }
        ui.heading(nav_label(page, zh));
        ui.text(format!("· {}", status_label(app.client.health, zh)))
            .muted()
            .text_sm();
    });
}

pub fn content(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    let theme = ui.theme();
    ui.column()
        .fill()
        .h_fill()
        .p(if narrow { 12 } else { 18 })
        .gap(10)
        .bg(theme.background)
        .children(|ui| {
            page_header(app, ui, narrow);
            match app.client.page {
                NavPage::Home => home::view(app, ui, narrow),
                NavPage::Proxies => proxies::view(app, ui),
                NavPage::Profiles => profiles::view(app, ui, narrow),
                NavPage::Connections => connections::view(app, ui, narrow),
                NavPage::Rules => rules::view(app, ui),
                NavPage::Logs => logs::view(app, ui),
                NavPage::Settings => settings::view(app, ui),
            }
        });
}

pub fn shell(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let width = ui.available_width();
    let narrow = width < 780.0 || cfg!(any(target_os = "android", target_os = "ios"));
    let theme = ui.theme();
    ui.column()
        .w_fill()
        .h_fill()
        .gap(0)
        .bg(theme.background)
        .children(|ui| {
            notices(app, ui);
            if narrow {
                ui.column()
                    .w_fill()
                    .fill()
                    .children(|ui| content(app, ui, true));
                bottom_nav(app, ui);
            } else {
                ui.row().w_fill().fill().gap(0).children(|ui| {
                    sidebar(app, ui);
                    ui.column()
                        .fill()
                        .h_fill()
                        .children(|ui| content(app, ui, false));
                });
            }
        });
}

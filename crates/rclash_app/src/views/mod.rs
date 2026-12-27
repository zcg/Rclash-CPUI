//! CPUI views following official CPUI gallery/catalog conventions:
//! hairline-separated blocks, `sidebar_item` navigation, `labelled` rows, native tables/lists.

use crate::app::RclashApp;
use crate::client::Health;
use cpui::{IconName, Style, Ui};
use rclash_core::models::{Profile, ProfileKind, SubscriptionUserinfo};
use rclash_core::navigation::NavPage;

pub mod connections;
pub mod home;
pub mod logs;
pub mod profiles;
pub mod proxies;
pub mod rules;
pub mod settings;
pub mod tailscale;

pub fn t<'a>(zh: bool, en: &'a str, zh_s: &'a str) -> &'a str {
    if zh {
        zh_s
    } else {
        en
    }
}

/// Built-in outbounds and synthetic names that are never selectable proxy nodes.
pub fn is_builtin_outbound(name: &str) -> bool {
    matches!(
        name,
        "DIRECT" | "REJECT" | "REJECT-DROP" | "PASS" | "COMPATIBLE" | "GLOBAL"
    )
}

/// Current target of the kernel's GLOBAL selector (empty when unknown).
pub fn global_now(app: &RclashApp) -> String {
    app.client
        .proxies
        .groups
        .iter()
        .find(|g| g.name == "GLOBAL")
        .map(|g| g.now.clone())
        .unwrap_or_default()
}

/// Official Gallery `block`: hairline + medium title + optional mono/muted note.
pub fn block_header(ui: &mut Ui<'_>, title: &str, note: &str) {
    let border = ui.theme().border;
    ui.container(Style::default().w_fill().h(1).bg(border))
        .children(|_| {});
    ui.row()
        .w_fill()
        .justify_between()
        .items_center()
        .gap(12)
        .children(|ui| {
            ui.text(title).font_medium();
            if !note.is_empty() {
                ui.text(note).text_sm().mono().muted();
            }
        });
}

pub fn block<R>(ui: &mut Ui<'_>, title: &str, note: &str, f: impl FnOnce(&mut Ui<'_>) -> R) -> R {
    ui.column().w_fill().gap(16).children(|ui| {
        block_header(ui, title, note);
        f(ui)
    })
}

/// Official `labelled` row: label on the left, control on the right.
pub fn labelled<R>(ui: &mut Ui<'_>, label: &str, control: impl FnOnce(&mut Ui<'_>) -> R) -> R {
    let mut out = None;
    ui.row()
        .w_fill()
        .gap(12)
        .items_center()
        .justify_between()
        .children(|ui| {
            ui.text(label).text_sm().muted();
            out = Some(control(ui));
        });
    out.unwrap()
}

pub fn divider(ui: &mut Ui<'_>) {
    let border = ui.theme().border;
    ui.container(Style::default().w_fill().h(1).bg(border))
        .children(|_| {});
}

pub fn dot(ui: &mut Ui<'_>, color: cpui::Color) {
    ui.container(Style::default().size(7, 7).bg(color).rounded(4))
        .children(|_| {});
}

pub fn health_color(theme: &cpui::Theme, health: Health) -> cpui::Color {
    match health {
        Health::Connected => theme.success,
        Health::Error => theme.danger,
        Health::Connecting | Health::ManagedStarting | Health::ManagedStopping => theme.warning,
        Health::Disconnected => theme.muted_foreground,
    }
}

/// Formats a Unix timestamp (seconds) as `YYYY-MM-DD` (UTC) without a date dependency.
pub fn format_unix_date(ts: i64) -> String {
    if ts <= 0 {
        return "—".into();
    }
    let days = ts.div_euclid(86_400);
    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn profile_userinfo(profile: &Profile) -> Option<&SubscriptionUserinfo> {
    match &profile.kind {
        ProfileKind::Subscription { userinfo, .. } => userinfo.as_ref(),
        ProfileKind::Local { .. } => None,
    }
}

/// `(text, tone)` where tone: 0 normal, 1 warning, 2 danger.
pub fn expiry_text(info: &SubscriptionUserinfo, now: i64, zh: bool) -> Option<(String, u8)> {
    let exp = info.expire.filter(|&e| e > 0)?;
    let date = format_unix_date(exp);
    if exp <= now {
        return Some((format!("{} · {}", date, t(zh, "expired", "已过期")), 2));
    }
    let days = (exp - now) / 86_400;
    let tone = if days <= 7 {
        2
    } else if days <= 30 {
        1
    } else {
        0
    };
    let tail = if zh {
        format!("剩 {days} 天")
    } else {
        format!("{days}d left")
    };
    Some((format!("{date} · {tail}"), tone))
}

/// `(text, used_ratio, tone)` where tone: 0 normal, 1 warning, 2 danger.
pub fn traffic_text(info: &SubscriptionUserinfo, zh: bool) -> Option<(String, f32, u8)> {
    if info.total == 0 {
        return None;
    }
    let used = info.upload.saturating_add(info.download);
    let remaining = info.total.saturating_sub(used);
    let ratio = (used as f64 / info.total as f64).clamp(0.0, 1.0) as f32;
    let tone = if ratio >= 0.9 {
        2
    } else if ratio >= 0.75 {
        1
    } else {
        0
    };
    let text = if zh {
        format!(
            "剩 {} / {}",
            format_bytes(remaining),
            format_bytes(info.total)
        )
    } else {
        format!(
            "{} left / {}",
            format_bytes(remaining),
            format_bytes(info.total)
        )
    };
    Some((text, ratio, tone))
}

pub fn updated_text(profile: &Profile) -> Option<String> {
    let ts = profile.updated_at.as_deref()?.trim().parse::<i64>().ok()?;
    if ts <= 0 {
        return None;
    }
    Some(format_unix_date(ts))
}

pub fn tone_color(theme: &cpui::Theme, tone: u8) -> cpui::Color {
    match tone {
        2 => theme.danger,
        1 => theme.warning,
        _ => theme.muted_foreground,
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
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn format_rate(bytes_per_sec: u64) -> String {
    format!("{}/s", format_bytes(bytes_per_sec))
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

pub fn health_badge(ui: &mut Ui<'_>, health: Health, zh: bool) {
    let badge = ui.badge(status_label(health, zh));
    match health {
        Health::Connected => {
            badge.success();
        }
        Health::Error => {
            badge.danger();
        }
        Health::Connecting | Health::ManagedStarting | Health::ManagedStopping => {
            badge.warning();
        }
        Health::Disconnected => {
            let _ = badge;
        }
    }
}

pub fn nav_label(page: NavPage, zh: bool) -> &'static str {
    match page {
        NavPage::Home => t(zh, "Overview", "概览"),
        NavPage::Proxies => t(zh, "Proxies", "代理"),
        NavPage::Profiles => t(zh, "Profiles", "配置"),
        NavPage::Tailscale => "Tailscale",
        NavPage::Connections => t(zh, "Connections", "连接"),
        NavPage::Rules => t(zh, "Rules", "规则"),
        NavPage::Logs => t(zh, "Logs", "日志"),
        NavPage::Settings => t(zh, "Settings", "设置"),
    }
}

pub fn nav_icon(page: NavPage) -> IconName {
    match page {
        NavPage::Home => IconName::Home,
        NavPage::Proxies => IconName::Globe,
        NavPage::Profiles => IconName::Layers,
        NavPage::Tailscale => IconName::Shield,
        NavPage::Connections => IconName::Link,
        NavPage::Rules => IconName::Brackets,
        NavPage::Logs => IconName::Terminal,
        NavPage::Settings => IconName::Settings,
    }
}

fn notices(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    let zh = app.is_zh();
    let has_any = app.client.last_error.is_some()
        || app.client.notice.is_some()
        || (app.client.health == Health::Error && app.client.health_error.is_some());
    if !has_any {
        return;
    }
    ui.column()
        .w_fill()
        .px(if narrow { 16 } else { 28 })
        .pt(12)
        .gap(8)
        .children(|ui| {
            if let Some(err) = app.client.last_error.clone() {
                if ui
                    .alert(err)
                    .title(t(zh, "Operation failed", "操作失败"))
                    .danger()
                    .closable()
                    .closed()
                {
                    app.client.last_error = None;
                }
            }
            if let Some(notice) = app.client.notice.clone() {
                if ui.alert(notice).primary().closable().closed() {
                    app.client.notice = None;
                }
            }
            if app.client.health == Health::Error {
                if let Some(err) = app.client.health_error.clone() {
                    if app.client.last_error.as_deref() != Some(err.as_str()) {
                        if ui
                            .alert(err)
                            .title(t(zh, "Connection error", "连接错误"))
                            .danger()
                            .closable()
                            .closed()
                        {
                            app.client.health_error = None;
                        }
                    }
                }
            }
        });
}

fn content(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    let theme = ui.theme();
    ui.column()
        .w_fill()
        .fill()
        .bg(theme.background)
        .children(|ui| {
            page_header(app, ui, narrow);
            notices(app, ui, narrow);

            match app.client.page {
                NavPage::Home | NavPage::Profiles | NavPage::Tailscale | NavPage::Settings => {
                    ui.scroll().w_fill().fill().children(|ui| {
                        let pad = if narrow { 18 } else { 28 };
                        let gap = if narrow { 24 } else { 32 };
                        ui.column()
                            .w_fill()
                            .px(pad)
                            .py(pad)
                            .gap(gap)
                            .children(|ui| match app.client.page {
                                NavPage::Home => home::view(app, ui, narrow),
                                NavPage::Profiles => profiles::view(app, ui, narrow),
                                NavPage::Tailscale => tailscale::view(app, ui, narrow),
                                _ => settings::view(app, ui),
                            });
                    });
                }
                NavPage::Proxies | NavPage::Connections | NavPage::Rules | NavPage::Logs => {
                    let pad = if narrow { 18 } else { 28 };
                    ui.column()
                        .w_fill()
                        .fill()
                        .px(pad)
                        .pt(20)
                        .pb(if narrow { 16 } else { 24 })
                        .gap(14)
                        .children(|ui| match app.client.page {
                            NavPage::Proxies => proxies::view(app, ui),
                            NavPage::Connections => connections::view(app, ui, narrow),
                            NavPage::Rules => rules::view(app, ui, narrow),
                            _ => logs::view(app, ui),
                        });
                }
            }
        });
}

pub fn shell(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let (width, _) = ui.window_size();
    let narrow = width < 920.0 || cfg!(any(target_os = "android", target_os = "ios"));
    let bg = ui.theme().background;
    ui.column().w_fill().h_fill().bg(bg).children(|ui| {
        if narrow {
            ui.column()
                .w_fill()
                .fill()
                .children(|ui| content(app, ui, true));
            bottom_nav(app, ui);
        } else {
            ui.row().w_fill().fill().items_stretch().children(|ui| {
                sidebar(app, ui);
                ui.column()
                    .fill()
                    .h_fill()
                    .children(|ui| content(app, ui, false));
            });
        }
    });
}

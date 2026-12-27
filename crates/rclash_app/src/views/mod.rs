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

fn emit_message_toasts(app: &mut RclashApp, ui: &mut Ui<'_>) {
    use crate::client::MsgKind;
    ui.set_toast_position(cpui::ToastPosition::TopCenter);
    let pending: Vec<_> = std::mem::take(&mut app.client.pending_toasts);
    for (text, kind) in pending {
        match kind {
            MsgKind::Success => {
                ui.toast(text).success().duration(std::time::Duration::from_secs(4));
            }
            MsgKind::Info => {
                ui.toast(text).primary().duration(std::time::Duration::from_secs(4));
            }
            MsgKind::Error => {
                let hint = t(app.is_zh(), "Saved in Messages (top right)", "已保存到右上角「消息」中，可随时查看");
                ui.toast(text)
                    .danger()
                    .description(hint)
                    .duration(std::time::Duration::from_secs(5));
            }
        }
    }
}

fn notices(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    // Persistent core-health failure still keeps a banner; transient notices/errors go to Toast + Message Center.
    if app.client.health != Health::Error {
        return;
    }
    let Some(err) = app.client.health_error.clone() else {
        return;
    };
    if app.client.messages.iter().all(|m| m.text != err) {
        app.client.push_message(crate::client::MsgKind::Error, err.clone());
    }
    let zh = app.is_zh();
    ui.column()
        .w_fill()
        .px(if narrow { 16 } else { 28 })
        .pt(12)
        .gap(8)
        .children(|ui| {
            if ui
                .alert(format!("{err}（{}）", t(zh, "Saved in Messages (top right)", "已同步保存到右上角消息中")))
                .title(t(zh, "Connection error", "连接错误"))
                .danger()
                .closable()
                .closed()
            {
                app.client.health_error = None;
            }
        });
}

fn message_center_sheet(app: &mut RclashApp, ui: &mut Ui<'_>) {
    use crate::client::MsgKind;
    let zh = app.is_zh();
    let open = ui.is_dialog_open("message-center-sheet");
    if !open {
        return;
    }
    ui.sheet("message-center-sheet")
        .title(t(zh, "Messages", "消息中心"))
        .side(cpui::Side::Right)
        .children(|ui| {
            let count = app.client.messages.len();
            ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                ui.text(format!("{} ({count})", t(zh, "History", "历史记录"))).text_sm().muted();
                ui.spacer();
                if ui
                    .button(t(zh, "Copy all", "复制全部"))
                    .outline()
                    .small()
                    .icon(IconName::Copy)
                    .clicked()
                    && count > 0
                {
                    let mut all = String::new();
                    for m in app.client.messages.iter().rev() {
                        let tag = match m.kind {
                            MsgKind::Info => "INFO",
                            MsgKind::Success => "OK",
                            MsgKind::Error => "ERR",
                        };
                        all.push_str(&format!("[{}] [{}] {}
", m.time, tag, m.text));
                    }
                    crate::platform::copy_text(&all);
                    app.client.push_message(MsgKind::Info, "Copied all messages to clipboard".into());
                }
                if ui
                    .button(t(zh, "Clear", "清空"))
                    .danger()
                    .outline()
                    .small()
                    .icon(IconName::Trash)
                    .clicked()
                {
                    app.client.clear_messages();
                }
            });
            divider(ui);
            if count == 0 {
                ui.empty(t(zh, "No messages yet", "暂无消息"))
                    .icon(IconName::Bell)
                    .description(t(zh, "Notifications and errors will be saved here.", "所有操作通知和报错都会自动归档在这里。"));
                return;
            }
            let items: Vec<(u64, String, String, u8)> = app
                .client
                .messages
                .iter()
                .map(|m| {
                    let tone = match m.kind {
                        MsgKind::Info => 0u8,
                        MsgKind::Success => 1,
                        MsgKind::Error => 2,
                    };
                    (m.id, m.time.clone(), m.text.clone(), tone)
                })
                .collect();
            let mut to_remove: Option<u64> = None;
            ui.scroll().w_fill().fill().children(|ui| {
                ui.column().w_fill().gap(10).py(8).children(|ui| {
                    for (id, time, text, tone) in items {
                        ui.container(
                            Style::column()
                                .w_fill()
                                .p(10)
                                .gap(6)
                                .rounded(8)
                                .bg(ui.theme().muted)
                                .border(1, ui.theme().border),
                        )
                        .children(|ui| {
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                ui.text(&time).text_sm().mono().muted();
                                match tone {
                                    1 => { ui.badge("OK").success(); }
                                    2 => { ui.badge("ERR").danger(); }
                                    _ => { ui.badge("INFO"); }
                                }
                                ui.spacer();
                                if ui.button(t(zh, "Copy", "复制")).ghost().small().clicked() {
                                    crate::platform::copy_text(&text);
                                }
                                if ui.button(t(zh, "Delete", "删除")).ghost().small().clicked() {
                                    to_remove = Some(id);
                                }
                            });
                            ui.text(&text).text_sm().selectable().w_fill();
                        });
                    }
                });
            });
            if let Some(rid) = to_remove {
                app.client.remove_message(rid);
            }
        });
}

fn icon_nav_button(
    ui: &mut Ui<'_>,
    current: &mut NavPage,
    nav: NavPage,
    zh: bool,
    active_conns: usize,
) {
    let theme = ui.theme();
    let selected = *current == nav;
    let bg = if selected {
        theme.muted
    } else {
        theme.surface.alpha(0.0)
    };
    let hover = theme.muted;
    let fg = if selected {
        theme.foreground
    } else {
        theme.muted_foreground
    };
    let ((), resp) = ui
        .row()
        .size(40, 34)
        .rounded(theme.radius)
        .bg(bg)
        .hover(move |s| s.bg(hover))
        .center()
        .children_with_response(|ui| {
            ui.icon(nav_icon(nav)).size(17).text_color(fg);
        });
    let mut tip = nav_label(nav, zh).to_owned();
    if nav == NavPage::Connections && active_conns > 0 {
        tip = format!("{} ({})", tip, active_conns);
    }
    if resp.hovered() {
        ui.tooltip(&resp, tip);
    }
    if resp.clicked() {
        *current = nav;
    }
}

fn ts_nav_sidebar_item(app: &mut RclashApp, ui: &mut Ui<'_>, page: &mut NavPage) {
    let theme = ui.theme();
    let on = app.client.prefs.tailscale.enable;
    let selected = *page == NavPage::Tailscale;
    // Enabled -> bright foreground; disabled (not enabled yet) -> muted grey, brightens on hover.
    let fg = if selected || on {
        theme.foreground
    } else {
        theme.muted_foreground
    };
    let bg = if selected {
        theme.muted
    } else {
        theme.surface.alpha(0.0)
    };
    let ((), resp) = ui
        .row()
        .w_fill()
        .h(28)
        .px(8)
        .gap(8)
        .items_center()
        .rounded(theme.radius)
        .bg(bg)
        .hover(move |s| s.bg(theme.muted))
        .children_with_response(|ui| {
            ui.icon(IconName::Shield).size(16).text_color(fg);
            ui.text("Tailscale").text_color(fg).truncate();
            ui.spacer();
            if on {
                ui.badge("ON").success();
            }
        });
    if resp.clicked() {
        *page = NavPage::Tailscale;
    }
}

fn sidebar(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let zh = app.is_zh();
    let theme = ui.theme();
    let collapsed = app.client.prefs.sidebar_collapsed;
    let width = if collapsed { 60.0 } else { 212.0 };

    ui.column()
        .w(width)
        .h_fill()
        .px(if collapsed { 8 } else { 10 })
        .py(14)
        .bg(theme.surface)
        .children(|ui| {
            ui.row()
                .w_fill()
                .px(if collapsed { 0 } else { 6 })
                .h(32)
                .gap(8)
                .items_center()
                .justify_between()
                .children(|ui| {
                    if !collapsed {
                        ui.icon(IconName::Shield).size(18).text_color(theme.accent);
                        ui.text(crate::app::APP_NAME)
                            .font_semibold()
                            .truncate()
                            .w_fill();
                        if ui
                            .button("")
                            .icon(IconName::SidebarCollapsed)
                            .icon_only()
                            .small()
                            .ghost()
                            .tooltip(t(zh, "Collapse sidebar", "收起侧栏"))
                            .clicked()
                        {
                            app.client.prefs.sidebar_collapsed = true;
                            app.client.save_prefs();
                        }
                    }
                });
            if collapsed {
                ui.row().w_fill().justify_center().children(|ui| {
                    if ui
                        .button("")
                        .icon(IconName::ChevronRight)
                        .icon_only()
                        .small()
                        .ghost()
                        .tooltip(t(zh, "Expand sidebar", "展开侧栏"))
                        .clicked()
                    {
                        app.client.prefs.sidebar_collapsed = false;
                        app.client.save_prefs();
                    }
                });
            }

            ui.container(Style::default().h(8)).children(|_| {});

            let mut page = app.client.page;
            if collapsed {
                let pages = [
                    NavPage::Home,
                    NavPage::Proxies,
                    NavPage::Profiles,
                    NavPage::Tailscale,
                    NavPage::Connections,
                    NavPage::Rules,
                    NavPage::Logs,
                    NavPage::Settings,
                ];
                ui.column().w_fill().gap(4).items_center().children(|ui| {
                    for (i, nav) in pages.into_iter().enumerate() {
                        if i == 3 {
                            divider(ui);
                        }
                        if i == 4 || i == 7 {
                            divider(ui);
                        }
                        icon_nav_button(
                            ui,
                            &mut page,
                            nav,
                            zh,
                            app.client.connections.active_count(),
                        );
                    }
                });
            } else {
                ui.sidebar_label(t(zh, "Network", "网络"));
                ui.column().w_fill().gap(2).children(|ui| {
                    for nav in [NavPage::Home, NavPage::Proxies, NavPage::Profiles] {
                        ui.sidebar_item(&mut page, nav, nav_label(nav, zh))
                            .icon(nav_icon(nav));
                    }
                });
                ui.column().w_fill().gap(2).children(|ui| {
                    ts_nav_sidebar_item(app, ui, &mut page);
                });
                ui.sidebar_label(t(zh, "Observe", "观测"));
                ui.column().w_fill().gap(2).children(|ui| {
                    for nav in [NavPage::Connections, NavPage::Rules, NavPage::Logs] {
                        let item = ui
                            .sidebar_item(&mut page, nav, nav_label(nav, zh))
                            .icon(nav_icon(nav));
                        if nav == NavPage::Connections && app.client.connections.active_count() > 0
                        {
                            item.badge(app.client.connections.active_count());
                        }
                    }
                });
                ui.container(Style::default().h(4)).children(|_| {});
                ui.column().w_fill().gap(2).children(|ui| {
                    ui.sidebar_item(
                        &mut page,
                        NavPage::Settings,
                        nav_label(NavPage::Settings, zh),
                    )
                    .icon(nav_icon(NavPage::Settings));
                });
            }
            if page != app.client.page {
                app.client.page = page;
            }

            ui.spacer();
            divider(ui);
            ui.column().w_fill().px(8).pt(10).gap(4).children(|ui| {
                if collapsed {
                    ui.row().w_fill().justify_center().children(|ui| {
                        let c = health_color(&theme, app.client.health);
                        dot(ui, c);
                    });
                } else {
                    ui.row().w_fill().gap(6).items_center().children(|ui| {
                        let c = health_color(&theme, app.client.health);
                        dot(ui, c);
                        ui.text(status_label(app.client.health, zh))
                            .text_sm()
                            .truncate();
                    });
                    ui.text(match &app.client.version {
                        Some(v) => format!("Core {}", v.version),
                        None => format!("v{}", env!("CARGO_PKG_VERSION")),
                    })
                    .text_sm()
                    .mono()
                    .muted()
                    .truncate();
                }
            });
        });
    ui.container(Style::default().w(1).h_fill().bg(theme.border))
        .children(|_| {});
}

fn bottom_nav(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let zh = app.is_zh();
    let theme = ui.theme();
    let current = app.client.page;
    let is_primary = NavPage::PRIMARY.contains(&current);

    // Non-primary pages stay reachable through a "More" sheet above the 4-item bar, so
    // narrow phones (even 280-320dp) never squeeze 7 labels or overflow.
    if !is_primary {
        ui.column().w_fill().bg(theme.surface).children(|ui| {
            divider(ui);
            ui.column().w_fill().px(12).py(8).gap(4).children(|ui| {
                {
                    let ts_active = app.client.page == NavPage::Tailscale;
                    let bg = if ts_active {
                        theme.accent.alpha(0.16)
                    } else {
                        theme.muted
                    };
                    let fg = if ts_active {
                        theme.accent
                    } else {
                        theme.foreground
                    };
                    let ((), resp) = ui
                        .row()
                        .w_fill()
                        .py(10)
                        .gap(8)
                        .rounded(theme.radius)
                        .bg(bg)
                        .center()
                        .children_with_response(|ui| {
                            ui.icon(IconName::Shield).size(15).text_color(fg);
                            ui.text(t(zh, "Tailscale mesh networking", "Tailscale 组网"))
                                .text_sm()
                                .text_color(fg);
                        });
                    if resp.clicked() {
                        app.client.page = NavPage::Tailscale;
                    }
                }
                for group in [[NavPage::Connections, NavPage::Rules, NavPage::Logs]] {
                    ui.row().w_fill().gap(8).children(|ui| {
                        for nav in group {
                            let active = current == nav;
                            let bg = if active {
                                theme.accent.alpha(0.16)
                            } else {
                                theme.muted
                            };
                            let fg = if active {
                                theme.accent
                            } else {
                                theme.foreground
                            };
                            let hover = theme.muted;
                            let ((), resp) = ui
                                .row()
                                .w_fill()
                                .py(10)
                                .gap(6)
                                .rounded(theme.radius)
                                .bg(bg)
                                .hover(move |s| s.bg(hover))
                                .center()
                                .children_with_response(|ui| {
                                    ui.icon(nav_icon(nav)).size(15).text_color(fg);
                                    ui.text(nav_label(nav, zh)).text_sm().text_color(fg);
                                });
                            if resp.clicked() {
                                app.client.page = nav;
                            }
                        }
                    });
                }
            });
        });
    }

    ui.column().w_fill().bg(theme.surface).children(|ui| {
        divider(ui);
        ui.row().w_fill().px(8).py(6).gap(4).children(|ui| {
            for nav in NavPage::PRIMARY {
                let active = is_primary && current == nav;
                let bg = if active {
                    theme.muted
                } else {
                    theme.surface.alpha(0.0)
                };
                let hover = theme.muted;
                let fg = if active {
                    theme.accent
                } else {
                    theme.muted_foreground
                };
                let ((), resp) = ui
                    .column()
                    .w_fill()
                    .py(6)
                    .gap(2)
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius)
                    .bg(bg)
                    .hover(move |s| s.bg(hover))
                    .children_with_response(|ui| {
                        ui.icon(nav_icon(nav)).size(18).text_color(fg);
                        ui.text(nav_label(nav, zh)).text_sm().text_color(fg);
                    });
                if resp.clicked() {
                    app.client.page = nav;
                }
            }
            // 5th slot: Connections/Observe switcher entry that keeps all secondary pages reachable
            let more_active = !is_primary;
            let bg = if more_active {
                theme.muted
            } else {
                theme.surface.alpha(0.0)
            };
            let fg = if more_active {
                theme.accent
            } else {
                theme.muted_foreground
            };
            let hover = theme.muted;
            let ((), resp) = ui
                .column()
                .w_fill()
                .py(6)
                .gap(2)
                .items_center()
                .justify_center()
                .rounded(theme.radius)
                .bg(bg)
                .hover(move |s| s.bg(hover))
                .children_with_response(|ui| {
                    ui.icon(IconName::Menu).size(18).text_color(fg);
                    ui.text(t(zh, "More", "更多")).text_sm().text_color(fg);
                });
            if resp.clicked() {
                // Toggle to Connections (top item in the non-primary strip) or back to primary
                app.client.page = if more_active {
                    NavPage::Home
                } else {
                    NavPage::Connections
                };
            }
        });
    });
}

fn page_header(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    let zh = app.is_zh();
    let page = app.client.page;
    let theme = ui.theme();
    ui.column().w_fill().bg(theme.background).children(|ui| {
        ui.row()
            .w_fill()
            .px(if narrow { 18 } else { 28 })
            .py(12)
            .gap(10)
            .items_center()
            .children(|ui| {
                if narrow && !NavPage::PRIMARY.contains(&page) && page != NavPage::Tailscale {
                    if ui
                        .button(t(zh, "Back", "返回"))
                        .icon(IconName::ChevronLeft)
                        .ghost()
                        .small()
                        .clicked()
                    {
                        app.client.page = page.primary();
                    }
                }
                ui.heading(nav_label(page, zh));
                ui.spacer();
                match app.client.health {
                    Health::Connected => {
                        if !narrow {
                            if let Some(v) = &app.client.version {
                                ui.text(&v.version).text_sm().mono().muted();
                            }
                        }
                        let c = health_color(&theme, app.client.health);
                        dot(ui, c);
                        ui.text(status_label(app.client.health, zh))
                            .text_sm()
                            .muted();
                    }
                    _ => health_badge(ui, app.client.health, zh),
                }
                {
                    let count = app.client.messages.len();
                    let label = if count > 0 {
                        format!("消息 ({count})")
                    } else {
                        t(zh, "Messages", "消息").to_string()
                    };
                    if ui
                        .button(label)
                        .icon(IconName::Bell)
                        .outline()
                        .small()
                        .clicked()
                    {
                        ui.open_dialog("message-center-sheet");
                    }
                }
            });
        divider(ui);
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
    emit_message_toasts(app, ui);
    message_center_sheet(app, ui);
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

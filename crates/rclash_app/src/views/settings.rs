use super::{block, t};
use crate::app::RclashApp;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use cpui::IconName;
use cpui::{Color, Ui};
use rclash_core::config::{
    CoreChannel, CoreEngine, SubscriptionProxyMode, SupportedLocale, ThemeMode, CUSTOM_PALETTE_ID,
};
use rclash_core::models::{LogLevel, RoutingMode};
use rclash_core::theme::PaletteSpec;

fn is_desktop() -> bool {
    !cfg!(any(target_os = "android", target_os = "ios"))
}

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let zh = app.is_zh();
    appearance(app, ui, zh);
    runtime(app, ui, zh);
    capabilities_section(app, ui, zh);
    subscriptions(app, ui, zh);
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        geodb_section(app, ui, zh);
        service_section(app, ui, zh);
    }
    general(app, ui, zh);
    diagnostics_section(app, ui, zh);
    about_section(app, ui, zh);
}

fn palette_label(id: &str, zh: bool) -> String {
    match id {
        "default" => "Default".into(),
        "moss-sage" => t(zh, "Moss Sage", "苔原青").into(),
        "claude" => "Claude".into(),
        "macos" => "macOS".into(),
        "tokyo-night" => "Tokyo Night".into(),
        "nord" => "Nord".into(),
        "github" => "GitHub".into(),
        "solarized" => "Solarized".into(),
        "one-dark" => "One Dark".into(),
        _ => "Custom".into(),
    }
}

fn locale_label(locale: SupportedLocale) -> &'static str {
    match locale {
        SupportedLocale::ZhCn => "简体中文",
        _ => "English",
    }
}

fn appearance(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    block(ui, t(zh, "Appearance", "外观"), "", |ui| {
        let mode_opts = [
            (ThemeMode::System, t(zh, "System", "跟随系统")),
            (ThemeMode::Light, t(zh, "Light", "浅色")),
            (ThemeMode::Dark, t(zh, "Dark", "深色")),
        ];
        form_rows(ui, |ui| {
            ui.field(t(zh, "Theme", "主题")).children(|ui| {
                let mut mode = app.client.prefs.theme_mode;
                if ui.select(&mut mode, &mode_opts).w_fill().changed() {
                    app.client.prefs.theme_mode = mode;
                    app.client.save_prefs();
                }
            });

            ui.field(t(zh, "Palette", "调色板")).children(|ui| {
                let dark = ui.theme().is_dark();
                let mut ids: Vec<&str> = PaletteSpec::ALL_IDS.to_vec();
                ids.push(CUSTOM_PALETTE_ID);
                let opts: Vec<(String, String)> = ids
                    .iter()
                    .map(|id| (id.to_string(), palette_label(id, zh)))
                    .collect();
                let mut cur = app.client.prefs.palette.clone();
                if ui.select(&mut cur, &opts).w_fill().changed() {
                    app.client.prefs.palette = cur;
                    app.client.save_prefs();
                }
                let preview_spec = PaletteSpec::resolve_with_custom(
                    &app.client.prefs.palette,
                    dark,
                    &app.client.prefs.custom_theme,
                );
                ui.text(format!(
                    "{}  ·  {}",
                    preview_spec.name,
                    if dark {
                        t(zh, "Dark", "深色")
                    } else {
                        t(zh, "Light", "浅色")
                    }
                ))
                .text_sm()
                .muted();
            });

            if app.client.prefs.palette == CUSTOM_PALETTE_ID {
                custom_palette_fields(app, ui, zh);
            }

            ui.field(t(zh, "Language", "语言")).children(|ui| {
                let opts = [
                    (SupportedLocale::ZhCn, locale_label(SupportedLocale::ZhCn)),
                    (SupportedLocale::En, locale_label(SupportedLocale::En)),
                ];
                let mut cur = app.client.prefs.effective_locale();
                if ui.select(&mut cur, &opts).w_fill().changed() {
                    app.client.prefs.locale = Some(cur);
                    app.client.save_prefs();
                }
            });

            ui.field(t(zh, "Scale", "界面缩放")).children(|ui| {
                ui.row().w_fill().gap(12).items_center().children(|ui| {
                    let mut zoom = app.client.prefs.ui_zoom;
                    if ui
                        .slider(&mut zoom, 0.8..=1.5)
                        .step(0.05)
                        .w_fill()
                        .changed()
                    {
                        app.client.prefs.ui_zoom = zoom;
                        app.client.save_prefs();
                    }
                    ui.text(format!("{:.0}%", app.client.prefs.ui_zoom * 100.0))
                        .text_sm()
                        .mono()
                        .muted()
                        .w(48);
                });
            });

            let before = app.client.prefs.reduce_motion;
            ui.switch(
                &mut app.client.prefs.reduce_motion,
                t(zh, "Reduce motion", "减少动态效果"),
            );
            if app.client.prefs.reduce_motion != before {
                app.client.save_prefs();
            }
            ui.text(t(
                zh,
                "Disables hover transitions, switch sliding, popup fade and smooth scrolling — widgets respond instantly.",
                "开启后悬停渐变、开关滑动、弹窗淡入淡出与滚轮平滑滚动全部关闭，界面即时响应、重绘更少。",
            )).text_sm().muted();
        });
    });
}

fn hex_to_cpui(s: &str, fallback: u32) -> Color {
    let clean = s.trim().trim_start_matches('#');
    u32::from_str_radix(clean, 16)
        .ok()
        .map(Color::hex)
        .unwrap_or_else(|| Color::hex(fallback))
}

fn custom_palette_fields(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let dark = ui.theme().is_dark();
    let spec = PaletteSpec::resolve_with_custom(
        &app.client.prefs.palette,
        dark,
        &app.client.prefs.custom_theme,
    );
    ui.field(t(zh, "Custom colors", "自定义颜色"))
        .children(|ui| {
            let to_cpui = |s: Option<&str>, r: u8, g: u8, b: u8| {
                hex_to_cpui(
                    s.unwrap_or(""),
                    (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
                )
            };
            let mut bg = to_cpui(
                app.client.prefs.custom_theme.variant(dark).bg.as_deref(),
                spec.bg.r,
                spec.bg.g,
                spec.bg.b,
            );
            let mut surface = to_cpui(
                app.client
                    .prefs
                    .custom_theme
                    .variant(dark)
                    .surface
                    .as_deref(),
                spec.surface.r,
                spec.surface.g,
                spec.surface.b,
            );
            let mut accent = to_cpui(
                app.client
                    .prefs
                    .custom_theme
                    .variant(dark)
                    .accent
                    .as_deref(),
                spec.accent.r,
                spec.accent.g,
                spec.accent.b,
            );
            let mut changed = false;
            ui.row().gap(12).flex_wrap().items_center().children(|ui| {
                ui.text(t(zh, "Bg", "背景")).text_sm().muted();
                changed |= ui.color_picker(&mut bg).changed();
                ui.text(t(zh, "Surface", "表面")).text_sm().muted();
                changed |= ui.color_picker(&mut surface).changed();
                ui.text(t(zh, "Accent", "强调色")).text_sm().muted();
                changed |= ui.color_picker(&mut accent).changed();
            });
            if changed {
                let rgb_hex = |c: Color| -> String {
                    let to8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
                    format!("#{:02x}{:02x}{:02x}", to8(c.r), to8(c.g), to8(c.b))
                };
                let ov = if dark {
                    &mut app.client.prefs.custom_theme.dark
                } else {
                    &mut app.client.prefs.custom_theme.light
                };
                ov.bg = Some(rgb_hex(bg));
                ov.surface = Some(rgb_hex(surface));
                ov.accent = Some(rgb_hex(accent));
                app.client.save_prefs();
            }
        });
}

fn runtime(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    block(ui, t(zh, "Core & network", "内核与网络"), "", |ui| {
        let mode_opts = [
            (RoutingMode::Rule, t(zh, "Rule", "规则")),
            (RoutingMode::Global, t(zh, "Global", "全局")),
            (RoutingMode::Direct, t(zh, "Direct", "直连")),
        ];
        form_rows(ui, |ui| {
            ui.field(t(zh, "Default mode", "默认路由模式"))
                .children(|ui| {
                    let mut mode = app.client.prefs.routing_mode;
                    if ui.select(&mut mode, &mode_opts).w_fill().changed() {
                        app.client.prefs.routing_mode = mode;
                        app.client.save_prefs();
                    }
                });
            ui.text(t(zh, "Engine, channel, custom path, port and proxy bypass changes take effect after restarting the core.", "修改内核引擎、更新通道、自定义路径或端口后，需重启内核生效。")).text_sm().muted();
            if is_desktop() {
                ui.field(t(zh, "Core engine", "内核引擎")).children(|ui| {
                    let opts: Vec<(CoreEngine, &str)> = CoreEngine::ALL
                        .iter()
                        .map(|e| (*e, e.display_name()))
                        .collect();
                    let mut engine = app.client.prefs.core_engine;
                    if ui.select(&mut engine, &opts).w_fill().changed() {
                        app.client.prefs.core_engine = engine;
                        app.client.save_prefs();
                    }
                });
                ui.field(t(zh, "Channel", "更新通道")).children(|ui| {
                    let opts = [
                        (CoreChannel::Stable, t(zh, "Stable", "稳定版")),
                        (CoreChannel::Alpha, t(zh, "Alpha", "预览版")),
                        (CoreChannel::Custom, t(zh, "Custom", "自定义")),
                    ];
                    let mut channel = app.client.prefs.core_channel;
                    if ui.select(&mut channel, &opts).w_fill().changed() {
                        app.client.prefs.core_channel = channel;
                        app.client.save_prefs();
                    }
                });
                ui.field(t(zh, "Custom core path", "自定义内核路径"))
                    .children(|ui| {
                        let mut path = app
                            .client
                            .prefs
                            .custom_core_path
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default();
                        if ui
                            .text_input(&mut path)
                            .placeholder("bundled")
                            .w_fill()
                            .changed()
                        {
                            app.client.prefs.custom_core_path = if path.trim().is_empty() {
                                None
                            } else {
                                Some(std::path::PathBuf::from(path.trim()))
                            };
                            app.client.save_prefs();
                        }
                    });
                ui.field(t(zh, "Mixed port", "混合端口")).children(|ui| {
                    let mut port = app.client.prefs.managed_mixed_port;
                    if ui.number_input(&mut port, 1024..=65535).w(160).changed() {
                        app.client.prefs.managed_mixed_port = port;
                        app.client.save_prefs();
                    }
                });
            }
        });
        extra_runtime_fields(app, ui, zh);
        if is_desktop() {
            outbound_interface_block(app, ui, zh);
        }
    });
}

fn extra_runtime_fields(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    form_rows(ui, |ui| {
        if is_desktop() {
            let before_lan = app.client.prefs.managed_allow_lan;
            ui.switch(
                &mut app.client.prefs.managed_allow_lan,
                t(zh, "Allow LAN connections", "允许局域网连接"),
            );
            if app.client.prefs.managed_allow_lan != before_lan {
                app.client.save_prefs();
            }
            let before_v6 = app.client.prefs.managed_ipv6;
            ui.switch(&mut app.client.prefs.managed_ipv6, "IPv6");
            if app.client.prefs.managed_ipv6 != before_v6 {
                app.client.save_prefs();
            }
        }
        ui.field(t(zh, "Log level", "日志级别")).children(|ui| {
            let opts = [
                (
                    LogLevel::Silent,
                    t(zh, "Silent (no logs)", "Silent（完全静默，不记录）"),
                ),
                (LogLevel::Error, "Error"),
                (LogLevel::Warning, "Warning"),
                (LogLevel::Info, "Info"),
                (LogLevel::Debug, "Debug"),
            ];
            let mut level = app.client.prefs.managed_log_level;
            if ui.select(&mut level, &opts).w_fill().changed() {
                app.client.set_core_log_level(level);
                app.client.prefs.managed_log_level = level;
                app.client.save_prefs();
            }
        });
        ui.field(t(zh, "Delay URL", "测速地址")).children(|ui| {
            if ui
                .text_input(&mut app.client.prefs.delay_test_url)
                .w_fill()
                .changed()
            {
                app.client.save_prefs();
            }
        });
        ui.field(t(zh, "Delay timeout", "延迟超时 (ms)"))
            .children(|ui| {
                let mut timeout = app.client.prefs.delay_test_timeout_ms;
                if ui.number_input(&mut timeout, 1000..=30000).w(160).changed() {
                    app.client.prefs.delay_test_timeout_ms = timeout;
                    app.client.save_prefs();
                }
            });
        if is_desktop() {
            let mut fail_closed = app.client.prefs.fail_closed;
            if ui
                .switch(
                    &mut fail_closed,
                    t(zh, "Fail-closed on crash", "断网保护（防真实 IP 泄露）"),
                )
                .changed()
            {
                app.client.prefs.fail_closed = fail_closed;
                app.client.save_prefs();
            }
            ui.text(t(zh, "While auto-restarting after a core crash, keep system proxy pointing at the local port so traffic never bypasses the proxy directly. Dead proxy is still cleared after all retries fail or on manual stop.", "内核崩溃自动重启期间保持系统代理指向本地端口，避免重启瞬间流量绕过代理直连泄露真实 IP；全部重试失败或手动停止内核时仍会自动恢复。")).text_sm().muted();
            let mut port_fb = app.client.prefs.port_fallback;
            if ui
                .switch(
                    &mut port_fb,
                    t(zh, "Auto-shift occupied port", "混合端口被占用时自动顺延"),
                )
                .changed()
            {
                app.client.prefs.port_fallback = port_fb;
                app.client.save_prefs();
            }
            ui.text(t(zh, "If the configured mixed port is used by another app, pick the next available port automatically instead of failing to start.", "当配置的混合端口被其他程序占用时，自动顺延选择下一个空闲端口启动，并同步更新系统代理。")).text_sm().muted();
            ui.field(t(zh, "Proxy bypass", "代理绕过列表"))
                .children(|ui| {
                    let mut bypass = app.client.prefs.sysproxy_bypass.join(", ");
                    if ui
                        .text_input(&mut bypass)
                        .placeholder("localhost, 127.*, <local>")
                        .w_fill()
                        .changed()
                    {
                        app.client.prefs.sysproxy_bypass = bypass
                            .split(|c| c == ',' || c == '\n' || c == ';')
                            .map(|s| s.trim().to_owned())
                            .filter(|s| !s.is_empty())
                            .collect();
                        app.client.save_prefs();
                    }
                });
        }
    });
}

fn capabilities_section(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    use rclash_core::capabilities::BackendCapabilities;
    let caps = app.client.capabilities;
    let hint = if caps.is_managed || cfg!(target_os = "android") {
        app.client.prefs.core_engine.display_name()
    } else {
        ""
    };
    let vstr = app
        .client
        .version
        .as_ref()
        .map(|v| v.version.as_str())
        .unwrap_or("");
    let kind = BackendCapabilities::detect_engine_kind(hint, vstr);
    let engine = match kind {
        "concord" => "Concord",
        "mihomo" => "Mihomo",
        "meow" => "Meow",
        "clash-rs" => "clash-rs",
        _ => t(zh, "Unknown", "未识别"),
    };
    let rows = [
        (
            t(zh, "Rule disable / enable", "单条规则启用 / 禁用"),
            caps.can_disable_rules,
        ),
        (
            t(zh, "DNS / fake-ip cache flush", "DNS / fake-ip 缓存清理"),
            caps.can_flush_caches,
        ),
        (
            t(zh, "DNS query diagnostics", "DNS 查询诊断"),
            caps.can_query_dns,
        ),
        (
            t(
                zh,
                "Connection diagnostics (failure / timing)",
                "连接诊断（失败原因 / 阶段耗时）",
            ),
            caps.can_inspect_connections,
        ),
        (
            t(zh, "Provider healthcheck", "提供者健康检查"),
            caps.can_healthcheck_providers,
        ),
        (
            t(zh, "Tailscale mesh networking", "Tailscale 异地组网"),
            caps.can_manage_tailscale,
        ),
        (
            t(
                zh,
                "Runtime config patch (mode / TUN)",
                "运行时配置热更新（模式 / TUN）",
            ),
            caps.allow_runtime_config_patch,
        ),
        (
            t(zh, "System proxy control", "系统代理控制"),
            caps.can_control_sysproxy,
        ),
        (
            t(zh, "TUN control", "TUN 虚拟网卡控制"),
            caps.can_control_tun,
        ),
    ];
    block(ui, t(zh, "Core capabilities", "内核能力"), "", |ui| {
        ui.text(format!(
            "{}: {} · {}",
            t(zh, "Detected engine", "已识别内核"),
            engine,
            if vstr.is_empty() {
                t(zh, "not running", "未运行")
            } else {
                vstr
            }
        ))
        .text_sm()
        .mono()
        .muted();
        let theme = ui.theme();
        ui.grid(280).gap(8).children(|ui| {
            for (name, on) in rows {
                ui.row()
                    .w_fill()
                    .px(10)
                    .py(8)
                    .gap(8)
                    .items_center()
                    .justify_between()
                    .rounded(theme.radius)
                    .bg(theme.surface)
                    .border(1, theme.border)
                    .children(|ui| {
                        ui.text(name).text_sm().truncate();
                        if on {
                            ui.badge(t(zh, "On", "已启用")).success();
                        } else {
                            ui.badge(t(zh, "Off", "不支持"));
                        }
                    });
            }
        });
        ui.text(t(
            zh,
            "Capabilities are enabled from the detected engine and disabled automatically when the core rejects an API; unsupported actions are hidden instead of erroring.",
            "能力按识别到的内核自动点亮；内核拒绝某接口时自动熔断禁用，界面上直接隐藏不支持的操作，不会报错弹窗。",
        ))
        .text_sm()
        .muted();
    });
}

fn subscriptions(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    block(ui, t(zh, "Subscriptions", "订阅下载"), "", |ui| {
        form_rows(ui, |ui| {
            ui.field("User-Agent").children(|ui| {
                if ui
                    .text_input(&mut app.client.prefs.subscription_user_agent)
                    .w_fill()
                    .changed()
                {
                    app.client.save_prefs();
                }
            });
            ui.field(t(zh, "Download mode", "下载方式")).children(|ui| {
                let opts = [
                    (
                        SubscriptionProxyMode::AutoFallback,
                        t(zh, "Auto (direct then proxy)", "自动（直连失败后走代理）"),
                    ),
                    (SubscriptionProxyMode::Direct, t(zh, "Direct", "直连")),
                    (
                        SubscriptionProxyMode::ViaProxy,
                        t(zh, "Via proxy", "通过代理"),
                    ),
                ];
                let mut mode = app.client.prefs.subscription_proxy_mode;
                if ui.select(&mut mode, &opts).w_fill().changed() {
                    app.client.prefs.subscription_proxy_mode = mode;
                    app.client.save_prefs();
                }
            });
        });
    });
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn geodb_section(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    block(ui, "GeoDB", "", |ui| {
        let statuses = app.client.geodb_statuses.clone();
        for (i, asset) in statuses.iter().enumerate() {
            if i > 0 {
                super::divider(ui);
            }
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                ui.text(asset.name.as_str()).w_fill();
                ui.text(super::format_bytes(asset.size_bytes))
                    .text_sm()
                    .mono()
                    .muted();
                if asset.exists {
                    ui.text(t(zh, "Ready", "就绪")).text_sm().muted();
                } else {
                    ui.badge(t(zh, "Missing", "缺失")).danger();
                }
            });
        }
        ui.row().w_fill().justify_end().children(|ui| {
            if ui
                .button(t(zh, "Update GeoDB", "更新 GeoDB"))
                .icon(IconName::Download)
                .outline()
                .small()
                .loading(app.client.geodb_busy)
                .clicked()
            {
                app.client.update_geodb();
            }
        });
    });
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn service_section(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    block(ui, t(zh, "TUN Service", "TUN 系统服务"), "", |ui| {
        ui.row()
            .w_fill()
            .gap(12)
            .flex_wrap()
            .items_center()
            .children(|ui| {
                ui.text(t(zh, "Service status", "服务状态"))
                    .text_sm()
                    .muted();
                let success = ui.theme().success;
                if app.client.service_running {
                    ui.text(t(zh, "Installed", "已安装"))
                        .text_sm()
                        .text_color(success);
                } else {
                    ui.text(t(zh, "Not installed", "未安装")).text_sm().muted();
                }
                ui.spacer();
                if ui
                    .button(t(zh, "Install", "安装"))
                    .outline()
                    .small()
                    .loading(app.client.service_busy)
                    .clicked()
                {
                    app.client.install_service();
                }
                if ui
                    .button(t(zh, "Uninstall", "卸载"))
                    .outline()
                    .small()
                    .disabled(!app.client.service_running || app.client.service_busy)
                    .clicked()
                {
                    app.client.uninstall_service();
                }
            });
    });
}

fn general(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    block(ui, t(zh, "General", "通用"), "", |ui| {
        ui.column().w_fill().gap(12).children(|ui| {
            if is_desktop() {
                let before = app.client.prefs.launch_at_login;
                ui.switch(
                    &mut app.client.prefs.launch_at_login,
                    t(zh, "Launch at login", "开机启动"),
                );
                if app.client.prefs.launch_at_login != before {
                    let enabled = app.client.prefs.launch_at_login;
                    app.client.save_prefs();
                    let _ = crate::platform::set_launch_at_login(enabled);
                }
                let before = app.client.prefs.silent_start;
                ui.switch(
                    &mut app.client.prefs.silent_start,
                    t(zh, "Start minimized to tray", "静默启动到托盘"),
                );
                if app.client.prefs.silent_start != before {
                    app.client.save_prefs();
                }
                let before = app.client.prefs.tray_enabled;
                ui.switch(
                    &mut app.client.prefs.tray_enabled,
                    t(zh, "Show tray icon", "显示托盘图标"),
                );
                if app.client.prefs.tray_enabled != before {
                    app.client.save_prefs();
                }
            } else {
                ui.text(t(
                    zh,
                    "Managed by Android system settings",
                    "启动与后台行为由安卓系统管理",
                ))
                .text_sm()
                .muted();
            }
        });
    });
}

fn about_section(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    block(ui, t(zh, "About", "关于"), "", |ui| {
        ui.description_list().children(|list| {
            list.item("Rclash-CPUI")
                .text(format!("v{}", env!("CARGO_PKG_VERSION")));
            list.item(t(zh, "Core", "内核"))
                .text(match &app.client.version {
                    Some(v) => format!(
                        "{} {}",
                        app.client.prefs.core_engine.display_name(),
                        v.version
                    ),
                    None => t(zh, "Not running", "未运行").to_owned(),
                });
            if let Some(id) = app.client.prefs.active_endpoint_id.clone() {
                list.item(t(zh, "Endpoint", "端点")).text(id);
            }
        });
    });
}

/// Uses `ui.form()` (left-aligned label column) on wide layouts and stacked `ui.field`
/// rows on narrow mobile layouts so fixed-width controls never overflow the screen.
fn form_rows<R>(ui: &mut Ui<'_>, f: impl FnOnce(&mut Ui<'_>) -> R) -> R {
    if ui.available_width() < 540.0 || cfg!(any(target_os = "android", target_os = "ios")) {
        ui.column().w_fill().gap(16).children(f)
    } else {
        ui.form().children(f)
    }
}

fn outbound_interface_block(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let border = ui.theme().border;
    ui.container(cpui::Style::default().w_fill().h(1).bg(border))
        .children(|_| {});
    ui.text(t(zh, "Outbound network interface", "出口网卡绑定"))
        .font_medium();
    ui.text(t(
        zh,
        "Auto uses the OS-verified physical gateway. Manually selecting a Wi-Fi or Ethernet card forces proxy traffic out through it. Choice applies immediately.",
        "Auto（自动）由系统真实路由判定出口网卡。若同时连着网线和 Wi-Fi，手动选哪张，代理发往机场的流量就强制从哪张网卡出去（TUN 只是负责把流量收进内核，最后还得走一张物理网卡出门）。选择后立即生效。",
    )).text_sm().muted();

    let candidates = rclash_backend::list_interface_candidates_info();
    let auto_best = rclash_backend::best_egress_interface_name()
        .unwrap_or_else(|| t(zh, "System default", "系统默认路由").into());
    let auto_label = format!("{} · {}", t(zh, "Auto", "自动"), auto_best);
    let mut opts: Vec<(String, String)> = vec![(String::new(), auto_label)];
    let mut seen = std::collections::HashSet::new();
    for c in &candidates {
        if !seen.insert(c.name.clone()) {
            continue;
        }
        let virt = rclash_backend::is_virtual_interface_candidate(c);
        let tag = if virt {
            t(zh, "⚠ virtual", "⚠ 虚拟")
        } else {
            t(zh, "physical", "物理")
        };
        let state_tag = if c.is_up {
            ""
        } else {
            t(zh, " / ⚠ offline", " / ⚠ 未连接")
        };
        opts.push((
            c.name.clone(),
            format!("{}  [{} · {}{}]", c.name, c.description, tag, state_tag),
        ));
    }

    let mut selected = app
        .client
        .prefs
        .outbound_interface
        .clone()
        .unwrap_or_default();
    if !selected.is_empty() && !opts.iter().any(|(v, _)| *v == selected) {
        opts.push((
            selected.clone(),
            format!(
                "{}  (⚠ {})",
                selected,
                t(zh, "currently offline", "当前未连接")
            ),
        ));
    }

    let sel_w = ui.available_width().min(360.0);
    ui.row()
        .w_fill()
        .gap(10)
        .flex_wrap()
        .items_center()
        .children(|ui| {
            ui.row().w(sel_w).children(|ui| {
                ui.select(&mut selected, &opts).w_fill().changed();
            });
        });

    if app.client.prefs.outbound_interface.as_deref().unwrap_or("") != selected {
        let sel = if selected.trim().is_empty() {
            None
        } else {
            Some(selected.clone())
        };
        app.client.apply_outbound_interface(sel, true);
    }

    let cur_setting = app
        .client
        .prefs
        .outbound_interface
        .clone()
        .unwrap_or_default();

    // Fool-proofing warnings for risky manual selections or failed link tests
    let mut selected_warning: Option<String> = None;
    if !cur_setting.is_empty() {
        let found = candidates.iter().find(|c| c.name == cur_setting);
        match found {
            None => selected_warning = Some(t(zh, "The locked interface is currently not present on this system. Outbound proxy traffic may fail.", "你锁定的网卡当前不在系统中（可能已断开）。代理流量可能无法正常发出。").into()),
            Some(c) if !c.is_up => {
                selected_warning = Some(format!(
                    "{cur_setting} {}",
                    t(
                        zh,
                        "is offline; proxy traffic may not reach the internet through it.",
                        "当前处于未连接状态，代理可能无法通过它访问互联网。"
                    )
                ))
            }
            Some(c) if rclash_backend::is_virtual_interface_candidate(c) => {
                selected_warning = Some(format!(
                    "{} {}",
                    t(
                        zh,
                        "You manually selected a virtual interface:",
                        "你手动指定的是虚拟网卡："
                    ),
                    format!(
                        "{cur_setting}. {}",
                        t(
                            zh,
                            "Most virtual switches have no independent internet egress; binding it will likely cut off all proxy traffic.",
                            "多数虚拟交换机没有独立公网出口，绑定它很可能导致代理完全断网。"
                        )
                    )
                ));
            }
            Some(_) => {}
        }
    }

    if let Some(w) = selected_warning {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.column().w_fill().children(|ui| {
                ui.alert(w).warning();
            });
        });
        if ui
            .button(t(
                zh,
                "Switch back to Auto immediately",
                "一键切回 Auto（推荐）",
            ))
            .primary()
            .small()
            .clicked()
        {
            app.client.link_warning = None;
            app.client.apply_outbound_interface(None, true);
        }
    }
    if let Some(lw) = app.client.link_warning.clone() {
        ui.alert(lw).warning();
        if ui
            .button(t(
                zh,
                "Recover with Auto interface",
                "用 Auto 自动网卡恢复并测试",
            ))
            .primary()
            .small()
            .clicked()
        {
            app.client.apply_outbound_interface(None, true);
        }
    }

    ui.row()
        .w_fill()
        .gap(8)
        .flex_wrap()
        .items_center()
        .children(|ui| {
            if cur_setting.is_empty() {
                ui.badge(t(zh, "Auto mode", "自动模式"));
                ui.text(format!(
                    "{}: {}",
                    t(zh, "Effective interface", "当前生效网卡"),
                    app.client
                        .applied_iface_display()
                        .unwrap_or_else(|| auto_best.clone())
                ))
                .text_sm()
                .mono()
                .muted();
            } else {
                ui.badge(t(zh, "Manual lock", "手动锁定")).primary();
                ui.text(format!(
                    "{}: {}",
                    t(zh, "Locked to", "已锁定网卡"),
                    cur_setting
                ))
                .text_sm()
                .mono()
                .font_medium();
            }
            ui.spacer();
            if ui
                .button(t(zh, "Reapply & test", "重新应用并测试链路"))
                .outline()
                .small()
                .loading(app.client.interface_busy)
                .disabled(
                    app.client.interface_busy
                        || app.client.health != crate::client::Health::Connected,
                )
                .clicked()
            {
                let sel = if cur_setting.is_empty() {
                    None
                } else {
                    Some(cur_setting.clone())
                };
                app.client.apply_outbound_interface(sel, true);
            }
            if ui
                .button(t(zh, "Test link only", "仅测试当前链路"))
                .ghost()
                .small()
                .loading(app.client.interface_busy)
                .disabled(
                    app.client.interface_busy
                        || app.client.health != crate::client::Health::Connected,
                )
                .clicked()
            {
                app.client.test_link_now();
            }
        });
}

fn diagnostics_section(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    block(
        ui,
        t(zh, "Diagnostics & feedback", "诊断与反馈"),
        t(zh, "Redacted — never includes subscription URLs or keys", "严格脱敏，不包含订阅链接与密钥"),
        |ui| {
            let mut cached: String = ui.local("diag-report-text", String::new);
            ui.row().w_fill().gap(8).flex_wrap().children(|ui| {
                if ui
                    .button(t(zh, "Run diagnostics", "运行诊断"))
                    .outline()
                    .small()
                    .clicked()
                {
                    cached = collect_diag_text(app, true);
                    ui.local_mut("diag-report-text", String::new, |s| *s = cached.clone());
                }
                if ui
                    .button(t(zh, "Copy redacted report", "复制脱敏报告"))
                    .small()
                    .clicked()
                {
                    let text = collect_diag_text(app, false);
                    crate::platform::copy_text(&text);
                    app.client.notice = Some(
                        t(zh, "Redacted diagnostic report copied", "已复制脱敏诊断报告到剪贴板").into(),
                    );
                    cached = text;
                    ui.local_mut("diag-report-text", String::new, |s| *s = cached.clone());
                }
            });
            if !cached.is_empty() {
                ui.text(&cached).text_sm().mono().selectable();
            }
        },
    );
}

fn collect_diag_text(app: &mut RclashApp, _with_detail: bool) -> String {
    use rclash_backend::diagnose::{render_report, CheckStatus, DiagCheck};
    use rclash_core::models::LogLevel;
    let prefs = &app.client.prefs;
    let port = if app.client.config.mixed_port > 0 {
        app.client.config.mixed_port
    } else {
        prefs.managed_mixed_port
    };
    let mut checks = Vec::new();

    // 1. Core health
    let h = app.client.health;
    let h_name = format!("{h:?}");
    let (st, det) = match h {
        crate::client::Health::Connected => (
            CheckStatus::Pass,
            format!("connected ({} {})", prefs.core_engine.display_name(), app.client.version.as_ref().map(|v| v.version.as_str()).unwrap_or("unknown")),
        ),
        crate::client::Health::Disconnected => (CheckStatus::Warn, "core stopped".to_string()),
        _ => (CheckStatus::Warn, format!("state={h_name}")),
    };
    checks.push(DiagCheck { name: "Core".into(), status: st, detail: det });

    // 2. Mixed port listening
    let listen_ok = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        std::time::Duration::from_millis(300),
    )
    .is_ok();
    checks.push(DiagCheck {
        name: "Mixed port".into(),
        status: if listen_ok { CheckStatus::Pass } else { CheckStatus::Warn },
        detail: format!("port={port} listening={listen_ok}"),
    });

    // 3. System proxy ownership
    let sp_state = app.client.prefs.sysproxy_enabled;
    checks.push(DiagCheck {
        name: "System proxy".into(),
        status: if sp_state { CheckStatus::Pass } else { CheckStatus::Pass },
        detail: format!("pref_enabled={sp_state}"),
    });

    // 4. TUN & service
    checks.push(DiagCheck {
        name: "TUN & Service".into(),
        status: if prefs.tun_enabled && !app.client.service_running {
            CheckStatus::Warn
        } else {
            CheckStatus::Pass
        },
        detail: format!("tun_enabled={} service_running={}", prefs.tun_enabled, app.client.service_running),
    });

    // 5. Tailscale (status enum + peer count only, never IPs or tailnet name)
    if prefs.tailscale.enable {
        if let Some(ts) = &app.client.tailscale_status {
            checks.push(DiagCheck {
                name: "Tailscale".into(),
                status: if ts.state == "running" { CheckStatus::Pass } else { CheckStatus::Warn },
                detail: format!("state={} peers={} has_own_ip={}", ts.state, ts.peers.len(), !ts.own_ip.is_empty()),
            });
        } else {
            checks.push(DiagCheck {
                name: "Tailscale".into(),
                status: CheckStatus::Warn,
                detail: "enabled, status not fetched yet".into(),
            });
        }
    }

    // 6. Recent core error logs (count only in last 10 min)
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let recent_errors = app
        .client
        .logs
        .iter()
        .filter(|l| l.level == LogLevel::Error && (now.saturating_sub(l.timestamp_secs)) <= 600)
        .count();
    checks.push(DiagCheck {
        name: "Recent core errors".into(),
        status: if recent_errors > 10 { CheckStatus::Warn } else { CheckStatus::Pass },
        detail: format!("error_logs_last_10m={recent_errors}"),
    });

    let notes = vec![
        format!("profile_count={} mode={:?}", app.client.profile_index.profiles.len(), prefs.routing_mode),
        format!("reduce_motion={} zoom={}", prefs.reduce_motion, prefs.ui_zoom),
    ];
    render_report(env!("CARGO_PKG_VERSION"), std::env::consts::OS, &checks, &notes)
}

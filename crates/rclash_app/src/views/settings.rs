#[cfg(not(any(target_os = "android", target_os = "ios")))]
use super::format_bytes;
use super::{card, t};
use crate::app::RclashApp;
use cpui::Ui;
use rclash_core::config::{CoreChannel, CoreEngine, SupportedLocale, ThemeMode};
use rclash_core::models::{LogLevel, RoutingMode};
use rclash_core::theme::PaletteSpec;

fn is_desktop() -> bool {
    !cfg!(any(target_os = "android", target_os = "ios"))
}

fn section<R>(ui: &mut Ui<'_>, title: &str, f: impl FnOnce(&mut Ui<'_>) -> R) -> R {
    card(ui, |ui| {
        ui.text(title).text_size(16.0).font_bold();
        f(ui)
    })
}

fn field(ui: &mut Ui<'_>, label: &str, f: impl FnOnce(&mut Ui<'_>)) {
    if ui.available_width() < 520.0 {
        ui.column().w_fill().gap(6).py(4).children(|ui| {
            ui.text(label).text_sm().muted();
            f(ui);
        });
    } else {
        ui.row()
            .w_fill()
            .gap(16)
            .items_center()
            .py(4)
            .children(|ui| {
                ui.text(label).text_sm().muted().w(170.0);
                f(ui);
            });
    }
}

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let zh = app.is_zh();
    ui.scroll().w_fill().fill().children(|ui| {
        ui.column().w_fill().gap(20).children(|ui| {
            appearance(app, ui, zh);
            runtime(app, ui, zh);
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            geodb(app, ui, zh);
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            service_section(app, ui, zh);
            general(app, ui, zh);
            about(app, ui, zh);
        });
    });
}

fn appearance(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    section(ui, t(zh, "Appearance", "外观"), |ui| {
        field(ui, t(zh, "Theme", "主题"), |ui| {
            let options = [
                (ThemeMode::System, t(zh, "System", "跟随系统")),
                (ThemeMode::Light, t(zh, "Light", "浅色")),
                (ThemeMode::Dark, t(zh, "Dark", "深色")),
            ];
            let mut mode = app.client.prefs.theme_mode;
            if ui.select(&mut mode, &options).w(200.0).changed() {
                app.client.prefs.theme_mode = mode;
                app.client.save_prefs();
            }
        });
        field(ui, t(zh, "Palette", "调色板"), |ui| {
            let current = app.client.prefs.palette.clone();
            ui.row().gap(8).flex_wrap().children(|ui| {
                for id in PaletteSpec::ALL_IDS {
                    let selected = current == id;
                    let clicked = if selected {
                        ui.button(id).small().primary().clicked()
                    } else {
                        ui.button(id).small().outline().clicked()
                    };
                    if clicked && !selected {
                        app.client.prefs.palette = id.to_owned();
                        app.client.save_prefs();
                    }
                }
            });
        });
        field(ui, t(zh, "Language", "语言"), |ui| {
            let options: Vec<(SupportedLocale, String)> = SupportedLocale::ALL
                .iter()
                .map(|l| (*l, format!("{l:?}")))
                .collect();
            let mut current = app.client.prefs.effective_locale();
            if ui.select(&mut current, &options).w(200.0).changed() {
                app.client.prefs.locale = Some(current);
                app.client.save_prefs();
            }
        });
        field(ui, t(zh, "UI scale", "界面缩放"), |ui| {
            let mut zoom = app.client.prefs.ui_zoom;
            ui.slider(&mut zoom, 0.8..=1.5).step(0.05).w(260.0);
            if (zoom - app.client.prefs.ui_zoom).abs() > f32::EPSILON {
                app.client.prefs.ui_zoom = zoom;
                app.client.save_prefs();
            }
        });
        let before = app.client.prefs.reduce_motion;
        ui.switch(
            &mut app.client.prefs.reduce_motion,
            t(zh, "Reduce motion", "减少动效"),
        );
        if app.client.prefs.reduce_motion != before {
            app.client.save_prefs();
        }
    });
}

fn runtime(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    section(ui, t(zh, "Runtime", "运行"), |ui| {
        field(ui, t(zh, "Routing mode", "路由模式"), |ui| {
            let options = [
                (RoutingMode::Rule, t(zh, "Rule", "规则")),
                (RoutingMode::Global, t(zh, "Global", "全局")),
                (RoutingMode::Direct, t(zh, "Direct", "直连")),
            ];
            let mut mode = app.client.prefs.routing_mode;
            if ui.select(&mut mode, &options).w(200.0).changed() {
                app.client.prefs.routing_mode = mode;
                app.client.save_prefs();
            }
        });
        if is_desktop() {
            field(ui, t(zh, "Core engine", "内核引擎"), |ui| {
                let options: Vec<(CoreEngine, String)> = CoreEngine::ALL
                    .iter()
                    .map(|e| (*e, e.display_name().to_owned()))
                    .collect();
                let mut engine = app.client.prefs.core_engine;
                if ui.select(&mut engine, &options).w(200.0).changed() {
                    app.client.prefs.core_engine = engine;
                    app.client.save_prefs();
                }
            });
            field(ui, t(zh, "Core channel", "内核通道"), |ui| {
                let options = [
                    (CoreChannel::Stable, t(zh, "Stable", "稳定版")),
                    (CoreChannel::Alpha, t(zh, "Alpha", "测试版")),
                    (CoreChannel::Custom, t(zh, "Custom binary", "自定义二进制")),
                ];
                let mut channel = app.client.prefs.core_channel;
                if ui.select(&mut channel, &options).w(200.0).changed() {
                    app.client.prefs.core_channel = channel;
                    app.client.save_prefs();
                }
            });
            field(
                ui,
                t(zh, "Custom core path", "自定义内核路径"),
                |ui| {
                    let mut path = app
                        .client
                        .prefs
                        .custom_core_path
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    if ui.text_input(&mut path).w_fill().changed() {
                        app.client.prefs.custom_core_path = if path.trim().is_empty() {
                            None
                        } else {
                            Some(path.trim().into())
                        };
                        app.client.save_prefs();
                    }
                },
            );
            field(ui, t(zh, "Mixed port", "混合端口"), |ui| {
                let mut port = app.client.prefs.managed_mixed_port;
                if ui.number_input(&mut port, 1024..=65535).w(160.0).changed() {
                    app.client.prefs.managed_mixed_port = port;
                    app.client.save_prefs();
                }
            });
            ui.switch(
                &mut app.client.prefs.managed_allow_lan,
                t(zh, "Allow LAN", "允许局域网连接"),
            );
            ui.switch(&mut app.client.prefs.managed_ipv6, "IPv6");
            field(ui, t(zh, "Core log level", "内核日志级别"), |ui| {
                let options = [
                    (LogLevel::Silent, "silent"),
                    (LogLevel::Error, "error"),
                    (LogLevel::Warning, "warning"),
                    (LogLevel::Info, "info"),
                    (LogLevel::Debug, "debug"),
                ];
                let mut level = app.client.prefs.managed_log_level;
                if ui.select(&mut level, &options).w(200.0).changed() {
                    app.client.prefs.managed_log_level = level;
                    app.client.save_prefs();
                }
            });
        }
        field(ui, t(zh, "Delay test URL", "延迟测试地址"), |ui| {
            if ui
                .text_input(&mut app.client.prefs.delay_test_url)
                .w_fill()
                .changed()
            {
                app.client.save_prefs();
            }
        });
        field(ui, t(zh, "Delay timeout", "延迟超时"), |ui| {
            let mut timeout = app.client.prefs.delay_test_timeout_ms;
            if ui
                .number_input(&mut timeout, 1000..=30000)
                .w(160.0)
                .changed()
            {
                app.client.prefs.delay_test_timeout_ms = timeout;
                app.client.save_prefs();
            }
        });
        field(ui, t(zh, "Proxy bypass", "代理绕过列表"), |ui| {
            let mut bypass = app.client.prefs.sysproxy_bypass.join(", ");
            if ui.text_input(&mut bypass).w_fill().changed() {
                let parsed: Vec<String> = bypass
                    .split([',', '\n'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect();
                app.client.prefs.sysproxy_bypass = if parsed.is_empty() {
                    rclash_core::config::default_sysproxy_bypass()
                } else {
                    parsed
                };
                app.client.save_prefs();
            }
        });
    });
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn geodb(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let theme = ui.theme();
    section(ui, t(zh, "GeoDB resources", "GeoDB 资源"), |ui| {
        ui.text(t(
            zh,
            "Country.mmdb, geoip.dat, geosite.dat and ASN.mmdb are copied from the bundled resources on startup and can be refreshed here.",
            "Country.mmdb、geoip.dat、geosite.dat 与 ASN.mmdb 会在启动时从随包资源初始化，也可以在这里更新。",
        ))
        .text_sm()
        .muted();
        let statuses = app.client.geodb_statuses.clone();
        let geodb_columns = if ui.available_width() < 520.0 { 1 } else { 2 };
        ui.column().w_fill().gap(10).children(|ui| {
            for chunk in statuses.chunks(geodb_columns) {
                ui.row().w_fill().gap(12).children(|ui| {
                    for asset in chunk {
                        ui.row()
                            .w_fill()
                            .p(12)
                            .gap(8)
                            .items_center()
                            .rounded(10)
                            .bg(theme.background)
                            .bordered()
                            .children(|ui| {
                                ui.text(asset.name.as_str()).w_fill();
                                if asset.exists {
                                    ui.text(format_bytes(asset.size_bytes))
                                        .text_sm()
                                        .mono()
                                        .muted();
                                } else {
                                    ui.badge(t(zh, "Missing", "缺失")).danger();
                                }
                            });
                    }
                });
            }
        });
        ui.row().w_fill().justify_end().children(|ui| {
            if ui
                .button(if app.client.geodb_busy {
                    t(zh, "Updating...", "更新中...")
                } else {
                    t(zh, "Update GeoDB", "更新 GeoDB")
                })
                .primary()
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
    section(ui, t(zh, "TUN service", "TUN 服务"), |ui| {
        ui.text(t(
            zh,
            "The privileged helper service lets TUN mode run with kernel-level routing on Windows and macOS.",
            "提权辅助服务用于在 Windows 和 macOS 上以系统级路由运行 TUN 模式。",
        ))
        .text_sm()
        .muted();
        ui.row()
            .w_fill()
            .gap(12)
            .flex_wrap()
            .items_center()
            .children(|ui| {
                ui.text(t(zh, "Service status", "服务状态"))
                    .text_sm()
                    .muted();
                if app.client.service_running {
                    ui.badge(t(zh, "Installed", "已安装")).success();
                } else {
                    ui.badge(t(zh, "Not installed", "未安装"));
                }
                ui.spacer();
                if ui
                    .button(t(zh, "Install service", "安装服务"))
                    .primary()
                    .loading(app.client.service_busy)
                    .clicked()
                {
                    app.client.install_service();
                }
                if ui
                    .button(t(zh, "Uninstall", "卸载服务"))
                    .outline()
                    .disabled(app.client.service_busy)
                    .clicked()
                {
                    app.client.uninstall_service();
                }
            });
    });
}

fn general(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    section(ui, t(zh, "General", "通用"), |ui| {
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
                "Mobile uses remote endpoints or the native VPN host; local core subprocesses, tray, and auto-update are desktop-only.",
                "移动端通过远程端点或原生 VPN 宿主工作；本地内核子进程、托盘与自动更新仅在桌面端提供。",
            ))
            .text_sm()
            .muted();
        }
    });
}

fn about(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    section(ui, t(zh, "About", "关于"), |ui| {
        ui.text(format!(
            "{} {}",
            crate::app::APP_NAME,
            env!("CARGO_PKG_VERSION")
        ))
        .font_bold();
        ui.text(t(
            zh,
            "CPU-rendered immediate-mode client built with CPUI.",
            "基于 CPUI 的 CPU 渲染立即模式客户端。",
        ))
        .text_sm()
        .muted();
        if let Some(version) = &app.client.version {
            ui.text(format!(
                "{}: {} ({})",
                t(zh, "Core", "内核"),
                version.version,
                app.client.prefs.core_engine.display_name()
            ))
            .text_sm()
            .muted();
        }
        if let Some(endpoint) = &app.client.prefs.active_endpoint_id {
            ui.text(format!("{}: {}", t(zh, "Endpoint", "端点"), endpoint))
                .text_sm()
                .muted();
        }
    });
}

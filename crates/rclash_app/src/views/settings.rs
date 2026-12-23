use super::t;
use crate::app::RclashApp;
use cpui::Ui;
use rclash_core::config::{CoreChannel, CoreEngine, SupportedLocale, ThemeMode};
use rclash_core::models::{LogLevel, RoutingMode};
use rclash_core::theme::PaletteSpec;

fn is_desktop() -> bool {
    !cfg!(any(target_os = "android", target_os = "ios"))
}

fn section<R>(ui: &mut Ui<'_>, title: &str, f: impl FnOnce(&mut Ui<'_>) -> R) -> R {
    let theme = ui.theme();
    ui.column()
        .w_fill()
        .gap(10)
        .p(14)
        .rounded(10)
        .bg(theme.surface)
        .children(|ui| {
            ui.text(title).font_bold();
            f(ui)
        })
}

fn field(ui: &mut Ui<'_>, label: &str, f: impl FnOnce(&mut Ui<'_>)) {
    ui.row().w_fill().gap(12).items_center().children(|ui| {
        ui.text(label).text_sm().muted().w(150.0);
        f(ui);
    });
}

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>) {
    let zh = app.is_zh();
    ui.scroll().w_fill().fill().children(|ui| {
        ui.column().w_fill().gap(12).children(|ui| {
            appearance(app, ui, zh);
            runtime(app, ui, zh);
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
            if ui.select(&mut mode, &options).w(180.0).changed() {
                app.client.prefs.theme_mode = mode;
                app.client.save_prefs();
            }
        });
        field(ui, t(zh, "Palette", "调色板"), |ui| {
            let current = app.client.prefs.palette.clone();
            let options: Vec<(String, String)> = PaletteSpec::ALL_IDS
                .iter()
                .map(|id| ((*id).to_owned(), (*id).to_owned()))
                .collect();
            let mut selected = current.clone();
            if ui.select(&mut selected, &options).w(180.0).changed() && selected != current {
                app.client.prefs.palette = selected;
                app.client.save_prefs();
            }
        });
        field(ui, t(zh, "Language", "语言"), |ui| {
            let options: Vec<(SupportedLocale, String)> = SupportedLocale::ALL
                .iter()
                .map(|l| (*l, format!("{l:?}")))
                .collect();
            let mut current = app.client.prefs.effective_locale();
            if ui.select(&mut current, &options).w(180.0).changed() {
                app.client.prefs.locale = Some(current);
                app.client.save_prefs();
            }
        });
        field(ui, t(zh, "UI scale", "界面缩放"), |ui| {
            let mut zoom = app.client.prefs.ui_zoom;
            ui.slider(&mut zoom, 0.8..=1.5).step(0.05).w(220.0);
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
            if ui.select(&mut mode, &options).w(180.0).changed() {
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
                if ui.select(&mut engine, &options).w(180.0).changed() {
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
                if ui.select(&mut channel, &options).w(180.0).changed() {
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
                if ui.number_input(&mut port, 1024..=65535).w(140.0).changed() {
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
                if ui.select(&mut level, &options).w(180.0).changed() {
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
                crate::platform::set_launch_at_login(enabled);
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
        }
        if is_desktop() {
            let before = app.client.prefs.auto_update;
            ui.switch(
                &mut app.client.prefs.auto_update,
                t(zh, "Automatic updates", "自动更新"),
            );
            if app.client.prefs.auto_update != before {
                app.client.save_prefs();
            }
            let before = app.client.prefs.beta_updates;
            ui.switch(
                &mut app.client.prefs.beta_updates,
                t(zh, "Beta updates", "接收测试版更新"),
            );
            if app.client.prefs.beta_updates != before {
                app.client.save_prefs();
            }
        }
        if !is_desktop() {
            ui.text(
                t(
                    zh,
                    "Mobile uses remote endpoints or the native VPN host; local core subprocesses, tray, and auto-update are desktop-only.",
                    "移动端通过远程端点或原生 VPN 宿主工作；本地内核子进程、托盘与自动更新仅在桌面端提供。",
                ),
            )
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

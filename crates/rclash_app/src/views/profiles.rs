use super::t;
use crate::app::RclashApp;
use crate::client::ProfilesTab;
use cpui::Ui;
use rclash_core::models::{EndpointTransport, Profile, ProfileKind};

fn kind_label(profile: &Profile, zh: bool) -> String {
    match &profile.kind {
        ProfileKind::Subscription { .. } => t(zh, "Subscription", "订阅").to_owned(),
        ProfileKind::Local { .. } => t(zh, "Local", "本地").to_owned(),
    }
}

fn endpoint_url(endpoint: &rclash_core::models::CoreEndpoint) -> String {
    match &endpoint.transport {
        EndpointTransport::Http { base_url, .. } => base_url.clone(),
        EndpointTransport::UnixSocket { path } => format!("unix://{}", path.display()),
        EndpointTransport::NamedPipe { path } => format!("pipe://{path}"),
    }
}

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    let zh = app.is_zh();
    let theme = ui.theme();
    let mut tab = app.client.profiles_tab;
    let tabs = [
        (ProfilesTab::Managed, t(zh, "Profiles", "配置")),
        (ProfilesTab::Endpoints, t(zh, "Endpoints", "端点")),
        (ProfilesTab::Editor, t(zh, "Editor", "编辑")),
    ];
    ui.tabs(&mut tab, &tabs).line();
    app.client.profiles_tab = tab;

    match tab {
        ProfilesTab::Managed => managed_tab(app, ui, zh, narrow, theme),
        ProfilesTab::Endpoints => endpoints_tab(app, ui, zh, theme),
        ProfilesTab::Editor => editor_tab(app, ui, zh, theme),
    }
}

fn managed_tab(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, narrow: bool, theme: cpui::Theme) {
    ui.scroll().w_fill().fill().children(|ui| {
        ui.column().w_fill().gap(10).children(|ui| {
            // Create / import
            ui.column()
                .w_fill()
                .gap(8)
                .p(12)
                .rounded(10)
                .bg(theme.surface)
                .children(|ui| {
                    ui.text(t(zh, "New profile", "新建配置")).font_bold();
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text_input(&mut app.client.new_profile_name)
                            .placeholder(t(zh, "Local profile name", "本地配置名称"))
                            .w_fill();
                        if ui
                            .button(t(zh, "Create local", "新建本地"))
                            .primary()
                            .clicked()
                        {
                            app.client.create_local_profile();
                        }
                    });
                    if let Some(src) = app.client.import_source.clone() {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text(format!("Clash Verge: {}", src.display()))
                                .text_sm()
                                .muted()
                                .w_fill();
                            if ui
                                .button(t(zh, "Import from Clash Verge", "从 Clash Verge 导入"))
                                .small()
                                .clicked()
                            {
                                app.client.import_verge();
                            }
                        });
                    }
                    if let Some(report) = &app.client.last_import_report {
                        ui.text(format!(
                            "Imported {} profiles",
                            report.imported_profiles.len()
                        ))
                        .text_sm()
                        .muted();
                    }
                });

            // Subscription
            ui.column()
                .w_fill()
                .gap(8)
                .p(12)
                .rounded(10)
                .bg(theme.surface)
                .children(|ui| {
                    ui.text(t(zh, "Add subscription", "添加订阅")).font_bold();
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text_input(&mut app.client.sub_name)
                            .placeholder(t(zh, "Name", "名称"))
                            .w(if narrow { 110.0 } else { 180.0 });
                        ui.text_input(&mut app.client.sub_url)
                            .placeholder(t(zh, "Subscription URL", "订阅链接"))
                            .w_fill();
                        if ui.button(t(zh, "Add", "添加")).primary().clicked() {
                            app.client.add_subscription();
                        }
                    });
                });

            // Profile list
            let profiles = app.client.profile_index.profiles.clone();
            if profiles.is_empty() {
                ui.column().w_fill().p(16).children(|ui| {
                    ui.empty(t(zh, "No profiles yet", "暂无配置"));
                    ui.text(t(
                        zh,
                        "Create a local profile or import from Clash Verge.",
                        "新建本地配置或从 Clash Verge 导入。",
                    ))
                    .text_sm()
                    .muted();
                });
            }
            for profile in profiles {
                let active = app.client.profile_index.active_profile_id.as_deref()
                    == Some(profile.id.as_str())
                    || (app.client.profile_index.active_profile_id.is_none()
                        && app.client.profile_index.profiles.first().map(|p| &p.id)
                            == Some(&profile.id));
                ui.column()
                    .w_fill()
                    .gap(6)
                    .p(12)
                    .rounded(10)
                    .bg(theme.surface)
                    .children(|ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text(&profile.name).font_bold().w_fill();
                            ui.badge(kind_label(&profile, zh));
                            if active {
                                ui.badge(t(zh, "Active", "已启用")).success();
                            }
                        });
                        ui.row().w_fill().gap(6).children(|ui| {
                            if !active
                                && ui
                                    .button(t(zh, "Activate", "启用"))
                                    .small()
                                    .primary()
                                    .clicked()
                            {
                                app.client.activate_profile(&profile.id);
                            }
                            if ui.button(t(zh, "Edit", "编辑")).small().clicked() {
                                app.client.open_editor(profile.id.clone());
                            }
                            if matches!(profile.kind, ProfileKind::Subscription { .. })
                                && ui
                                    .button(t(zh, "Refresh subscription", "刷新订阅"))
                                    .small()
                                    .clicked()
                            {
                                app.client.refresh_subscription(profile.id.clone());
                            }
                            if ui
                                .button(t(zh, "Delete", "删除"))
                                .small()
                                .danger()
                                .clicked()
                            {
                                app.client.delete_profile(&profile.id);
                            }
                        });
                    });
            }
        });
    });
}

fn endpoints_tab(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, theme: cpui::Theme) {
    ui.scroll().w_fill().fill().children(|ui| {
        ui.column().w_fill().gap(10).children(|ui| {
            ui.column()
                .w_fill()
                .gap(8)
                .p(12)
                .rounded(10)
                .bg(theme.surface)
                .children(|ui| {
                    ui.text(t(zh, "Add remote endpoint", "添加远程端点"))
                        .font_bold();
                    ui.text(t(
                        zh,
                        "Connect to a Clash-compatible controller over HTTP(S).",
                        "通过 HTTP(S) 连接兼容 Clash 的控制接口。",
                    ))
                    .text_sm()
                    .muted();
                    ui.text_input(&mut app.client.endpoint_name)
                        .placeholder(t(zh, "Display name (optional)", "显示名称（可选）"))
                        .w_fill();
                    ui.text_input(&mut app.client.endpoint_url)
                        .placeholder("http://127.0.0.1:9090")
                        .w_fill();
                    ui.text_input(&mut app.client.endpoint_secret)
                        .placeholder(t(zh, "Controller secret (optional)", "控制器密钥（可选）"))
                        .w_fill();
                    if ui
                        .button(t(zh, "Add and connect", "添加并连接"))
                        .primary()
                        .clicked()
                    {
                        app.client.add_endpoint();
                    }
                });

            let endpoints = app.client.prefs.endpoints.clone();
            if endpoints.is_empty() {
                ui.column().w_fill().p(12).children(|ui| {
                    ui.empty(t(zh, "No remote endpoints", "暂无远程端点"));
                    ui.text(t(
                        zh,
                        "Managed local core is configured under Home / Settings.",
                        "本地托管内核可在首页或设置中管理。",
                    ))
                    .text_sm()
                    .muted();
                });
            }
            for endpoint in endpoints {
                let active =
                    app.client.prefs.active_endpoint_id.as_deref() == Some(endpoint.id.as_str());
                let connected = active && app.client.health == crate::client::Health::Connected;
                ui.column()
                    .w_fill()
                    .gap(6)
                    .p(12)
                    .rounded(10)
                    .bg(theme.surface)
                    .children(|ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text(&endpoint.name).font_bold().w_fill();
                            if connected {
                                ui.badge(t(zh, "Connected", "已连接")).success();
                            } else if active {
                                ui.badge(t(zh, "Active", "当前")).primary();
                            }
                        });
                        ui.text(endpoint_url(&endpoint)).text_sm().muted();
                        ui.row().w_fill().gap(6).children(|ui| {
                            if !connected
                                && ui
                                    .button(t(zh, "Connect", "连接"))
                                    .small()
                                    .primary()
                                    .clicked()
                            {
                                app.client.connect_endpoint(&endpoint.id);
                            }
                            if !active
                                && ui
                                    .button(t(zh, "Remove", "移除"))
                                    .small()
                                    .danger()
                                    .clicked()
                            {
                                app.client.remove_endpoint(&endpoint.id);
                            }
                        });
                    });
            }
        });
    });
}

fn editor_tab(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, theme: cpui::Theme) {
    if app.client.editor_profile_id.is_none() {
        ui.column().w_fill().p(16).gap(8).children(|ui| {
            ui.empty(t(zh, "No profile open", "未打开配置"));
            ui.text(t(
                zh,
                "Pick a profile in the Profiles tab and press Edit.",
                "请在“配置”页选择一个配置并点击编辑。",
            ))
            .text_sm()
            .muted();
        });
        return;
    }
    ui.column().w_fill().fill().gap(8).children(|ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text(&app.client.editor_name).font_bold().w_fill();
            if app.client.editor_dirty {
                ui.badge(t(zh, "Unsaved", "未保存")).warning();
            }
            if ui.button(t(zh, "Save", "保存")).primary().clicked() {
                app.client.save_editor();
            }
            if ui.button(t(zh, "Preview", "预览")).clicked() {
                app.client.run_preview();
            }
            if ui.button(t(zh, "Close", "关闭")).ghost().clicked() {
                app.client.editor_profile_id = None;
                app.client.profiles_tab = ProfilesTab::Managed;
            }
        });
        let changed = ui
            .text_input(&mut app.client.editor_content)
            .multiline(18)
            .mono()
            .w_fill()
            .h_fill()
            .changed();
        if changed {
            app.client.editor_dirty = true;
        }
        if app.client.preview_open {
            if let Some(preview) = app.client.preview.clone() {
                ui.column()
                    .w_fill()
                    .gap(6)
                    .p(12)
                    .rounded(10)
                    .bg(theme.surface)
                    .children(|ui| {
                        ui.row().w_fill().items_center().children(|ui| {
                            ui.text(t(zh, "Pipeline preview", "管线预览"))
                                .font_bold()
                                .w_fill();
                            if ui.button(t(zh, "Hide", "隐藏")).small().clicked() {
                                app.client.preview_open = false;
                            }
                        });
                        if preview.success {
                            ui.badge(t(zh, "Configuration valid", "配置有效")).success();
                        } else {
                            ui.alert(preview.error.clone().unwrap_or_else(|| "Rejected".into()))
                                .danger();
                        }
                        for line in preview.console_logs.iter().take(20) {
                            ui.text(line).text_sm().mono().muted();
                        }
                    });
            }
        }
    });
}

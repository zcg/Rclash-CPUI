use super::{block, divider, t};
use crate::app::RclashApp;
use crate::client::{Health, ProfilesTab};
use cpui::{IconName, Style, TableColumn, Ui};
use rclash_core::models::{EndpointTransport, Profile, ProfileKind};

fn kind_label(profile: &Profile, zh: bool) -> &'static str {
    match &profile.kind {
        ProfileKind::Subscription { .. } => t(zh, "Subscription", "订阅"),
        ProfileKind::Local { .. } => t(zh, "Local", "本地"),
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
    let mut tab = app.client.profiles_tab;
    let tabs = [
        (ProfilesTab::Managed, t(zh, "Profiles", "配置")),
        (ProfilesTab::Endpoints, t(zh, "Endpoints", "端点")),
        (ProfilesTab::Editor, t(zh, "Editor", "编辑器")),
    ];
    ui.tabs(&mut tab, &tabs);
    app.client.profiles_tab = tab;
    ui.container(Style::default().w_fill().h(8))
        .children(|_| {});
    match tab {
        ProfilesTab::Managed => managed_tab(app, ui, zh, narrow),
        ProfilesTab::Endpoints => endpoints_tab(app, ui, zh),
        ProfilesTab::Editor => editor_tab(app, ui, zh),
    }
}

fn managed_tab(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, narrow: bool) {
    let profiles = app.client.profile_index.profiles.clone();
    let active_id = app
        .client
        .profile_index
        .active_profile_id
        .clone()
        .or_else(|| profiles.first().map(|p| p.id.clone()));

    if !profiles.is_empty() {
        block(
            ui,
            t(zh, "Installed profiles", "已安装配置"),
            &format!("{}", profiles.len()),
            |ui| {
                if narrow || ui.available_width() < 560.0 {
                    let h = (profiles.len() as f32 * 50.0).clamp(50.0, 260.0);
                    ui.list(profiles.len())
                        .row_height(50)
                        .h(h)
                        .bordered()
                        .rounded_md()
                        .show(|ui, i| {
                            let p = &profiles[i];
                            let active = Some(&p.id) == active_id.as_ref();
                            ui.row()
                                .w_fill()
                                .h_fill()
                                .px(10)
                                .gap(8)
                                .items_center()
                                .children(|ui| {
                                    ui.column().w_fill().gap(2).children(|ui| {
                                        ui.text(&p.name).font_medium().truncate();
                                        ui.text(kind_label(p, zh)).text_sm().muted();
                                    });
                                    if active {
                                        ui.badge(t(zh, "Active", "使用中")).success();
                                    }
                                });
                        });
                } else {
                    let col_name = t(zh, "Name", "名称");
                    let col_kind = t(zh, "Type", "类型");
                    let col_state = t(zh, "Status", "状态");
                    let columns = [
                        TableColumn::new(col_name).w_fill(),
                        TableColumn::new(col_kind).w(110),
                        TableColumn::new(col_state).w(110),
                    ];
                    let mut sel_idx: Option<usize> = app
                        .client
                        .selected_profile_id
                        .as_ref()
                        .and_then(|id| profiles.iter().position(|p| &p.id == id))
                        .or_else(|| {
                            profiles
                                .iter()
                                .position(|p| Some(&p.id) == active_id.as_ref())
                        });
                    let res = ui
                        .table(&columns, profiles.len())
                        .row_height(32)
                        .h(196)
                        .selected(&mut sel_idx)
                        .show(|row, i| {
                            let p = &profiles[i];
                            let active = Some(&p.id) == active_id.as_ref();
                            row.text(&p.name).font_medium();
                            row.text(kind_label(p, zh)).muted();
                            row.cell(|ui| {
                                if active {
                                    ui.badge(t(zh, "Active", "使用中")).success();
                                } else {
                                    ui.text("—").muted();
                                }
                            });
                        });
                    if res.changed() || app.client.selected_profile_id.is_none() {
                        if let Some(i) = sel_idx {
                            app.client.selected_profile_id = Some(profiles[i].id.clone());
                        }
                    }
                }
                let target_id = app
                    .client
                    .selected_profile_id
                    .clone()
                    .filter(|id| profiles.iter().any(|p| &p.id == id))
                    .unwrap_or_else(|| profiles[0].id.clone());
                if let Some(target) = profiles.iter().find(|p| p.id == target_id) {
                    let is_active = Some(&target.id) == active_id.as_ref();
                    let is_sub = matches!(target.kind, ProfileKind::Subscription { .. });
                    let pid = target.id.clone();
                    ui.row()
                        .w_fill()
                        .gap(8)
                        .flex_wrap()
                        .items_center()
                        .children(|ui| {
                            if is_active {
                                ui.text(t(zh, "Active profile", "当前配置"))
                                    .text_sm()
                                    .muted();
                            } else if ui
                                .button(t(zh, "Activate", "启用"))
                                .icon(IconName::Check)
                                .primary()
                                .small()
                                .clicked()
                            {
                                app.client.activate_profile(&pid);
                            }
                            if ui
                                .button(t(zh, "Edit", "编辑"))
                                .icon(IconName::FileCode)
                                .outline()
                                .small()
                                .clicked()
                            {
                                app.client.open_editor(pid.clone());
                            }
                            if is_sub
                                && ui
                                    .button(t(zh, "Update subscription", "刷新订阅"))
                                    .icon(IconName::Refresh)
                                    .outline()
                                    .small()
                                    .clicked()
                            {
                                app.client.refresh_subscription(pid.clone());
                            }
                            ui.spacer();
                            if ui
                                .button(t(zh, "Delete", "删除"))
                                .icon(IconName::Trash)
                                .ghost()
                                .small()
                                .clicked()
                            {
                                app.client.delete_profile(&pid);
                            }
                        });
                }
            },
        );
    } else {
        ui.empty(t(
            zh,
            "No profiles yet — add a subscription or create a local one below.",
            "暂无配置，在下方添加订阅或新建本地配置。",
        ));
    }

    add_profile_forms(app, ui, zh, narrow);
}

fn add_profile_forms(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, narrow: bool) {
    block(ui, t(zh, "Add subscription", "添加订阅"), "", |ui| {
        ui.field(t(zh, "Subscription URL", "订阅链接"))
            .children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text_input(&mut app.client.sub_url)
                        .placeholder("https://…")
                        .w_fill();
                    if ui
                        .button(t(zh, "Add", "添加"))
                        .primary()
                        .disabled(app.client.sub_url.trim().is_empty())
                        .clicked()
                    {
                        app.client.add_subscription();
                    }
                });
            });
        ui.form().children(|ui| {
            ui.field(t(zh, "Name (optional)", "名称（可选）"))
                .children(|ui| {
                    ui.text_input(&mut app.client.sub_name)
                        .placeholder(t(zh, "Auto from subscription", "留空则从订阅解析"))
                        .w(if narrow { 220 } else { 300 });
                });
        });
    });

    block(
        ui,
        t(zh, "New local & import", "本地新建与导入"),
        "",
        |ui| {
            ui.form().children(|ui| {
                ui.field(t(zh, "Local profile name", "本地配置名称"))
                    .children(|ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text_input(&mut app.client.new_profile_name)
                                .placeholder(t(zh, "Name", "名称"))
                                .w(240);
                            if ui
                                .button(t(zh, "Create local", "新建本地"))
                                .outline()
                                .clicked()
                            {
                                app.client.create_local_profile();
                            }
                        });
                    });
                if app.client.import_source.is_some() || app.client.flclash_source.is_some() {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text(t(zh, "Import:", "导入：")).text_sm().muted();
                        if app.client.import_source.is_some()
                            && ui.button("Clash Verge").outline().small().clicked()
                        {
                            app.client.import_verge();
                        }
                        if app.client.flclash_source.is_some()
                            && ui.button("FlClash").outline().small().clicked()
                        {
                            app.client.import_flclash();
                        }
                    });
                }
            });
            if let Some(report) = &app.client.last_import_report {
                divider(ui);
                ui.text(format!(
                    "{} {} · {} · {}",
                    t(zh, "Imported", "已导入"),
                    report.imported_profiles.len(),
                    t(zh, "profiles", "个配置"),
                    if report.warnings.is_empty() {
                        t(zh, "no warnings", "无警告").to_owned()
                    } else {
                        format!("{} {}", report.warnings.len(), t(zh, "warnings", "条警告"))
                    }
                ))
                .text_sm()
                .muted();
            }
        },
    );
}

fn endpoints_tab(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let endpoints = app.client.prefs.endpoints.clone();
    let active_id = app.client.prefs.active_endpoint_id.clone();
    block(
        ui,
        t(zh, "Saved endpoints", "已保存端点"),
        &format!("{}", endpoints.len()),
        |ui| {
            if endpoints.is_empty() {
                ui.empty(t(zh, "No remote endpoints", "暂无远程端点"));
            }
            for (i, endpoint) in endpoints.iter().enumerate() {
                if i > 0 {
                    divider(ui);
                }
                let active = active_id.as_deref() == Some(endpoint.id.as_str());
                let connected = active && app.client.health == Health::Connected;
                ui.row().w_fill().gap(12).items_center().children(|ui| {
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.row().gap(8).items_center().children(|ui| {
                            ui.text(&endpoint.name).font_medium();
                            if connected {
                                ui.badge(t(zh, "Connected", "已连接")).success();
                            }
                        });
                        ui.text(endpoint_url(endpoint))
                            .text_sm()
                            .mono()
                            .muted()
                            .truncate();
                    });
                    if !connected
                        && ui
                            .button(t(zh, "Connect", "连接"))
                            .outline()
                            .small()
                            .clicked()
                    {
                        app.client.connect_endpoint(&endpoint.id);
                    }
                    if ui
                        .button("")
                        .icon(IconName::Trash)
                        .icon_only()
                        .ghost()
                        .small()
                        .tooltip(t(zh, "Remove", "移除"))
                        .clicked()
                    {
                        app.client.remove_endpoint(&endpoint.id);
                    }
                });
            }
        },
    );

    block(
        ui,
        t(zh, "Add remote endpoint", "添加远程端点"),
        "",
        |ui| {
            ui.form().children(|ui| {
                ui.field(t(zh, "Name", "名称")).children(|ui| {
                    ui.text_input(&mut app.client.endpoint_name)
                        .placeholder("Office / Home")
                        .w(300);
                });
                ui.field("URL").required().children(|ui| {
                    ui.text_input(&mut app.client.endpoint_url)
                        .placeholder("http://127.0.0.1:9090")
                        .w(300);
                });
                ui.field(t(zh, "Secret", "密钥")).children(|ui| {
                    ui.text_input(&mut app.client.endpoint_secret)
                        .placeholder(t(zh, "Optional", "可选"))
                        .password()
                        .revealable()
                        .w(300);
                });
            });
            ui.row().w_fill().justify_end().children(|ui| {
                if ui
                    .button(t(zh, "Add & connect", "添加并连接"))
                    .primary()
                    .disabled(app.client.endpoint_url.trim().is_empty())
                    .clicked()
                {
                    app.client.add_endpoint();
                }
            });
        },
    );
}

fn editor_tab(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    if app.client.editor_profile_id.is_none() {
        ui.column().w_fill().py(36).center().gap(12).children(|ui| {
            ui.empty(t(
                zh,
                "No profile open in the editor",
                "尚未在编辑器中打开配置",
            ));
            if ui
                .button(t(zh, "Back to Profiles", "返回配置列表"))
                .outline()
                .clicked()
            {
                app.client.profiles_tab = ProfilesTab::Managed;
            }
        });
        return;
    }
    let theme = ui.theme();
    ui.row().w_fill().gap(8).items_center().children(|ui| {
        ui.text(&app.client.editor_name)
            .font_semibold()
            .w_fill()
            .truncate();
        if app.client.editor_dirty {
            ui.badge(t(zh, "Unsaved", "未保存")).warning();
        }
        if ui
            .button(t(zh, "Save", "保存"))
            .icon(IconName::Save)
            .primary()
            .small()
            .clicked()
        {
            app.client.save_editor();
        }
        if ui
            .button(t(zh, "Validate", "校验预览"))
            .icon(IconName::Check)
            .outline()
            .small()
            .clicked()
        {
            app.client.run_preview();
        }
        if ui.button(t(zh, "Close", "关闭")).ghost().small().clicked() {
            app.client.editor_profile_id = None;
            app.client.profiles_tab = ProfilesTab::Managed;
        }
    });
    if ui
        .textarea(&mut app.client.editor_content)
        .mono()
        .multiline(18)
        .w_fill()
        .changed()
    {
        app.client.editor_dirty = true;
    }
    if app.client.preview_open {
        if let Some(preview) = app.client.preview.clone() {
            divider(ui);
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .children(|ui| {
                    ui.text(t(zh, "Validation", "校验结果")).font_medium();
                    if ui.button(t(zh, "Hide", "隐藏")).small().ghost().clicked() {
                        app.client.preview_open = false;
                    }
                });
            if preview.success {
                ui.alert(t(zh, "Configuration is valid.", "配置校验通过。"))
                    .success();
            } else {
                ui.alert(preview.error.unwrap_or_else(|| "Rejected".into()))
                    .danger();
            }
            if !preview.console_logs.is_empty() {
                ui.column()
                    .w_fill()
                    .p(12)
                    .gap(2)
                    .bg(theme.muted)
                    .rounded(theme.radius)
                    .children(|ui| {
                        for line in preview.console_logs.iter().take(30) {
                            ui.text(line).text_sm().mono().muted();
                        }
                    });
            }
        }
    }
}

use super::{block, divider, t};
use crate::app::RclashApp;
use crate::client::{Health, ProfilesTab};
use cpui::{IconName, Sizing, Style, TableColumn, Ui};
use rclash_core::models::{EndpointTransport, Profile, ProfileKind, SubscriptionUserinfo};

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

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn profile_userinfo(profile: &Profile) -> Option<&SubscriptionUserinfo> {
    match &profile.kind {
        ProfileKind::Subscription { userinfo, .. } => userinfo.as_ref(),
        ProfileKind::Local { .. } => None,
    }
}

/// `(text, tone)` where tone: 0 normal, 1 warning, 2 danger.
fn expiry_text(info: &SubscriptionUserinfo, now: i64, zh: bool) -> Option<(String, u8)> {
    let exp = info.expire.filter(|&e| e > 0)?;
    let date = super::format_unix_date(exp);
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
fn traffic_text(info: &SubscriptionUserinfo, zh: bool) -> Option<(String, f32, u8)> {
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
            super::format_bytes(remaining),
            super::format_bytes(info.total)
        )
    } else {
        format!(
            "{} left / {}",
            super::format_bytes(remaining),
            super::format_bytes(info.total)
        )
    };
    Some((text, ratio, tone))
}

fn updated_text(profile: &Profile) -> Option<String> {
    let ts = profile.updated_at.as_deref()?.trim().parse::<i64>().ok()?;
    if ts <= 0 {
        return None;
    }
    Some(super::format_unix_date(ts))
}

fn tone_color(theme: &cpui::Theme, tone: u8) -> cpui::Color {
    match tone {
        2 => theme.danger,
        1 => theme.warning,
        _ => theme.muted_foreground,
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

    if profiles.is_empty() {
        ui.empty(t(
            zh,
            "No profiles yet — add a subscription or create a local one below.",
            "暂无配置，在下方添加订阅或新建本地配置。",
        ));
        add_profile_forms(app, ui, zh, narrow);
        return;
    }

    block(
        ui,
        t(zh, "Installed profiles", "已安装配置"),
        &format!("{}", profiles.len()),
        |ui| {
            let now = unix_now();
            let theme = ui.theme();
            let stacked = narrow || ui.available_width() < 640.0;
            if stacked {
                let h = (profiles.len() as f32 * 58.0).min(290.0);
                ui.list(profiles.len())
                    .row_height(58)
                    .h(h)
                    .bordered()
                    .rounded_md()
                    .show(|ui, i| {
                        let p = &profiles[i];
                        let active = Some(&p.id) == active_id.as_ref();
                        let selected =
                            app.client.selected_profile_id.as_deref() == Some(p.id.as_str());
                        let bg = if selected {
                            theme.accent.alpha(0.12)
                        } else {
                            theme.surface
                        };
                        let (_, resp) = ui
                            .row()
                            .w_fill()
                            .h_fill()
                            .px(10)
                            .gap(8)
                            .items_center()
                            .bg(bg)
                            .children_with_response(|ui| {
                                ui.column().w_fill().gap(3).children(|ui| {
                                    ui.row().gap(6).items_center().children(|ui| {
                                        ui.text(&p.name).font_medium().truncate();
                                        if active {
                                            ui.badge(t(zh, "Active", "使用中")).success();
                                        }
                                    });
                                    let mut bits: Vec<String> = Vec::new();
                                    if let Some(info) = profile_userinfo(p) {
                                        if let Some((txt, _)) = expiry_text(info, now, zh) {
                                            bits.push(format!(
                                                "{} {txt}",
                                                t(zh, "Expires", "到期")
                                            ));
                                        }
                                        if let Some((txt, _, _)) = traffic_text(info, zh) {
                                            bits.push(txt);
                                        }
                                    }
                                    let line = if bits.is_empty() {
                                        kind_label(p, zh).to_owned()
                                    } else {
                                        format!("{} · {}", kind_label(p, zh), bits.join(" · "))
                                    };
                                    ui.text(line).text_sm().muted().truncate();
                                });
                            });
                        if resp.clicked() {
                            app.client.selected_profile_id = Some(p.id.clone());
                        }
                    });
            } else {
                let wide = ui.available_width() >= 880.0;
                let mut columns: Vec<TableColumn> = Vec::new();
                columns.push(TableColumn::new(t(zh, "Name", "名称")).w_fill());
                if wide {
                    columns.push(TableColumn::new(t(zh, "Type", "类型")).w(72));
                }
                columns.push(TableColumn::new(t(zh, "Expires", "到期时间")).w(176));
                columns.push(TableColumn::new(t(zh, "Remaining traffic", "剩余流量")).w(214));
                if wide {
                    columns.push(TableColumn::new(t(zh, "Updated", "更新时间")).w(104));
                }
                columns.push(TableColumn::new(t(zh, "Status", "状态")).w(84));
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
                let rows_h = (profiles.len() as f32 * 36.0 + 38.0).min(360.0);
                let res = ui
                    .table(&columns, profiles.len())
                    .row_height(36)
                    .h(rows_h)
                    .selected(&mut sel_idx)
                    .show(|row, i| {
                        let p = &profiles[i];
                        let active = Some(&p.id) == active_id.as_ref();
                        let info = profile_userinfo(p);
                        row.text(&p.name).font_medium();
                        if wide {
                            row.text(kind_label(p, zh)).muted();
                        }
                        row.cell(|ui| {
                            ui.row().h_fill().items_center().children(|ui| {
                                match info.and_then(|inf| expiry_text(inf, now, zh)) {
                                    Some((txt, tone)) => {
                                        let color = if tone == 0 {
                                            theme.muted_foreground
                                        } else {
                                            tone_color(&theme, tone)
                                        };
                                        ui.text(txt).text_sm().mono().text_color(color);
                                    }
                                    None => {
                                        ui.text("—").text_sm().muted();
                                    }
                                }
                            });
                        });
                        row.cell(|ui| {
                            ui.row().h_fill().items_center().children(|ui| {
                                match info.and_then(|inf| traffic_text(inf, zh)) {
                                    Some((txt, ratio, tone)) => {
                                        let bar = if tone == 0 {
                                            theme.accent
                                        } else {
                                            tone_color(&theme, tone)
                                        };
                                        let fg = if tone == 0 { theme.foreground } else { bar };
                                        ui.column().w_fill().gap(4).children(|ui| {
                                            ui.text(txt).text_sm().mono().text_color(fg);
                                            ui.row()
                                                .w_fill()
                                                .h(3)
                                                .rounded(1.5)
                                                .bg(theme.muted)
                                                .children(|ui| {
                                                    ui.container(
                                                        Style::default()
                                                            .w(Sizing::Percent(
                                                                ratio.clamp(0.0, 1.0),
                                                            ))
                                                            .h(3)
                                                            .rounded(1.5)
                                                            .bg(bar),
                                                    )
                                                    .children(|_| {});
                                                });
                                        });
                                    }
                                    None => {
                                        ui.text("—").text_sm().muted();
                                    }
                                }
                            });
                        });
                        if wide {
                            row.cell(|ui| {
                                ui.row().h_fill().items_center().children(
                                    |ui| match updated_text(p) {
                                        Some(txt) => {
                                            ui.text(txt).text_sm().mono().muted();
                                        }
                                        None => {
                                            ui.text("—").text_sm().muted();
                                        }
                                    },
                                );
                            });
                        }
                        row.cell(|ui| {
                            ui.row().h_fill().items_center().children(|ui| {
                                if active {
                                    ui.badge(t(zh, "Active", "使用中")).success();
                                }
                            });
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
                ui.container(Style::default().w_fill().h(4))
                    .children(|_| {});
                ui.row()
                    .w_fill()
                    .gap(8)
                    .flex_wrap()
                    .items_center()
                    .children(|ui| {
                        ui.text(&target.name).text_sm().font_medium().truncate();
                        if is_active {
                            ui.badge(t(zh, "Active profile", "当前配置")).success();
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
                            .danger()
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

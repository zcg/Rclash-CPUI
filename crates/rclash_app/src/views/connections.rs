use super::{divider, format_bytes, format_rate, t};
use crate::app::RclashApp;
use cpui::{Align, IconName, Sort, SortDirection as UiSortDir, TableColumn, Ui};
use rclash_core::models::{
    ConnectionRow, ConnectionSortColumn, ConnectionStatusFilter, SortDirection,
};
use std::sync::Arc;

fn col_for(c: usize) -> ConnectionSortColumn {
    match c {
        0 => ConnectionSortColumn::Host,
        1 => ConnectionSortColumn::Process,
        2 => ConnectionSortColumn::Rule,
        3 => ConnectionSortColumn::Download,
        4 => ConnectionSortColumn::Upload,
        5 => ConnectionSortColumn::DownloadSpeed,
        _ => ConnectionSortColumn::UploadSpeed,
    }
}

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    let zh = app.is_zh();
    let narrow_tb = ui.available_width() < 640.0;
    if narrow_tb {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.client.conn_search)
                .placeholder(t(
                    zh,
                    "Filter host, rule, process or chain…",
                    "搜索主机、规则、进程或链路…",
                ))
                .icon(IconName::Search)
                .clearable()
                .w_fill();
            close_all_button(app, ui, zh);
        });
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            status_segmented(app, ui, zh);
        });
    } else {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.client.conn_search)
                .placeholder(t(
                    zh,
                    "Filter host, rule, process or chain…",
                    "搜索主机、规则、进程或链路…",
                ))
                .icon(IconName::Search)
                .clearable()
                .w_fill();
            status_segmented(app, ui, zh);
            close_all_button(app, ui, zh);
        });
    }
    ui.row()
        .w_fill()
        .gap(10)
        .flex_wrap()
        .items_center()
        .children(|ui| {
            ui.text(t(zh, "Process attribution", "进程识别"))
                .text_sm()
                .muted();
            let opts: Vec<(String, String)> = vec![
                ("off".to_string(), t(zh, "Off (lowest RAM/CPU)", "关闭（默认，最省内存）").to_string()),
                (
                    "strict".to_string(),
                    t(zh, "On-demand (some overhead)", "按需识别（有一定开销）").to_string(),
                ),
                (
                    "always".to_string(),
                    t(zh, "Always (highest overhead)", "始终识别（开销最高）").to_string(),
                ),
            ];
            let mut mode = app.client.prefs.find_process_mode.clone();
            if ui.select(&mut mode, &opts).small().w(230).changed() {
                app.client.set_find_process_mode(mode);
            }
            if app.client.prefs.find_process_mode != "off" {
                let (en, cn) = if app.client.prefs.find_process_mode == "always" {
                    ("Process lookup runs on every new connection (highest overhead).", "已开启始终识别：每个新连接都强制查询进程，开销最高。")
                } else {
                    ("On-demand process lookup enabled (uses extra memory in core).", "已开启按需识别：内核会缓存进程路径映射，额外占用内存。")
                };
                ui.text(t(zh, en, cn)).text_sm().muted();
            }
            ui.spacer();
            ui.text(t(
                zh,
                "Drag column headers to resize",
                "拖拽表头边缘可调列宽，双击恢复",
            ))
            .text_sm()
            .muted();
        });
    let status = app.client.conn_status;

    let mut sort: Option<Sort> = ui.local("conn-table-sort-v2", || Some(Sort::descending(5)));
    let active_col = sort.map_or(5, |s| s.column);
    let dir = match sort.map_or(UiSortDir::Descending, |s| s.direction) {
        UiSortDir::Ascending => SortDirection::Ascending,
        UiSortDir::Descending => SortDirection::Descending,
    };
    let order = [(col_for(active_col), dir)];
    let rows: Vec<Arc<ConnectionRow>> =
        app.client
            .connections
            .filter_and_sort(status, &app.client.conn_search, &order);

    let mut sel_idx: Option<usize> = app
        .client
        .conn_selected
        .as_ref()
        .and_then(|k| rows.iter().position(|r| r.key() == *k));

    if narrow || ui.available_width() < 620.0 {
        narrow_list(app, ui, zh, &rows);
    } else {
        let columns = [
            TableColumn::new(t(zh, "Host", "主机"))
                .sortable()
                .resizable()
                .w(240),
            TableColumn::new(t(zh, "Process", "进程"))
                .sortable()
                .resizable()
                .w(160),
            TableColumn::new(t(zh, "Rule", "规则")).resizable().w(130),
            TableColumn::new(t(zh, "↓ Total", "下载总量"))
                .sortable()
                .resizable()
                .align(Align::End)
                .w(105),
            TableColumn::new(t(zh, "↑ Total", "上传总量"))
                .sortable()
                .resizable()
                .align(Align::End)
                .w(105),
            TableColumn::new(t(zh, "↓ Speed", "下载速度"))
                .sortable()
                .resizable()
                .align(Align::End)
                .w(115),
            TableColumn::new(t(zh, "↑ Speed", "上传速度"))
                .sortable()
                .resizable()
                .align(Align::End)
                .w(115),
        ];
        let mut col_widths: Vec<f32> = ui.local("conn-col-widths-v1", Vec::new);
        let res = ui
            .table(&columns, rows.len())
            .row_height(30)
            .h_fill()
            .scrollbar_gutter()
            .column_widths(&mut col_widths)
            .sort(&mut sort)
            .selected(&mut sel_idx)
            .show(|row, i| {
                let r = &rows[i];
                let m = &r.record.metadata;
                let host = if m.host.is_empty() {
                    m.destination_ip.to_string()
                } else {
                    m.host.to_string()
                };
                let proc_name = if !m.process.is_empty() {
                    m.process.to_string()
                } else if !m.process_path.is_empty() {
                    std::path::Path::new(&m.process_path)
                        .file_name()
                        .map(|f| f.to_string_lossy().to_string())
                        .unwrap_or_else(|| m.process_path.clone())
                } else {
                    String::new()
                };
                row.tooltip(host.clone());
                if r.record.failure.is_some() {
                    row.cell(|ui| {
                        ui.row().gap(6).items_center().children(|ui| {
                            ui.badge(t(zh, "Failed", "失败")).danger();
                            ui.text(host).truncate();
                        });
                    });
                } else {
                    row.text(host);
                }
                row.text(if proc_name.is_empty() {
                    "—".into()
                } else {
                    proc_name
                })
                .muted()
                .truncate();
                row.text(format!("{}", r.record.rule)).muted().truncate();
                row.text(format_bytes(r.record.download)).mono().muted();
                row.text(format_bytes(r.record.upload)).mono().muted();
                row.text(if r.active {
                    format_rate(r.download_speed)
                } else {
                    "—".into()
                })
                .mono();
                row.text(if r.active {
                    format_rate(r.upload_speed)
                } else {
                    "—".into()
                })
                .mono();
            });
        ui.local_mut("conn-col-widths-v1", Vec::<f32>::new, |saved| {
            if saved != &col_widths {
                *saved = col_widths.clone();
            }
        });
        if res.sort_changed() {
            ui.local_mut(
                "conn-table-sort-v2",
                || Some(Sort::descending(5)),
                |s| *s = sort,
            );
            if let Some(s) = sort {
                app.client.conn_sort = s.column;
            }
        }
        if res.changed() {
            app.client.conn_selected = sel_idx.and_then(|i| rows.get(i)).map(|r| r.key());
        }
    }

    detail_panel(app, ui, zh, &rows);

    ui.row()
        .w_fill()
        .gap(8)
        .flex_wrap()
        .items_center()
        .justify_between()
        .children(|ui| {
            ui.text(format!(
                "{} {} · {} {} · {} {}",
                t(zh, "Active", "活动"),
                app.client.connections.active_count(),
                t(zh, "Closed", "已关闭"),
                app.client.connections.closed_count(),
                t(zh, "Showing", "显示"),
                rows.len()
            ))
            .text_sm()
            .mono()
            .muted();
            ui.text(t(
                zh,
                "Click a row for full details",
                "点击任意行查看完整连接详情",
            ))
            .text_sm()
            .muted();
        });
}

fn detail_panel(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, rows: &[Arc<ConnectionRow>]) {
    let Some(key) = app.client.conn_selected.clone() else {
        return;
    };
    let found = rows.iter().find(|r| r.key() == key).cloned().or_else(|| {
        app.client
            .connections
            .selected_row(&key)
            .cloned()
            .map(std::sync::Arc::new)
    });
    let Some(row) = found else {
        return;
    };
    divider(ui);
    ui.column().w_fill().gap(8).py(2).children(|ui| {
        ui.row()
            .w_fill()
            .gap(8)
            .flex_wrap()
            .items_center()
            .children(|ui| {
                let m = &row.record.metadata;
                let host = if m.host.is_empty() {
                    m.destination_ip.to_string()
                } else {
                    m.host.to_string()
                };
                ui.text(host).font_semibold().w_fill().truncate();
                if row.active {
                    ui.badge(t(zh, "Active", "活动")).success();
                } else {
                    ui.badge(t(zh, "Closed", "已关闭"));
                }
                if row.active
                    && ui
                        .button(t(zh, "Close connection", "关闭此连接"))
                        .icon(IconName::Close)
                        .outline()
                        .small()
                        .clicked()
                {
                    app.client.close_connection(row.record.id.clone());
                }
                if ui
                    .button("")
                    .icon(IconName::ChevronDown)
                    .icon_only()
                    .small()
                    .ghost()
                    .tooltip(t(zh, "Dismiss", "收起详情"))
                    .clicked()
                {
                    app.client.conn_selected = None;
                }
            });

        let m = &row.record.metadata;
        let chains = row.record.chains.join(" → ");
        let rule_full = if row.record.rule_payload.is_empty() {
            row.record.rule.to_string()
        } else {
            format!("{} ({})", row.record.rule, row.record.rule_payload)
        };
        ui.description_list().children(|list| {
            list.item(t(zh, "Process", "进程")).children(|ui| {
                let name = if m.process.is_empty() {
                    t(zh, "Unknown / system", "未知或未上报")
                } else {
                    m.process.as_str()
                };
                ui.text(name).text_sm().mono().font_medium();
            });
            if !m.process_path.is_empty() {
                list.item(t(zh, "Process path", "进程路径"))
                    .text(&m.process_path);
            }
            list.item(t(zh, "Source → Target", "来源 → 目标"))
                .text(format!(
                    "{}:{}  →  {}:{}",
                    m.source_ip, m.source_port, m.destination_ip, m.destination_port
                ));
            list.item(t(zh, "Chain", "代理链路"))
                .text(if chains.is_empty() {
                    t(zh, "Direct", "直连").into()
                } else {
                    chains
                });
            list.item(t(zh, "Matched rule", "命中规则")).text(rule_full);
            if let Some(idx) = row.record.rule_index {
                list.item(t(zh, "Rule index", "规则序号"))
                    .text(format!("#{}", idx));
            }
            list.item(t(zh, "Speed (↓/↑)", "实时速度 (↓/↑)"))
                .text(if row.active {
                    format!(
                        "{} / {}",
                        format_rate(row.download_speed),
                        format_rate(row.upload_speed)
                    )
                } else {
                    t(zh, "Closed", "已关闭").into()
                });
            list.item(t(zh, "Total (↓/↑)", "累计流量 (↓/↑)"))
                .text(format!(
                    "{} / {}",
                    format_bytes(row.record.download),
                    format_bytes(row.record.upload)
                ));
            if row.record.failure.is_some() || row.record.timing.is_some() {
                if let Some(fail) = &row.record.failure {
                    let msg = format!("{}", fail);
                    list.item(t(zh, "Failure", "失败原因")).children(|ui| {
                        let danger = ui.theme().danger;
                        ui.text(msg).text_sm().mono().text_color(danger);
                    });
                }
                if let Some(tm) = &row.record.timing {
                    let stages = timing_summary(tm);
                    if !stages.is_empty() {
                        list.item(t(zh, "Timing (ms)", "连接各阶段耗时 (ms)"))
                            .text(stages);
                    }
                }
            }
            list.item(t(zh, "Network / Type", "网络 / 类型"))
                .text(format!("{} / {}", m.network, m.conn_type));
        });
    });
}

fn status_segmented(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let mut index = match app.client.conn_status {
        ConnectionStatusFilter::Active => 0usize,
        ConnectionStatusFilter::Closed => 1,
        ConnectionStatusFilter::All => 2,
    };
    let before = index;
    ui.segmented(&mut index)
        .small()
        .aria_label("Status")
        .children(|g| {
            g.item(0usize, t(zh, "Active", "活动"));
            g.item(1usize, t(zh, "Closed", "已关闭"));
            g.item(2usize, t(zh, "All", "全部"));
        });
    if index != before {
        app.client.conn_status = match index {
            0 => ConnectionStatusFilter::Active,
            1 => ConnectionStatusFilter::Closed,
            _ => ConnectionStatusFilter::All,
        };
        app.client.conn_selected = None;
    }
}

fn close_all_button(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    if ui
        .button(t(zh, "Close all", "全部关闭"))
        .outline()
        .small()
        .disabled(app.client.connections.active_count() == 0)
        .clicked()
    {
        app.client.close_all_connections();
    }
}

fn narrow_list(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, rows: &[Arc<ConnectionRow>]) {
    ui.list(rows.len())
        .row_height(54)
        .h_fill()
        .bordered()
        .rounded_md()
        .scrollbar_gutter()
        .show(|ui, i| {
            let row = &rows[i];
            let m = &row.record.metadata;
            let host = if m.host.is_empty() {
                format!("{}:{}", m.destination_ip, m.destination_port)
            } else {
                m.host.to_string()
            };
            let proc_name = m.process.to_string();
            let key = row.key();
            let selected = app.client.conn_selected.as_ref() == Some(&key);
            let id = row.record.id.clone();
            let active = row.active;
            let theme = ui.theme();
            let bg = if selected { theme.muted } else { theme.surface };
            let hover = theme.muted;
            ui.row()
                .w_fill()
                .h_fill()
                .items_center()
                .bg(bg)
                .gap(4)
                .children(|ui| {
                    let ((), r) = ui
                        .row()
                        .w_fill()
                        .h_fill()
                        .px(10)
                        .gap(8)
                        .items_center()
                        .hover(move |s| s.bg(hover))
                        .children_with_response(|ui| {
                            ui.column().w_fill().gap(2).children(|ui| {
                                ui.row().gap(6).items_center().children(|ui| {
                                    if row.record.failure.is_some() {
                                        ui.badge(t(zh, "Failed", "失败")).danger();
                                    }
                                    ui.text(host).text_sm().truncate().font_medium();
                                });
                                let sub = if proc_name.is_empty() {
                                    format!(
                                        "↓{}/s ↑{}/s",
                                        format_bytes(row.download_speed),
                                        format_bytes(row.upload_speed)
                                    )
                                } else {
                                    format!(
                                        "{} · ↓{}/s ↑{}/s",
                                        proc_name,
                                        format_bytes(row.download_speed),
                                        format_bytes(row.upload_speed)
                                    )
                                };
                                ui.text(sub).text_sm().mono().muted().truncate();
                            });
                        });
                    if r.clicked() {
                        app.client.conn_selected = if selected { None } else { Some(key.clone()) };
                    }
                    if active
                        && ui
                            .button("")
                            .icon(IconName::Close)
                            .icon_only()
                            .small()
                            .ghost()
                            .tooltip(t(zh, "Close", "关闭"))
                            .clicked()
                    {
                        app.client.close_connection(id);
                    }
                });
        });
}

fn timing_summary(tm: &rclash_core::models::ConnectionTiming) -> String {
    let mut parts = Vec::new();
    if let (Some(a), Some(b)) = (tm.dns_start, tm.dns_end) {
        parts.push(format!("DNS {}ms", (b - a).max(0) / 1000));
    }
    if let (Some(s), Some(c)) = (tm.dial_start, tm.connected) {
        parts.push(format!("TCP {}ms", (c - s).max(0) / 1000));
    }
    if let (Some(d), Some(tls)) = (tm.dial_start, tm.tls) {
        parts.push(format!("TLS {}ms", (tls - d).max(0) / 1000));
    }
    parts.join(" · ")
}

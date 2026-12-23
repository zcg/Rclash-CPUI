use super::{format_bytes, t};
use crate::app::RclashApp;
use cpui::Ui;
use rclash_core::models::ConnectionStatusFilter;

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    let zh = app.is_zh();
    let theme = ui.theme();
    let mut status = app.client.conn_status;
    let status_index = match status {
        ConnectionStatusFilter::Active => 0usize,
        ConnectionStatusFilter::Closed => 1,
        ConnectionStatusFilter::All => 2,
    };
    let mut index = status_index;
    ui.row().w_fill().gap(10).items_center().children(|ui| {
        ui.text_input(&mut app.client.conn_search)
            .placeholder(t(
                zh,
                "Search host, rule, process...",
                "搜索主机、规则或进程...",
            ))
            .w_fill();
        if ui
            .button(t(zh, "Close all", "全部关闭"))
            .danger()
            .small()
            .clicked()
        {
            app.client.close_all_connections();
        }
    });
    ui.row()
        .w_fill()
        .gap(12)
        .flex_wrap()
        .items_center()
        .children(|ui| {
            let mut changed = false;
            ui.row().w(260.0).children(|ui| {
                changed = ui.segmented(&mut index).w_fill().children(|g| {
                    g.item(0usize, t(zh, "Active", "活动"));
                    g.item(1usize, t(zh, "Closed", "已关闭"));
                    g.item(2usize, t(zh, "All", "全部"));
                });
            });
            if changed {
                status = match index {
                    0 => ConnectionStatusFilter::Active,
                    1 => ConnectionStatusFilter::Closed,
                    _ => ConnectionStatusFilter::All,
                };
                app.client.conn_status = status;
            }
            ui.text(t(zh, "Sort", "排序")).text_sm().muted();
            let mut sort = app.client.conn_sort;
            let mut sort_changed = false;
            ui.row().w(330.0).children(|ui| {
                sort_changed = ui.segmented(&mut sort).w_fill().children(|g| {
                    g.item(0usize, t(zh, "Download", "下载"));
                    g.item(1usize, t(zh, "Upload", "上传"));
                    g.item(2usize, t(zh, "Host", "主机"));
                    g.item(3usize, t(zh, "Time", "时间"));
                });
            });
            if sort_changed {
                app.client.conn_sort = sort;
            }
        });

    let query = app.client.conn_search.trim().to_lowercase();
    let mut rows = app.client.connections.rows_for_status(status);
    if !query.is_empty() {
        rows.retain(|row| {
            let m = &row.record.metadata;
            let hay = [
                m.host.to_lowercase(),
                m.destination_ip.to_lowercase(),
                row.record.rule.to_lowercase(),
                row.record.rule_payload.to_lowercase(),
                row.record.chains.join(" ").to_lowercase(),
                row.process_label().to_lowercase(),
            ];
            hay.iter().any(|h| h.contains(&query))
        });
    }
    match app.client.conn_sort {
        1 => rows.sort_by(|a, b| {
            b.record
                .upload
                .cmp(&a.record.upload)
                .then_with(|| a.record.metadata.host.cmp(&b.record.metadata.host))
        }),
        2 => rows.sort_by(|a, b| a.record.metadata.host.cmp(&b.record.metadata.host)),
        3 => rows.sort_by(|a, b| b.record.start.cmp(&a.record.start)),
        _ => rows.sort_by(|a, b| {
            b.record
                .download
                .cmp(&a.record.download)
                .then_with(|| a.record.metadata.host.cmp(&b.record.metadata.host))
        }),
    }
    let active_count = app.client.connections.active_count();
    let closed_count = app.client.connections.closed_count();
    ui.text(format!(
        "{}: {} · {}: {} · {} {}",
        t(zh, "Active", "活动"),
        active_count,
        t(zh, "Closed", "已关闭"),
        closed_count,
        t(zh, "Showing", "显示"),
        rows.len()
    ))
    .text_sm()
    .muted();

    if rows.is_empty() {
        ui.empty(t(zh, "No connections", "暂无连接"));
        return;
    }
    ui.scroll().w_fill().fill().children(|ui| {
        ui.column().w_fill().gap(10).children(|ui| {
            for row in rows.iter().take(500) {
                let key = row.key();
                let selected = app.client.conn_selected.as_ref() == Some(&key);
                let m = &row.record.metadata;
                let host = if m.host.is_empty() {
                    format!("{}:{}", m.destination_ip, m.destination_port)
                } else {
                    m.host.to_string()
                };
                ui.card()
                    .p(14)
                    .gap(8)
                    .bg(if selected { theme.muted } else { theme.surface })
                    .children(|ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            let title = if narrow {
                                host.chars().take(28).collect::<String>()
                            } else {
                                host.clone()
                            };
                            if ui.button(title).ghost().small().clicked() {
                                app.client.conn_selected =
                                    if selected { None } else { Some(key.clone()) };
                            }
                            ui.text(m.network.clone()).text_sm().muted();
                            if row.active {
                                ui.badge(t(zh, "Active", "活动")).success();
                            } else {
                                ui.badge(t(zh, "Closed", "已关闭"));
                            }
                            if ui.button("×").small().ghost().clicked() {
                                app.client.close_connection(row.record.id.clone());
                            }
                        });
                        ui.row().w_fill().gap(10).children(|ui| {
                            ui.text(format!("↓ {}", format_bytes(row.record.download)))
                                .text_sm()
                                .mono();
                            ui.text(format!("↑ {}", format_bytes(row.record.upload)))
                                .text_sm()
                                .mono();
                            if row.active {
                                ui.text(format!(
                                    "▼ {}/s ▲ {}/s",
                                    format_bytes(row.download_speed),
                                    format_bytes(row.upload_speed)
                                ))
                                .text_sm()
                                .muted();
                            }
                            if !row.record.rule.is_empty() {
                                ui.text(format!("{} {}", row.record.rule, row.record.rule_payload))
                                    .text_sm()
                                    .muted();
                            }
                        });
                        if selected {
                            let chains = row.record.chains.join(" → ");
                            ui.text(format!(
                                "{} → {}:{}  |  {} {}",
                                m.source_ip,
                                m.destination_ip,
                                m.destination_port,
                                t(zh, "Chain", "链路"),
                                chains
                            ))
                            .text_sm()
                            .muted();
                            let process = row.process_label();
                            if !process.is_empty() {
                                ui.text(process).text_sm().muted();
                            }
                        }
                    });
            }
        });
    });
}

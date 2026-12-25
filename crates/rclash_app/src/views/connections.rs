use super::{divider, format_bytes, t};
use crate::app::RclashApp;
use cpui::{Align, IconName, Sort, SortDirection as UiSortDir, TableColumn, Ui};
use rclash_core::models::{
    ConnectionRow, ConnectionSortColumn, ConnectionStatusFilter, SortDirection,
};
use std::sync::Arc;

fn col_for(c: usize) -> ConnectionSortColumn {
    match c {
        0 => ConnectionSortColumn::Host,
        1 => ConnectionSortColumn::Network,
        2 => ConnectionSortColumn::Rule,
        3 => ConnectionSortColumn::Download,
        4 => ConnectionSortColumn::Upload,
        _ => ConnectionSortColumn::Speed,
    }
}

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    let zh = app.is_zh();
    let mut status = app.client.conn_status;
    let mut index = match status {
        ConnectionStatusFilter::Active => 0usize,
        ConnectionStatusFilter::Closed => 1,
        ConnectionStatusFilter::All => 2,
    };

    ui.row().w_fill().gap(8).items_center().children(|ui| {
        ui.text_input(&mut app.client.conn_search)
            .placeholder(t(
                zh,
                "Filter host, rule, chain or process…",
                "搜索主机、规则、链路或进程…",
            ))
            .icon(IconName::Search)
            .clearable()
            .w_fill();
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
            status = match index {
                0 => ConnectionStatusFilter::Active,
                1 => ConnectionStatusFilter::Closed,
                _ => ConnectionStatusFilter::All,
            };
            app.client.conn_status = status;
            app.client.conn_selected = None;
        }
        if ui
            .button(t(zh, "Close all", "全部关闭"))
            .outline()
            .small()
            .disabled(app.client.connections.active_count() == 0)
            .clicked()
        {
            app.client.close_all_connections();
        }
    });

    // Local table sort state (also mirrored to client.conn_sort for compatibility)
    let mut sort: Option<Sort> = ui.local("conn-table-sort", || Some(Sort::descending(3)));
    let active_col = sort.map_or(3, |s| s.column);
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

    if narrow {
        narrow_list(app, ui, zh, &rows);
    } else {
        let columns = [
            TableColumn::new(t(zh, "Host", "主机")).sortable().w_fill(),
            TableColumn::new(t(zh, "Net", "协议")).w(60),
            TableColumn::new(t(zh, "Rule", "规则")).w(150),
            TableColumn::new(t(zh, "Down", "下载"))
                .sortable()
                .align(Align::End)
                .w(96),
            TableColumn::new(t(zh, "Up", "上传"))
                .sortable()
                .align(Align::End)
                .w(88),
            TableColumn::new(t(zh, "Speed", "速度"))
                .align(Align::End)
                .w(108),
        ];
        let res = ui
            .table(&columns, rows.len())
            .row_height(30)
            .h_fill()
            .scrollbar_gutter()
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
                row.tooltip(host.clone());
                row.text(host);
                row.text(&m.network).muted().mono();
                row.text(format!("{} {}", r.record.rule, r.record.rule_payload))
                    .muted()
                    .truncate();
                row.text(format_bytes(r.record.download)).mono().muted();
                row.text(format_bytes(r.record.upload)).mono().muted();
                if r.active {
                    row.text(format!("↓{}", format_bytes(r.download_speed)))
                        .mono();
                } else {
                    row.text("—").muted();
                }
            });
        if res.sort_changed() {
            ui.local_mut(
                "conn-table-sort",
                || Some(Sort::descending(3)),
                |s| *s = sort,
            );
            if let Some(s) = sort {
                app.client.conn_sort = s.column;
            }
        }
        if res.changed() {
            app.client.conn_selected = sel_idx.and_then(|i| rows.get(i)).map(|r| r.key());
        }
        if rows.is_empty() {
            // hint below header handled by empty line below table
        }
    }

    detail_strip(app, ui, zh, &rows);
    ui.row()
        .w_fill()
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
        });
}

fn detail_strip(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, rows: &[Arc<ConnectionRow>]) {
    let Some(key) = app.client.conn_selected.clone() else {
        return;
    };
    let found = rows.iter().find(|r| r.key() == key).cloned().or_else(|| {
        app.client
            .connection_rows
            .iter()
            .find(|r| r.key() == key)
            .cloned()
    });
    let Some(row) = found else {
        return;
    };
    divider(ui);
    let m = &row.record.metadata;
    let host = if m.host.is_empty() {
        m.destination_ip.to_string()
    } else {
        m.host.to_string()
    };
    ui.column().w_fill().gap(4).children(|ui| {
        ui.row().w_fill().gap(10).items_center().children(|ui| {
            ui.text(host).font_medium().mono().w_fill().truncate();
            if row.active {
                ui.badge(t(zh, "Active", "活动")).success();
                if ui
                    .button(t(zh, "Close", "关闭连接"))
                    .icon(IconName::Close)
                    .outline()
                    .small()
                    .clicked()
                {
                    app.client.close_connection(row.record.id.clone());
                }
            }
            if ui
                .button("")
                .icon(IconName::ChevronDown)
                .icon_only()
                .small()
                .ghost()
                .tooltip(t(zh, "Dismiss", "收起"))
                .clicked()
            {
                app.client.conn_selected = None;
            }
        });
        ui.text(format!(
            "{} → {}:{}   ·   {}: {}   ·   {}: {}",
            m.source_ip,
            m.destination_ip,
            m.destination_port,
            t(zh, "Chain", "链路"),
            row.record.chains.join(" → "),
            t(zh, "Process", "进程"),
            row.process_label()
        ))
        .text_sm()
        .mono()
        .muted()
        .truncate();
    });
}

fn narrow_list(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, rows: &[Arc<ConnectionRow>]) {
    ui.list(rows.len())
        .row_height(50)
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
                                ui.text(host).text_sm().truncate().font_medium();
                                ui.text(format!(
                                    "↓ {} · ↑ {}",
                                    format_bytes(row.record.download),
                                    format_bytes(row.record.upload)
                                ))
                                .text_sm()
                                .mono()
                                .muted();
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

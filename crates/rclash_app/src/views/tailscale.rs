//! Tailscale mesh networking page (Concord `mesh.tailscale`), following CPUI Gallery blocks
//! and FlClash's section layout. Off by default: when disabled, Concord never loads
//! `concord_tsnet.dll` (or `libconcord_tsnet.so`), using zero runtime memory for Tailscale.

use super::{block, t};
use crate::app::RclashApp;
use cpui::{IconName, Style, Ui};
use rclash_core::config::TailscalePreferences;

#[derive(Clone, Debug, Default)]
struct Draft {
    hostname: String,
    auth_key: String,
    control_url: String,
    dialer_proxy: String,
    tcp: String,
    udp: String,
}

impl Draft {
    fn from_prefs(p: &TailscalePreferences) -> Self {
        Self {
            hostname: p.hostname.clone(),
            auth_key: p.auth_key.clone(),
            control_url: p.control_url.clone(),
            dialer_proxy: p.dialer_proxy.clone(),
            tcp: p
                .inbound_tcp
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            udp: p
                .inbound_udp
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(", "),
        }
    }

    fn write_into(&self, p: &mut TailscalePreferences) -> Result<(), String> {
        p.hostname = self.hostname.trim().to_owned();
        p.auth_key = self.auth_key.trim().to_owned();
        p.control_url = self.control_url.trim().to_owned();
        p.dialer_proxy = self.dialer_proxy.trim().to_owned();
        p.inbound_tcp = parse_ports(&self.tcp, false)?;
        p.inbound_udp = parse_ports(&self.udp, true)?;
        Ok(())
    }
}

fn parse_ports(text: &str, udp: bool) -> Result<Vec<u16>, String> {
    let mut out: Vec<u16> = Vec::new();
    for word in text.split(|c: char| !c.is_ascii_digit()) {
        if word.is_empty() {
            continue;
        }
        let port: u16 = word
            .parse()
            .map_err(|_| format!("端口无效: {word}（范围 1-65535）"))?;
        if port == 0 {
            return Err("端口必须在 1-65535 之间".into());
        }
        if !udp && port == 1 {
            return Err("TCP 端口 1 为 PeerAPI 保留，不可用作入站".into());
        }
        if !out.contains(&port) {
            out.push(port);
        }
    }
    out.sort_unstable();
    Ok(out)
}

fn state_badge(ui: &mut Ui<'_>, state: &str, zh: bool) {
    match state {
        "running" => {
            ui.badge(t(zh, "Running", "已连接")).success();
        }
        "needsLogin" => {
            ui.badge(t(zh, "Needs login", "待登录")).warning();
        }
        "needsApproval" => {
            ui.badge(t(zh, "Needs approval", "待管理员批准")).warning();
        }
        "starting" => {
            ui.badge(t(zh, "Starting", "启动中")).warning();
        }
        "failed" => {
            ui.badge(t(zh, "Failed", "错误")).danger();
        }
        _ => {
            ui.badge(t(zh, "Stopped", "已停止"));
        }
    }
}

pub fn view(app: &mut RclashApp, ui: &mut Ui<'_>, narrow: bool) {
    let zh = app.is_zh();
    let theme = ui.theme();
    let is_concord = app.client.prefs.core_engine == rclash_core::config::CoreEngine::Concord;
    let can_ts = app.client.capabilities.can_manage_tailscale && is_concord;

    ui.row().w_fill().gap(10).flex_wrap().items_center().children(|ui| {
        ui.text(t(
            zh,
            "Private mesh networking (NAT traversal / WireGuard). Off by default with zero overhead; library loads on first enable and releases tunnels on stop.",
            "私有组网（NAT 打洞 / WireGuard）。默认关闭时不加载组网库、零额外占用；开启后仅在当前内核进程内生效，彻底关闭内核后完全卸载。",
        ))
        .text_sm()
        .muted();
    });

    block(ui, t(zh, "Mesh toggle", "组网开关"), "", |ui| {
        ui.row()
            .w_fill()
            .gap(12)
            .flex_wrap()
            .items_center()
            .children(|ui| {
                let mut enabled = app.client.prefs.tailscale.enable;
                let label = if enabled {
                    t(zh, "Tailscale enabled", "已启用 Tailscale")
                } else {
                    t(zh, "Enable Tailscale", "启用 Tailscale")
                };
                let busy = app.client.tailscale_busy || matches!(
                    app.client.health,
                    crate::client::Health::ManagedStarting | crate::client::Health::ManagedStopping
                );
                let switched = ui.switch(&mut enabled, label).disabled(!is_concord || busy).changed();
                if switched {
                    app.client.set_tailscale_enabled(enabled);
                }
                if app.client.tailscale_disabling {
                    ui.badge(t(zh, "Turning off", "关闭中")).warning();
                } else if app.client.tailscale_busy || (matches!(app.client.health, crate::client::Health::ManagedStarting) && app.client.prefs.tailscale.enable) {
                    let text = if app.client.tailscale_disabling {
                        t(zh, "Turning off…", "正在关闭 Tailscale…")
                    } else if matches!(app.client.health, crate::client::Health::ManagedStarting) {
                        t(zh, "Core starting, will apply automatically…", "内核启动中，完成后自动应用…")
                    } else {
                        t(zh, "Applying…", "正在开启并应用…")
                    };
                    ui.text(text).text_sm().muted();
                } else if app.client.prefs.tailscale.enable {
                    let st = app.client.tailscale_status.as_ref();
                    let state = st.map(|s| s.state.as_str()).unwrap_or("starting");
                    state_badge(ui, state, zh);
                }
                ui.spacer();
            });
        if !can_ts && !is_concord {
            let warning = theme.warning;
            ui.text(t(
                zh,
                "Tailscale mesh requires the Concord engine. Switch the core engine to Concord in Settings.",
                "Tailscale 组网依赖 Concord 内核。请在「设置 → 内核引擎」切换到 Concord 后使用。",
            ))
            .text_sm()
            .text_color(warning);
        }
    });

    if !is_concord {
        ui.alert(t(
            zh,
            "Tailscale mesh is exclusive to the Concord engine; the current engine does not support it.",
            "Tailscale 异地组网是 Concord 内核专属能力，当前内核不支持，无法开启。请切换到 Concord 内核。",
        ))
        .warning();
        return;
    }

    if !app.client.prefs.tailscale.enable {
        if app.client.prefs.core_engine != rclash_core::config::CoreEngine::Concord {
            ui.empty(t(
                zh,
                "Switch to Concord engine to use Tailscale.",
                "请切换到 Concord 内核以使用 Tailscale。",
            ));
        } else {
            ui.text(t(
                zh,
                "Tailscale is currently off. Flip the switch above to configure login, exit node, routes and peer devices.",
                "当前未开启。打开上方开关后，即可配置登录认证、Exit Node、子网路由并查看在线设备。",
            ))
            .text_sm()
            .muted();
            if app.client.ts_runtime_touched && app.client.prefs.managed_mode_enabled {
                ui.column().w_fill().gap(6).pt(8).children(|ui| {
                    ui.text(t(
                        zh,
                        "Tunnels are closed. The tailscale runtime library stays in this core process until the core restarts.",
                        "组网隧道已停止释放；本次运行加载过的组网运行库会驻留到下次重启内核才彻底卸载。",
                    ))
                    .text_sm()
                    .muted();
                    if ui
                        .button(t(zh, "Unload mesh runtime (restart core)", "彻底卸载组网组件并释放内存（重启内核）"))
                        .outline()
                        .small()
                        .icon(IconName::RotateCcw)
                        .clicked()
                    {
                        app.client.unload_tailscale_runtime();
                    }
                });
            }
        }
        return;
    }

    status_block(app, ui, zh, narrow);
    config_blocks(app, ui, zh, narrow);
    exit_node_block(app, ui, zh);
    peers_block(app, ui, zh);
}

fn status_block(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, narrow: bool) {
    let st = app.client.tailscale_status.clone().unwrap_or_default();
    let note = st.tailnet_name.clone();
    block(
        ui,
        t(zh, "Node status", "节点与登录状态"),
        &note,
        |ui| {
            if st.state == "stopped" && st.login_state == "idle" && st.error.is_empty() {
                // HTTP-only mode or state not yet pushed: offer refresh.
                ui.row()
                    .w_fill()
                    .gap(8)
                    .flex_wrap()
                    .items_center()
                    .children(|ui| {
                        ui.text(t(
                            zh,
                            "Waiting for node status from the core…",
                            "正在等待内核上报 Tailscale 状态…",
                        ))
                        .text_sm()
                        .muted();
                    });
            }
            ui.row()
                .w_fill()
                .gap(8)
                .flex_wrap()
                .items_center()
                .children(|ui| {
                    ui.text(t(zh, "State", "当前状态")).text_sm().muted();
                    state_badge(ui, &st.state, zh);
                    if !st.own_ip.is_empty() {
                        ui.text(&st.own_ip).text_sm().mono().font_medium();
                    }
                    if !st.own_name.is_empty() {
                        ui.text(&st.own_name).text_sm().mono().muted();
                    }
                });
            if !st.error.is_empty() {
                ui.alert(&st.error).danger();
            }
            if !st.login_error.is_some() && st.login_state == "fetching" {
                ui.text(t(zh, "Requesting login URL…", "正在获取登录链接…"))
                    .text_sm()
                    .muted();
            }
            if let Some(err) = &st.login_error {
                ui.alert(format!("{}: {}", t(zh, "Login error", "登录获取失败"), err))
                    .warning();
            }
            if let Some(url) = &st.login_url {
                let panel = Style::column()
                    .w_fill()
                    .p(12)
                    .gap(8)
                    .rounded(ui.theme().radius)
                    .border(1, ui.theme().accent.alpha(0.4))
                    .bg(ui.theme().accent.alpha(0.08));
                ui.container(panel).children(|ui| {
                ui.text(t(
                    zh,
                    "This device needs to sign in to the tailnet. Open the link below in a browser and authorize with your Tailscale account:",
                    "这台设备需要登录加入你的 Tailscale 网络。点击下方按钮在浏览器打开授权链接，登录同一账号即可自动入网：",
                ))
                .text_sm()
                .font_medium();
                ui.text(url).text_sm().mono().selectable();
                ui.row().w_fill().gap(8).flex_wrap().children(|ui| {
                    let u = url.clone();
                    if ui
                        .button(t(zh, "Open in browser", "在浏览器打开"))
                        .icon(IconName::Globe)
                        .primary()
                        .small()
                        .clicked()
                    {
                        if crate::platform::open_url(&u) {
                            app.client.notice = Some(t(zh, "Opened login page in browser", "已在浏览器打开登录页面").into());
                        } else {
                            app.client.notice = Some(t(zh, "Copy the link manually to open it", "请手动复制链接到浏览器打开").into());
                        }
                    }
                    let u2 = url.clone();
                    if ui
                        .button(t(zh, "Copy link", "复制链接"))
                        .outline()
                        .small()
                        .icon(IconName::Copy)
                        .clicked()
                    {
                        crate::platform::copy_text(&u2);
                        app.client.notice = Some(t(zh, "Login link copied", "登录链接已复制到剪贴板").into());
                    }
                });
            });
            }
            ui.row()
                .w_fill()
                .gap(8)
                .flex_wrap()
                .items_center()
                .children(|ui| {
                    if ui
                        .button(t(zh, "Refresh status", "刷新状态"))
                        .outline()
                        .small()
                        .icon(IconName::Refresh)
                        .clicked()
                    {
                        app.client.refresh_tailscale_status();
                    }
                    if st.state != "running" {
                        let label = if st.login_url.is_some() {
                            t(zh, "Re-fetch login link", "重新获取登录链接")
                        } else {
                            t(zh, "Get login link & sign in", "获取登录链接并登录")
                        };
                        if ui
                            .button(label)
                            .outline()
                            .small()
                            .disabled(app.client.tailscale_busy)
                            .clicked()
                        {
                            app.client.tailscale_login();
                        }
                    }
                    if (!st.own_ip.is_empty() || st.state == "running")
                        && ui
                            .button(t(zh, "Sign out", "退出登录"))
                            .ghost()
                            .small()
                            .icon(IconName::Power)
                            .clicked()
                        {
                            app.client.tailscale_logout();
                        }
                });
            let _ = narrow;
        },
    );
}

fn config_blocks(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool, narrow: bool) {
    let p = app.client.prefs.tailscale.clone();
    let mut draft: Draft = ui.local("ts-draft", || Draft::from_prefs(&p));
    let mut dirty = false;

    // Row of boolean switches: routing / ephemeral / LAN access
    block(
        ui,
        t(zh, "This device & routing", "本机身份与路由"),
        "",
        |ui| {
            ui.column().w_fill().gap(12).children(|ui| {
                let mut eph = p.ephemeral;
                ui.switch(
                    &mut eph,
                    t(
                        zh,
                        "Ephemeral device (forget state on disconnect)",
                        "临时设备（断开或删除后忘记登录状态）",
                    ),
                );
                if eph != p.ephemeral {
                    let mut n = p.clone();
                    n.ephemeral = eph;
                    app.client.apply_tailscale(n);
                }
                let mut acc = p.accept_routes;
                ui.switch(
                    &mut acc,
                    t(
                        zh,
                        "Accept subnet routes from peers",
                        "接收对端宣告的子网路由（Subnet routes）",
                    ),
                );
                if acc != p.accept_routes {
                    let mut n = p.clone();
                    n.accept_routes = acc;
                    app.client.apply_tailscale(n);
                }
                let mut lan = p.exit_node_allow_lan_access;
                ui.switch(
                    &mut lan,
                    t(
                        zh,
                        "Allow LAN access when using an exit node",
                        "使用 Exit Node 时仍可访问本地局域网",
                    ),
                );
                if lan != p.exit_node_allow_lan_access {
                    let mut n = p.clone();
                    n.exit_node_allow_lan_access = lan;
                    app.client.apply_tailscale(n);
                }
            });
        },
    );

    block(
        ui,
        t(zh, "Identity & dialer", "身份与连接方式"),
        "",
        |ui| {
            ui.text(t(
            zh,
            "Hostname, AuthKey, custom control server (e.g. Headscale) and proxy dialer. Click Save below to apply.",
            "设备名称、预授权密钥（AuthKey）、自建控制服务器（如 Headscale）与拨号代理。修改后点击下方「保存并应用」。",
        ))
        .text_sm()
        .muted();
            form_grid(ui, narrow, |ui| {
                ui.field(t(zh, "Device hostname", "设备名称 (Hostname)"))
                    .children(|ui| {
                        dirty |= ui
                            .text_input(&mut draft.hostname)
                            .placeholder(t(zh, "Defaults to system hostname", "留空使用系统主机名"))
                            .w_fill()
                            .changed();
                    });
                ui.field(t(zh, "Auth key", "预授权密钥 (AuthKey)"))
                    .children(|ui| {
                        dirty |= ui
                            .text_input(&mut draft.auth_key)
                            .placeholder("tskey-auth-… (可选，无 Key 则浏览器登录)")
                            .password()
                            .revealable()
                            .w_fill()
                            .changed();
                    });
                ui.field(t(zh, "Control URL", "控制服务器 (Headscale / 官方)"))
                    .children(|ui| {
                        dirty |= ui
                            .text_input(&mut draft.control_url)
                            .placeholder("https://controlplane.tailscale.com（默认）")
                            .w_fill()
                            .changed();
                    });
            });

            // Dialer proxy selector from current strategy groups + nodes
            ui.row()
                .w_fill()
                .gap(8)
                .flex_wrap()
                .items_center()
                .children(|ui| {
                    ui.text(t(
                        zh,
                        "Dialer proxy (TCP via proxy)",
                        "拨号代理（走代理连控制服务器）",
                    ))
                    .text_sm()
                    .muted();
                    let mut opts: Vec<(String, String)> = vec![(
                        String::new(),
                        t(zh, "Direct (default)", "直连（默认）").to_owned(),
                    )];
                    for g in &app.client.proxies.groups {
                        if g.name != "GLOBAL" {
                            opts.push((g.name.clone(), format!("{} ({})", g.name, g.group_type)));
                        }
                    }
                    let mut chosen = draft.dialer_proxy.clone();
                    if !opts.iter().any(|(v, _)| *v == chosen) {
                        opts.push((chosen.clone(), chosen.clone()));
                    }
                    let sel_w = ui.available_width().min(280.0);
                    ui.row().w(sel_w).children(|ui| {
                        if ui.select(&mut chosen, &opts).w_fill().changed() {
                            dirty = true;
                        }
                    });
                    if chosen != draft.dialer_proxy {
                        draft.dialer_proxy = chosen;
                        dirty = true;
                    }
                });
            ui.text(t(
            zh,
            "When Tailscale login / DERP is blocked by your ISP, route its TCP traffic through a proxy group (UDP direct connections stay local).",
            "如果网络封锁了 Tailscale 登录或中继（DERP），可以选一个代理分组转发 TCP 流量（UDP 打洞仍走本地直连）。",
        ))
        .text_sm()
        .muted();

            // Inbound ports
            ui.row().w_fill().gap(12).flex_wrap().children(|ui| {
                ui.field("TCP").children(|ui| {
                    dirty |= ui
                        .text_input(&mut draft.tcp)
                        .placeholder("如 22, 8080")
                        .w(200)
                        .changed();
                });
                ui.field("UDP").children(|ui| {
                    dirty |= ui
                        .text_input(&mut draft.udp)
                        .placeholder(t(zh, "None", "留空无"))
                        .w(200)
                        .changed();
                });
            });
            ui.text(t(
            zh,
            "Inbound ports let tailnet peers reach local services on this device directly through Tailscale.",
            "入站端口：允许 Tailscale 网络内的其他设备通过这些端口直接访问本机服务（TCP/UDP）。",
        ))
        .text_sm()
        .muted();

            ui.row().w_fill().gap(8).children(|ui| {
                if ui
                    .button(t(zh, "Save & apply", "保存并应用"))
                    .icon(IconName::Check)
                    .primary()
                    .small()
                    .clicked()
                {
                    let mut next = app.client.prefs.tailscale.clone();
                    match draft.write_into(&mut next) {
                        Ok(()) => app.client.apply_tailscale(next),
                        Err(e) => app.client.last_error = Some(e),
                    }
                }
                if ui
                    .button(t(zh, "Reset fields", "还原修改"))
                    .ghost()
                    .small()
                    .clicked()
                {
                    draft = Draft::from_prefs(&app.client.prefs.tailscale);
                }
            });
            let _ = dirty;
        },
    );
    ui.local_mut("ts-draft", Draft::default, |d| *d = draft);
}

fn form_grid<R>(ui: &mut Ui<'_>, narrow: bool, f: impl FnOnce(&mut Ui<'_>) -> R) -> R {
    if narrow || ui.available_width() < 560.0 {
        ui.column().w_fill().gap(12).children(f)
    } else {
        ui.form().children(f)
    }
}

fn exit_node_block(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let st = app.client.tailscale_status.clone().unwrap_or_default();
    let saved = app.client.prefs.tailscale.exit_node.clone();
    let candidates: Vec<_> = st.peers.iter().filter(|p| p.exit_option).cloned().collect();
    block(
        ui,
        t(zh, "Exit node", "出口节点 (Exit Node)"),
        "",
        |ui| {
            ui.text(t(
            zh,
            "Route all internet traffic through a trusted device in your tailnet (e.g. your home machine).",
            "把本机所有公网流量都从组网内的一台信任设备（如家里的电脑 / NAS）出口转发。",
        ))
        .text_sm()
        .muted();
            let mut opts: Vec<(String, String)> = vec![(
                String::new(),
                t(zh, "None (use local network)", "不使用（本机直连出口）").into(),
            )];
            for p in &candidates {
                let addr = p.addrs.first().cloned().unwrap_or_default();
                let label = format!(
                    "{} ({}){}",
                    p.name,
                    addr,
                    if p.online {
                        ""
                    } else {
                        t(zh, " · offline", " · 离线")
                    }
                );
                opts.push((addr, label));
            }
            if !st.exit_node.is_empty() && !opts.iter().any(|(v, _)| *v == st.exit_node) {
                opts.push((st.exit_node.clone(), st.exit_node.clone()));
            }
            let mut selected = if !saved.is_empty() {
                saved.clone()
            } else {
                // match by peer id if exit_node is id-like
                st.exit_node.clone()
            };
            let mut opts_m = opts.clone();
            if !opts_m.iter().any(|(v, _)| *v == selected) {
                opts_m.push((selected.clone(), selected.clone()));
            }
            let w = ui.available_width().min(360.0);
            ui.row().w(w).children(|ui| {
                if ui.select(&mut selected, &opts_m).w_fill().changed() {
                    let mut next = app.client.prefs.tailscale.clone();
                    next.exit_node = selected.clone();
                    app.client.apply_tailscale(next);
                }
            });
            if !st.exit_node.is_empty() || !saved.is_empty() {
                let cur_label = st
                    .peers
                    .iter()
                    .find(|p| p.id == st.exit_node || p.addrs.contains(&st.exit_node))
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| st.exit_node.clone());
                ui.text(format!(
                    "{}: {}",
                    t(zh, "Current exit node", "当前生效出口"),
                    if cur_label.is_empty() {
                        &saved
                    } else {
                        &cur_label
                    }
                ))
                .text_sm()
                .muted();
            }
            if candidates.is_empty() {
                ui.text(t(
                zh,
                "No peers advertise an exit node yet. Run `tailscale up --advertise-exit-node` on a machine and approve it in the admin console.",
                "网内暂无设备开启出口节点功能。可在目标机器上运行 `tailscale up --advertise-exit-node` 并在 Tailscale 管理后台批准。",
            ))
            .text_sm()
            .muted();
            }
        },
    );
}

fn peers_block(app: &mut RclashApp, ui: &mut Ui<'_>, zh: bool) {
    let st = app.client.tailscale_status.clone().unwrap_or_default();
    let count = st.peers.len();
    block(
        ui,
        t(zh, "Tailnet devices", "组网设备"),
        &format!("{count}"),
        |ui| {
            if count == 0 {
                ui.empty(t(
                    zh,
                    "No peers in this tailnet yet, or not signed in.",
                    "当前网络暂无其他设备，或尚未登录。",
                ));
                return;
            }
            let narrow = ui.available_width() < 620.0;
            if narrow {
                ui.list(count)
                    .row_height(64)
                    .h((count as f32 * 64.0).min(320.0))
                    .bordered()
                    .rounded_md()
                    .show(|ui, i| {
                        let p = &st.peers[i];
                        peer_row(app, ui, zh, p, true);
                    });
                return;
            }
            ui.list(count)
                .row_height(40)
                .h((count as f32 * 40.0 + 4.0).min(320.0))
                .bordered()
                .rounded_md()
                .show(|ui, i| {
                    let p = &st.peers[i];
                    peer_row(app, ui, zh, p, false);
                });
        },
    );
}

fn peer_row(
    app: &mut RclashApp,
    ui: &mut Ui<'_>,
    zh: bool,
    p: &rclash_core::config::TailscalePeer,
    narrow: bool,
) {
    let theme = ui.theme();
    let addr = p.addrs.first().cloned().unwrap_or_default();
    let ping_text = app.client.tailscale_pings.get(&addr).cloned();
    ui.row()
        .w_fill()
        .h_fill()
        .px(10)
        .gap(10)
        .items_center()
        .children(|ui| {
            if narrow {
                ui.column().w_fill().gap(3).children(|ui| {
                    ui.row().gap(6).items_center().children(|ui| {
                        super::dot(
                            ui,
                            if p.online {
                                theme.success
                            } else {
                                theme.muted_foreground
                            },
                        );
                        ui.text(&p.name).text_sm().font_medium().truncate();
                        if p.exit_option {
                            ui.badge("Exit").success();
                        }
                    });
                    let info = match &ping_text {
                        Some(txt) => format!("{addr} · {txt}"),
                        None => format!("{} · {}", addr, p.os),
                    };
                    ui.text(info).text_sm().mono().muted().truncate();
                });
            } else {
                ui.row().gap(8).items_center().w_fill().children(|ui| {
                    super::dot(
                        ui,
                        if p.online {
                            theme.success
                        } else {
                            theme.muted_foreground
                        },
                    );
                    ui.text(&p.name).text_sm().font_medium().w(220).truncate();
                });
                ui.text(&addr).text_sm().mono().w(130).muted();
                ui.text(&p.os).text_sm().w(90).muted();
                if p.exit_option {
                    ui.badge("Exit Node");
                }
                let status = match &ping_text {
                    Some(txt) => txt.clone(),
                    None => t(
                        zh,
                        if p.online { "Online" } else { "Offline" },
                        if p.online { "在线" } else { "离线" },
                    )
                    .to_owned(),
                };
                ui.text(status).text_sm().mono().w_fill().muted().truncate();
            }
            if !addr.is_empty()
                && ui
                    .button("Ping")
                    .icon(IconName::Zap)
                    .outline()
                    .small()
                    .tooltip(t(
                        zh,
                        "Test direct vs DERP path",
                        "测试直连打洞还是 DERP 中继",
                    ))
                    .clicked()
            {
                app.client.tailscale_ping(addr.clone());
            }
        });
}

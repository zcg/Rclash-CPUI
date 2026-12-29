use crate::client::Client;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use crate::client::Health;
use crate::views;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use cpui::Options;
use cpui::{App, AppControl, Bitmap, Ui, Window};
use rclash_core::config::{AppPaths, Preferences, SupportedLocale, ThemeMode};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use rclash_core::models::RoutingMode;

pub const APP_NAME: &str = "Rclash-CPUI";

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use cpui_desktop::{SingleInstance, Tray, TrayEvent, TrayItem, TrayMenu};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub type InstanceGuard = Option<SingleInstance>;

#[cfg(any(target_os = "android", target_os = "ios"))]
pub type InstanceGuard = ();

pub fn app_icon(size: u32) -> Bitmap {
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    let c = (size as f64 - 1.0) / 2.0;
    let outer = size as f64 / 2.0 - 1.0;
    for y in 0..size {
        for x in 0..size {
            let d = ((f64::from(x) - c).powi(2) + (f64::from(y) - c).powi(2)).sqrt();
            let alpha = (outer - d).clamp(0.0, 1.0);
            let ring = ((d - outer * 0.62).abs() < outer * 0.11) as u8;
            let (r, g, b) = if ring == 1 {
                (240, 237, 230)
            } else {
                (61, 101, 153)
            };
            rgba.extend([r, g, b, (alpha * 255.0) as u8]);
        }
    }
    Bitmap::from_rgba(size, size, rgba).expect("valid icon dimensions")
}

pub struct RclashApp {
    pub client: Client,
    pub instance: InstanceGuard,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub tray: Option<Tray>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    tray_signature: String,
    theme_key: String,
    locale_key: String,
    waker_ready: bool,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    restore_guard_until: Option<std::time::Instant>,
}

impl RclashApp {
    pub fn new(
        paths: AppPaths,
        prefs: Preferences,
        instance: InstanceGuard,
        silent_autostart: bool,
    ) -> Self {
        Self {
            client: Client::new(paths, prefs, silent_autostart),
            instance,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            tray: None,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            tray_signature: String::new(),
            theme_key: String::new(),
            locale_key: String::new(),
            waker_ready: false,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            restore_guard_until: None,
        }
    }

    pub fn has_tray(&self) -> bool {
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            self.tray.is_some()
        }
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            false
        }
    }

    pub fn is_zh(&self) -> bool {
        matches!(self.client.prefs.effective_locale(), SupportedLocale::ZhCn)
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn ensure_tray(&mut self, app: &mut AppControl<'_>) {
        if std::env::args().any(|a| a == "--ui-preview") {
            return;
        }
        if self.tray.is_some() {
            return;
        }
        if let Ok(tray) = Tray::new("io.rclash.cpui.desktop", &app_icon(64)) {
            tray.wake_with(app.waker());
            tray.set_tooltip(APP_NAME);
            tray.set_menu(&self.build_tray_menu());
            self.tray = Some(tray);
            self.tray_signature = self.tray_signature();
        }
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn tray_signature(&self) -> String {
        let c = &self.client;
        let mut out = format!(
            "{:?}|{:?}|{:?}|{}|{}",
            c.config.mode,
            c.health,
            c.capabilities,
            c.prefs.effective_locale() as u8,
            c.proxies.groups.len()
        );
        for group in c
            .proxies
            .groups
            .iter()
            .filter(|g| g.is_selector() && !g.hidden)
            .take(8)
        {
            out.push_str(&format!(
                "|{}={};{}",
                group.name,
                group.now,
                group.all.join(",")
            ));
        }
        out
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn build_tray_menu(&self) -> TrayMenu {
        let zh = self.is_zh();
        let c = &self.client;
        let mut menu = TrayMenu::new().item(TrayItem::new(
            "open",
            if zh { "打开窗口" } else { "Open window" },
        ));
        menu = menu.separator();
        let connected = c.health == Health::Connected;
        if connected || !c.capabilities.allow_runtime_config_patch {
            let mut modes = TrayMenu::new();
            for (id, label) in [
                ("mode:rule", if zh { "规则" } else { "Rule" }),
                ("mode:global", if zh { "全局" } else { "Global" }),
                ("mode:direct", if zh { "直连" } else { "Direct" }),
            ] {
                let mode = match id {
                    "mode:rule" => RoutingMode::Rule,
                    "mode:global" => RoutingMode::Global,
                    _ => RoutingMode::Direct,
                };
                modes = modes.item(TrayItem::new(id, label).checked(c.config.mode == mode));
            }
            menu = menu.submenu(if zh { "路由模式" } else { "Routing mode" }, modes);
        }
        let selectors: Vec<_> = c
            .proxies
            .groups
            .iter()
            .filter(|g| g.is_selector() && !g.hidden && g.name != "GLOBAL")
            .take(8)
            .collect();
        if !selectors.is_empty() {
            menu = menu.separator();
            for group in selectors {
                let mut sub = TrayMenu::new();
                for node in group.all.iter().take(40) {
                    let id = format!("proxy|{}|{}", group.name, node);
                    sub = sub.item(TrayItem::new(id, node).checked(*node == group.now));
                }
                menu = menu.submenu(&group.name, sub);
            }
        }
        menu.separator()
            .item(TrayItem::new("quit", if zh { "退出" } else { "Quit" }))
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn handle_tray(&mut self, app: &mut AppControl<'_>) {
        self.ensure_tray(app);
        let events: Vec<_> = self
            .tray
            .as_ref()
            .map(|t| t.events().collect())
            .unwrap_or_default();
        for event in events {
            match event {
                TrayEvent::Clicked => self.show_main(app),
                TrayEvent::Menu(id) if id == "open" => self.show_main(app),
                TrayEvent::Menu(id) if id == "quit" => {
                    self.client.shutdown();
                    app.quit();
                    return;
                }
                TrayEvent::Menu(id) if id.starts_with("mode:") => {
                    let mode = match id.as_str() {
                        "mode:global" => RoutingMode::Global,
                        "mode:direct" => RoutingMode::Direct,
                        _ => RoutingMode::Rule,
                    };
                    self.client.set_routing_mode(mode);
                }
                TrayEvent::Menu(id) if id.starts_with("proxy|") => {
                    let mut parts = id.splitn(3, '|');
                    let _ = parts.next();
                    if let (Some(group), Some(node)) = (parts.next(), parts.next()) {
                        self.client.select_proxy(group.to_owned(), node.to_owned());
                    }
                }
                _ => {}
            }
        }
        let sig = self.tray_signature();
        if sig != self.tray_signature {
            if let Some(tray) = &self.tray {
                tray.set_menu(&self.build_tray_menu());
            }
            self.tray_signature = sig;
        }
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn show_main(&mut self, app: &mut AppControl<'_>) {
        // Guard window from entering lightweight mode while async open/show requests settle.
        self.restore_guard_until =
            Some(std::time::Instant::now() + std::time::Duration::from_millis(1500));
        self.client.exit_lightweight();
        let (light, dark) = crate::theme::theme_pair(
            &self.client.prefs.palette,
            &self.client.prefs.custom_theme,
            self.client.prefs.ui_zoom,
            self.client.prefs.reduce_motion,
        );
        // CPUI open_window is idempotent: opens if closed, otherwise restores focus/shows/unminimizes.
        app.open_window(
            Window::MAIN,
            Options::new(APP_NAME)
                .size(1240.0, 840.0)
                .min_size(960.0, 640.0)
                .zoom(self.client.prefs.ui_zoom)
                .icon(app_icon(64))
                .themes(light, dark),
        );
    }

    fn sync_appearance(&mut self, ui: &mut Ui<'_>) {
        let prefs = &self.client.prefs;
        let theme_mode = prefs.theme_mode;
        let key = format!(
            "{:?}|{}|{:?}|{}|{}",
            theme_mode, prefs.palette, prefs.custom_theme, prefs.ui_zoom, prefs.reduce_motion
        );
        if key != self.theme_key {
            let (light, dark) = crate::theme::theme_pair(
                &prefs.palette,
                &prefs.custom_theme,
                prefs.ui_zoom,
                prefs.reduce_motion,
            );
            match theme_mode {
                ThemeMode::System => ui.set_themes(light, dark),
                ThemeMode::Light => ui.set_theme(light),
                ThemeMode::Dark => ui.set_theme(dark),
            }
            self.theme_key = key;
            ui.request_repaint();
        }
        let zoom = prefs.ui_zoom.clamp(0.8, 1.5);
        if (ui.zoom() - zoom).abs() > f32::EPSILON {
            ui.set_zoom(zoom);
        }
        let locale = prefs.effective_locale();
        let locale_key = format!("{locale:?}");
        if locale_key != self.locale_key {
            let cpui_locale = if matches!(locale, SupportedLocale::ZhCn) {
                cpui::Locale::zh_cn()
            } else {
                cpui::Locale::en()
            };
            ui.set_locale(cpui_locale);
            self.locale_key = locale_key;
        }
    }
}

impl App for RclashApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.client.drain_events();
        self.sync_appearance(ui);
        views::shell(self, ui);
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if !self.waker_ready {
            self.waker_ready = true;
            let waker = app.waker();
            self.client.set_waker(waker);
        }
        self.client.startup();
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            self.handle_tray(app);
            let now = std::time::Instant::now();
            if self.restore_guard_until.is_some_and(|until| now >= until) {
                self.restore_guard_until = None;
            }
            // Only auto-enter lightweight on real user minimization (when main window is minimized),
            // and NEVER when a restore/open request was just issued. Close-to-tray is handled in close_requested.
            let main_minimized =
                app.windows().contains(&Window::MAIN) && app.is_window_minimized(Window::MAIN);
            if self.restore_guard_until.is_none() && main_minimized && !self.client.lightweight {
                self.client.enter_lightweight();
            }
            let activations: Vec<_> = self
                .instance
                .as_ref()
                .map(|i| i.activations().collect())
                .unwrap_or_default();
            for activation in activations {
                let autostart = activation
                    .args()
                    .iter()
                    .any(|a| a == std::ffi::OsStr::new("--autostart"));
                if !autostart {
                    self.show_main(app);
                }
            }
            if self.client.silent_autostart
                && self.tray.is_some()
                && app.windows().contains(&Window::MAIN)
            {
                self.client.silent_autostart = false;
                app.close_window(Window::MAIN);
            }
            if app.windows().is_empty() && self.tray.is_none() {
                self.client.shutdown();
                app.quit();
                return;
            }
        }
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            if app.windows().is_empty() {
                self.client.shutdown();
                app.quit();
                return;
            }
        }
        self.client.drain_events();
    }

    fn close_requested(&mut self, _window: Window) -> bool {
        #[cfg(target_os = "android")]
        {
            // On Android, releasing telemetry/UI state on close while keeping the VPN service
            // alive avoids holding CPUI + Concord UI state in memory while backgrounded.
            self.client.enter_lightweight();
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            if self.tray.is_some() {
                self.restore_guard_until = None;
                self.client.enter_lightweight();
                return true;
            }
            self.client.shutdown();
        }
        true
    }
}

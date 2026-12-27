use crate::error::CoreError;
use crate::models::{CoreEndpoint, LogLevel, Override, Profile, RoutingMode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const CURRENT_SCHEMA_VERSION: u32 = 2;
pub const CONCORD_TUN_SERVICE_PROTOCOL: u32 = 3;
pub const CUSTOM_PALETTE_ID: &str = "custom";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportedLocale {
    #[default]
    En,
    ZhCn,
    Ja,
    Ko,
    De,
    Es,
    Fr,
    Id,
    It,
    Pt,
    Ru,
    Vi,
}

impl SupportedLocale {
    pub const ALL: [Self; 12] = [
        Self::En,
        Self::ZhCn,
        Self::Ja,
        Self::Ko,
        Self::De,
        Self::Es,
        Self::Fr,
        Self::Id,
        Self::It,
        Self::Pt,
        Self::Ru,
        Self::Vi,
    ];

    pub fn native_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::ZhCn => "简体中文",
            Self::Ja => "日本語",
            Self::Ko => "한국어",
            Self::De => "Deutsch",
            Self::Es => "Español",
            Self::Fr => "Français",
            Self::Id => "Bahasa Indonesia",
            Self::It => "Italiano",
            Self::Pt => "Português",
            Self::Ru => "Русский",
            Self::Vi => "Tiếng Việt",
        }
    }

    fn from_tag(tag: &str) -> Option<Self> {
        let language = tag.split(['-', '_', '.', '@']).next()?;
        match language.to_ascii_lowercase().as_str() {
            "en" => Some(Self::En),
            "zh" => Some(Self::ZhCn),
            "ja" => Some(Self::Ja),
            "ko" => Some(Self::Ko),
            "de" => Some(Self::De),
            "es" => Some(Self::Es),
            "fr" => Some(Self::Fr),
            "id" => Some(Self::Id),
            "it" => Some(Self::It),
            "pt" => Some(Self::Pt),
            "ru" => Some(Self::Ru),
            "vi" => Some(Self::Vi),
            _ => None,
        }
    }

    pub fn detect_system() -> Self {
        static SYSTEM: std::sync::OnceLock<SupportedLocale> = std::sync::OnceLock::new();
        *SYSTEM.get_or_init(|| {
            sys_locale::get_locales()
                .find_map(|tag| Self::from_tag(&tag))
                .unwrap_or_default()
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyViewMode {
    #[default]
    Grid,
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxySortMode {
    #[default]
    Default,
    DelayAsc,
    NameAsc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreEngine {
    #[default]
    Mihomo,
    Meow,
    ClashRs,
    Concord,
}

impl CoreEngine {
    pub const ALL: [Self; 4] = [Self::Mihomo, Self::Meow, Self::ClashRs, Self::Concord];

    pub fn binary_stem(self) -> &'static str {
        match self {
            CoreEngine::Mihomo => "mihomo",
            CoreEngine::Meow => "meow",
            CoreEngine::ClashRs => "clash-rs",
            CoreEngine::Concord => "concord",
        }
    }

    pub fn executable_name(self) -> String {
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        format!("{}{suffix}", self.binary_stem())
    }

    pub fn display_name(self) -> &'static str {
        match self {
            CoreEngine::Mihomo => "Mihomo",
            CoreEngine::Meow => "meow-rs",
            CoreEngine::ClashRs => "clash-rs",
            CoreEngine::Concord => "Concord",
        }
    }

    pub fn env_override_var(self) -> &'static str {
        match self {
            CoreEngine::Mihomo => "RCLASH_MIHOMO_BIN",
            CoreEngine::Meow => "RCLASH_MEOW_BIN",
            CoreEngine::ClashRs => "RCLASH_CLASH_RS_BIN",
            CoreEngine::Concord => "RCLASH_CONCORD_BIN",
        }
    }

    pub fn supports_release_download(self) -> bool {
        self != Self::Concord
    }

    pub fn run_args<'a>(
        self,
        runtime_dir: &'a Path,
        config_file: &'a Path,
    ) -> impl Iterator<Item = &'a OsStr> {
        (self == Self::Concord)
            .then(|| OsStr::new("run"))
            .into_iter()
            .chain([
                OsStr::new("-d"),
                runtime_dir.as_os_str(),
                OsStr::new("-f"),
                config_file.as_os_str(),
            ])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreChannel {
    #[default]
    Stable,
    Alpha,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionProxyMode {
    #[default]
    AutoFallback,
    Direct,
    ViaProxy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunPrivilegeTrack {
    #[default]
    Service,
    Fallback,
}

pub fn default_sysproxy_bypass() -> Vec<String> {
    vec![
        "localhost".into(),
        "127.0.0.1".into(),
        "::1".into(),
        "*.local".into(),
        "10.0.0.0/8".into(),
        "172.16.0.0/12".into(),
        "192.168.0.0/16".into(),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomThemePalette {
    pub bg: Option<String>,
    pub surface: Option<String>,
    pub border: Option<String>,
    pub text_primary: Option<String>,
    pub text_muted: Option<String>,
    pub accent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomThemePreferences {
    pub light: CustomThemePalette,
    pub dark: CustomThemePalette,
}

impl CustomThemePreferences {
    pub fn variant(&self, is_dark: bool) -> &CustomThemePalette {
        if is_dark {
            &self.dark
        } else {
            &self.light
        }
    }
}

pub fn normalize_hex_rgb(input: &str) -> Option<String> {
    let trimmed = input.trim().trim_start_matches('#');
    if trimmed.len() != 6 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("#{}", trimmed.to_ascii_lowercase()))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub schema_version: u32,
    pub theme_mode: ThemeMode,
    pub palette: String,
    pub custom_theme: CustomThemePreferences,
    pub ui_zoom: f32,
    pub reduce_motion: bool,
    /// Fail-closed privacy protection: keep local system proxy during core crash auto-restart
    /// so traffic cannot bypass the proxy directly while the core restarts.
    pub fail_closed: bool,
    /// When the mixed port is occupied by another process, auto-pick the next free port.
    pub port_fallback: bool,
    pub locale: Option<SupportedLocale>,
    pub sidebar_collapsed: bool,
    pub sidebar_width: f32,
    pub active_endpoint_id: Option<String>,
    pub endpoints: Vec<CoreEndpoint>,
    pub pinned_proxy_groups: Vec<String>,
    pub proxy_group_order: Vec<String>,
    pub proxy_view_mode: ProxyViewMode,
    pub proxy_sort_mode: ProxySortMode,
    pub hide_unavailable_proxies: bool,
    pub delay_test_url: String,
    pub delay_test_timeout_ms: u32,
    pub macos_menubar_speed: bool,
    pub macos_hide_dock_when_closed: bool,
    pub tray_enabled: bool,
    pub auto_update: bool,
    pub beta_updates: bool,
    pub launch_at_login: bool,
    pub silent_start: bool,
    pub routing_mode: RoutingMode,
    pub selected_proxy_group: Option<String>,
    pub selected_proxies: BTreeMap<String, String>,
    // Stage 5 & 6: Managed Core, System Proxy, TUN, Subscriptions
    pub managed_mode_enabled: bool,
    pub managed_mixed_port: u16,
    pub managed_allow_lan: bool,
    pub managed_ipv6: bool,
    pub managed_log_level: LogLevel,
    pub core_engine: CoreEngine,
    pub core_channel: CoreChannel,
    pub custom_core_path: Option<PathBuf>,
    pub sysproxy_enabled: bool,
    pub sysproxy_bypass: Vec<String>,
    pub tun_enabled: bool,
    pub subscription_user_agent: String,
    pub subscription_proxy_mode: SubscriptionProxyMode,
    /// Explicit outbound network interface name. `None` or empty means Auto (best physical adapter).
    #[serde(default)]
    pub outbound_interface: Option<String>,
    #[serde(default)]
    pub tailscale: TailscalePreferences,
    /// Process attribution mode for managed cores: "off", "strict" (on-demand) or "always".
    #[serde(default = "default_find_process_mode")]
    pub find_process_mode: String,
    /// Automatic subscription refresh interval in hours (0 = disabled). Default: 6 hours.
    #[serde(default = "default_sub_auto_update_hours")]
    pub subscription_auto_update_hours: u32,
}

fn default_find_process_mode() -> String {
    "strict".to_string()
}
fn default_sub_auto_update_hours() -> u32 {
    6
}

pub const DEFAULT_MIXED_PORT: u16 = 7890;

impl Default for Preferences {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            theme_mode: ThemeMode::System,
            palette: "default".to_string(),
            custom_theme: CustomThemePreferences::default(),
            ui_zoom: 1.0,
            reduce_motion: false,
            fail_closed: true,
            port_fallback: false,
            locale: None,
            sidebar_collapsed: false,
            sidebar_width: 200.0,
            active_endpoint_id: None,
            endpoints: Vec::new(),
            pinned_proxy_groups: Vec::new(),
            proxy_group_order: Vec::new(),
            proxy_view_mode: ProxyViewMode::Grid,
            proxy_sort_mode: ProxySortMode::Default,
            hide_unavailable_proxies: false,
            delay_test_url: "https://www.gstatic.com/generate_204".to_string(),
            delay_test_timeout_ms: 5000,
            macos_menubar_speed: false,
            macos_hide_dock_when_closed: true,
            tray_enabled: true,
            auto_update: true,
            beta_updates: false,
            launch_at_login: false,
            silent_start: false,
            routing_mode: RoutingMode::Rule,
            selected_proxy_group: None,
            selected_proxies: BTreeMap::new(),
            managed_mode_enabled: false,
            managed_mixed_port: DEFAULT_MIXED_PORT,
            managed_allow_lan: false,
            managed_ipv6: false,
            managed_log_level: LogLevel::Info,
            core_engine: CoreEngine::Concord,
            core_channel: CoreChannel::Stable,
            custom_core_path: None,
            sysproxy_enabled: false,
            sysproxy_bypass: default_sysproxy_bypass(),
            tun_enabled: false,
            subscription_user_agent: "clash.meta/Rclash".to_string(),
            subscription_proxy_mode: SubscriptionProxyMode::AutoFallback,
            outbound_interface: None,
            tailscale: TailscalePreferences::default(),
            find_process_mode: default_find_process_mode(),
            subscription_auto_update_hours: default_sub_auto_update_hours(),
        }
    }
}

impl Preferences {
    pub fn effective_locale(&self) -> SupportedLocale {
        self.locale.unwrap_or_else(SupportedLocale::detect_system)
    }

    pub fn clamped_zoom(&self) -> f32 {
        self.ui_zoom.clamp(0.8, 1.5)
    }

    pub fn clamped_sidebar_width(&self) -> f32 {
        self.sidebar_width.clamp(156.0, 300.0)
    }

    pub fn load_or_default(path: &Path) -> Self {
        Self::load_or_default_with_migrated(path).0
    }

    pub fn load_or_default_with_migrated(path: &Path) -> (Self, bool) {
        match fs::read_to_string(path) {
            Ok(raw) => match migrate_preferences_toml_with_flag(&raw) {
                Ok(res) => res,
                Err(_) => (Self::default(), false),
            },
            Err(_) => (Self::default(), false),
        }
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), CoreError> {
        let content =
            toml::to_string_pretty(self).map_err(|e| CoreError::Serialization(e.to_string()))?;
        write_atomic_secure(path, content.as_bytes())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileIndex {
    pub schema_version: u32,
    pub active_profile_id: Option<String>,
    pub profiles: Vec<Profile>,
    pub global_overrides: Vec<Override>,
}

impl Default for ProfileIndex {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            active_profile_id: None,
            profiles: Vec::new(),
            global_overrides: Vec::new(),
        }
    }
}

impl ProfileIndex {
    pub fn activate(&mut self, id: &str) -> Result<(), CoreError> {
        if !self.profiles.iter().any(|p| p.id == id) {
            return Err(CoreError::NotFound(format!("profile {id}")));
        }
        self.active_profile_id = Some(id.to_owned());
        Ok(())
    }

    pub fn remove_profile(&mut self, id: &str) -> Option<Profile> {
        let pos = self.profiles.iter().position(|p| p.id == id)?;
        let removed = self.profiles.remove(pos);
        self.active_profile_id = self.active_profile_or_first().map(|p| p.id.clone());
        Some(removed)
    }

    pub fn active_profile_or_first(&self) -> Option<&Profile> {
        self.active_profile_id
            .as_deref()
            .and_then(|id| self.profiles.iter().find(|profile| profile.id == id))
            .or_else(|| self.profiles.first())
    }

    pub fn load_or_default(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(raw) => migrate_profiles_toml(&raw).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), CoreError> {
        let content =
            toml::to_string_pretty(self).map_err(|e| CoreError::Serialization(e.to_string()))?;
        write_atomic_secure(path, content.as_bytes())
    }
}

pub fn migrate_preferences_toml(raw: &str) -> Result<Preferences, CoreError> {
    migrate_preferences_toml_with_flag(raw).map(|(prefs, _)| prefs)
}

fn migrate_preferences_toml_with_flag(raw: &str) -> Result<(Preferences, bool), CoreError> {
    let mut prefs: Preferences =
        toml::from_str(raw).map_err(|e| CoreError::Serialization(e.to_string()))?;
    let mut migrated = false;
    if prefs.schema_version < 2 {
        prefs.macos_hide_dock_when_closed = true;
        prefs.schema_version = CURRENT_SCHEMA_VERSION;
        migrated = true;
    }
    prefs.ui_zoom = prefs.ui_zoom.clamp(0.8, 1.5);
    if prefs.managed_mixed_port == 0 {
        prefs.managed_mixed_port = DEFAULT_MIXED_PORT;
        migrated = true;
    }
    Ok((prefs, migrated))
}

pub fn migrate_profiles_toml(raw: &str) -> Result<ProfileIndex, CoreError> {
    let mut index: ProfileIndex =
        toml::from_str(raw).map_err(|e| CoreError::Serialization(e.to_string()))?;
    if index.schema_version < CURRENT_SCHEMA_VERSION {
        index.schema_version = CURRENT_SCHEMA_VERSION;
    }
    Ok(index)
}

/// Independent OS-standard Rclash directories (never shared with Clash Verge Rev).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl AppPaths {
    /// Build data/config directories under an explicit root. Used by mobile
    /// hosts that must inject their sandbox path instead of probing desktop dirs.
    pub fn portable(root: PathBuf) -> Self {
        Self {
            config_dir: root.clone(),
            data_dir: root,
        }
    }

    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    pub fn resolve() -> Self {
        if let Some(root) = std::env::var_os("RCLASH_CPUI_DATA_DIR").filter(|v| !v.is_empty()) {
            let base = PathBuf::from(root);
            return Self {
                config_dir: base.clone(),
                data_dir: base,
            };
        }
        #[cfg(target_os = "windows")]
        {
            let exe_dir = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf));
            let portable = std::env::var_os("RCLASH_CPUI_PORTABLE").is_some_and(|v| v == "1")
                || exe_dir
                    .as_ref()
                    .is_some_and(|dir| dir.join("rclash-cpui.portable").is_file());
            if portable {
                if let Some(dir) = exe_dir {
                    let base = dir.join("data");
                    return Self {
                        config_dir: base.clone(),
                        data_dir: base,
                    };
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            let base = dirs::data_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Rclash-CPUI");
            Self {
                config_dir: base.clone(),
                data_dir: base,
            }
        }
        #[cfg(target_os = "windows")]
        {
            let base = dirs::config_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Rclash-CPUI");
            Self {
                config_dir: base.clone(),
                data_dir: base,
            }
        }
        #[cfg(target_os = "linux")]
        {
            let config_dir = dirs::config_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("rclash-cpui");
            let data_dir = dirs::data_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("rclash-cpui");
            Self {
                config_dir,
                data_dir,
            }
        }
    }

    pub fn preferences_file(&self) -> PathBuf {
        self.config_dir.join("preferences.toml")
    }

    pub fn profiles_file(&self) -> PathBuf {
        self.config_dir.join("profiles.toml")
    }

    pub fn profiles_dir(&self) -> PathBuf {
        self.data_dir.join("profiles")
    }

    pub fn overrides_dir(&self) -> PathBuf {
        self.data_dir.join("overrides")
    }

    pub fn runtime_dir(&self) -> PathBuf {
        self.data_dir.join("runtime")
    }

    pub fn geodb_dir(&self) -> PathBuf {
        self.data_dir.join("geodb")
    }

    pub fn runtime_config_file(&self) -> PathBuf {
        self.runtime_dir().join("runtime_config.yaml")
    }

    pub fn last_good_config_file(&self) -> PathBuf {
        self.runtime_dir().join("runtime_config.last_good.yaml")
    }

    pub fn cores_dir(&self) -> PathBuf {
        self.data_dir.join("cores")
    }

    pub fn sysproxy_backup_file(&self) -> PathBuf {
        self.runtime_dir().join("sysproxy_backup.json")
    }

    pub fn sysproxy_dirty_lock_file(&self) -> PathBuf {
        self.runtime_dir().join("sysproxy_dirty.lock")
    }

    pub fn managed_controller_socket(&self) -> PathBuf {
        self.runtime_dir().join("rclash-mihomo.sock")
    }

    pub fn managed_controller_pipe(&self) -> String {
        r"\\.\pipe\rclash-mihomo".to_string()
    }
}

/// Ensures `path` exists with `0700` owner-only permissions on Unix.
pub fn ensure_secure_dir(path: &Path) -> Result<(), CoreError> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Atomically writes `bytes` to `path` with `0600` permissions on Unix.
pub fn write_atomic_secure(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    secure_temp_file(path, bytes)?
        .persist(path)
        .map_err(|e| CoreError::Io(e.error))?;
    Ok(())
}

/// Publish newly allocated files without replacing data missing from the index.
pub fn write_new_secure(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    secure_temp_file(path, bytes)?
        .persist_noclobber(path)
        .map_err(|e| CoreError::Io(e.error))?;
    Ok(())
}

fn secure_temp_file(path: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile, CoreError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o600))?;
    }
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    Ok(tmp)
}

#[cfg(test)]
mod tests {
    #[test]
    fn tailscale_preferences_default_off_and_validation() {
        let d = TailscalePreferences::default();
        assert!(!d.enable);
        assert!(d.validate().is_ok());

        let mut p = d.clone();
        p.enable = true;
        p.dialer_proxy = "TAILSCALE".into();
        assert!(p.validate().is_err());

        p.dialer_proxy = "DIRECT".into();
        p.control_url = "not-a-url".into();
        assert!(p.validate().is_err());

        p.control_url = "https://hs.example.com".into();
        assert!(p.validate().is_ok());

        p.inbound_tcp = vec![1];
        assert!(p.validate().is_err());
        p.inbound_tcp = vec![22, 8080];
        assert!(p.validate().is_ok());

        let toml = toml::to_string(&p).unwrap();
        let back: TailscalePreferences = toml::from_str(&toml).unwrap();
        assert_eq!(p, back);
    }

    use super::*;
    use crate::models::{EndpointTransport, Profile, ProfileKind, TlsMode};

    #[test]
    fn profile_index_selects_active_profile_or_first() {
        let mut index = ProfileIndex {
            profiles: ["first", "active"]
                .into_iter()
                .map(|id| Profile {
                    id: id.into(),
                    name: id.into(),
                    kind: ProfileKind::Local {
                        file_name: format!("{id}.yaml"),
                    },
                    updated_at: None,
                    overrides: Vec::new(),
                    proxy_chains: Default::default(),
                })
                .collect(),
            ..ProfileIndex::default()
        };
        assert_eq!(index.active_profile_or_first().unwrap().id, "first");
        index.activate("active").unwrap();
        assert!(index.activate("missing").is_err());
        assert_eq!(index.active_profile_or_first().unwrap().id, "active");
        assert_eq!(index.remove_profile("active").unwrap().id, "active");
        assert_eq!(index.active_profile_id.as_deref(), Some("first"));
        index.active_profile_id = Some("missing".into());
        assert_eq!(index.active_profile_or_first().unwrap().id, "first");
        index.remove_profile("first").unwrap();
        assert!(index.active_profile_id.is_none());
        assert!(index.active_profile_or_first().is_none());
    }

    #[test]
    fn locale_tags_and_saved_preferences_roundtrip() {
        let mut names = std::collections::HashSet::new();
        for locale in SupportedLocale::ALL {
            assert!(names.insert(locale.native_name()));
            let prefs = Preferences {
                locale: Some(locale),
                ..Preferences::default()
            };
            let saved = toml::to_string(&prefs).unwrap();
            let restored = migrate_preferences_toml(&saved).unwrap();
            assert_eq!(restored.locale, Some(locale));
            let tag = toml::Value::try_from(locale).unwrap();
            assert_eq!(
                SupportedLocale::from_tag(tag.as_str().unwrap()),
                Some(locale)
            );
        }
        for (tag, locale) in [
            ("zh_cn", SupportedLocale::ZhCn),
            ("zh-Hans-CN", SupportedLocale::ZhCn),
            ("pt-BR", SupportedLocale::Pt),
            ("DE_de.UTF-8", SupportedLocale::De),
            ("es-419", SupportedLocale::Es),
        ] {
            assert_eq!(SupportedLocale::from_tag(tag), Some(locale));
        }
        assert_eq!(SupportedLocale::from_tag("invalid"), None);
        assert_eq!(SupportedLocale::from_tag("zhx"), None);
    }

    #[test]
    fn preferences_roundtrip_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("preferences.toml");
        let mut prefs = Preferences::default();
        prefs.palette = "tokyo-night".into();
        prefs.ui_zoom = 1.25;
        prefs.launch_at_login = true;
        prefs.silent_start = true;
        prefs.routing_mode = RoutingMode::Global;
        prefs.selected_proxy_group = Some("Proxy".into());
        prefs
            .selected_proxies
            .insert("Proxy".into(), "HK-01".into());
        prefs.endpoints.push(CoreEndpoint {
            id: "local".into(),
            name: "Local".into(),
            transport: EndpointTransport::Http {
                base_url: "http://127.0.0.1:9090".into(),
                tls_mode: TlsMode::SystemRoots,
            },
            secret: Some("super-secret".into()),
            is_auto_discovered: false,
            is_verge_managed: false,
            allow_runtime_config_patch: Some(true),
        });

        prefs.save_atomic(&file).unwrap();
        let loaded = Preferences::load_or_default(&file);
        assert_eq!(loaded.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(loaded.palette, "tokyo-night");
        assert_eq!(loaded.ui_zoom, 1.25);
        assert!(loaded.launch_at_login);
        assert!(loaded.silent_start);
        assert_eq!(loaded.routing_mode, RoutingMode::Global);
        assert_eq!(loaded.selected_proxy_group.as_deref(), Some("Proxy"));
        assert_eq!(
            loaded.selected_proxies.get("Proxy").map(String::as_str),
            Some("HK-01")
        );
        assert_eq!(loaded.endpoints.len(), 1);
        assert_eq!(loaded.endpoints[0].secret.as_deref(), Some("super-secret"));
        assert_eq!(loaded.core_engine, CoreEngine::Concord);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn migration_handles_missing_and_extra_fields() {
        let raw = r#"
schema_version = 0
palette = "nord"
future_unknown_field = true
"#;
        let prefs = migrate_preferences_toml(raw).unwrap();
        assert_eq!(prefs.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(prefs.palette, "nord");
        assert!(prefs.macos_hide_dock_when_closed);

        // v1 -> v2 migration enables lightweight Dock-hide mode once, while v2 preserves explicit false.
        let v1_raw = r#"
schema_version = 1
macos_hide_dock_when_closed = false
"#;
        let v1_migrated = migrate_preferences_toml(v1_raw).unwrap();
        assert_eq!(v1_migrated.schema_version, 2);
        assert!(v1_migrated.macos_hide_dock_when_closed);

        let v2_raw = r#"
schema_version = 2
macos_hide_dock_when_closed = false
"#;
        let v2_kept = migrate_preferences_toml(v2_raw).unwrap();
        assert_eq!(v2_kept.schema_version, 2);
        assert!(!v2_kept.macos_hide_dock_when_closed);
        assert_eq!(v2_kept.core_engine, CoreEngine::Concord);

        let explicit = migrate_preferences_toml(r#"core_engine = "mihomo""#).unwrap();
        assert_eq!(explicit.core_engine, CoreEngine::Mihomo);

        let meow_raw = r#"
schema_version = 2
core_engine = "meow"
"#;
        let meow_prefs = migrate_preferences_toml(meow_raw).unwrap();
        assert_eq!(meow_prefs.core_engine, CoreEngine::Meow);

        let clash_rs_raw = r#"
schema_version = 2
core_engine = "clash_rs"
"#;
        let clash_rs_prefs = migrate_preferences_toml(clash_rs_raw).unwrap();
        assert_eq!(clash_rs_prefs.core_engine, CoreEngine::ClashRs);

        let profiles_raw = r#"
schema_version = 1
active_profile_id = "p1"
"#;
        let profiles = migrate_profiles_toml(profiles_raw).unwrap();
        assert_eq!(profiles.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(profiles.active_profile_id.as_deref(), Some("p1"));
    }
}

/// Tailscale mesh networking preferences (default off; zero memory/runtime cost until enabled).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TailscalePreferences {
    pub enable: bool,
    pub hostname: String,
    pub auth_key: String,
    pub control_url: String,
    pub ephemeral: bool,
    pub accept_routes: bool,
    pub exit_node: String,
    pub exit_node_allow_lan_access: bool,
    /// Outbound proxy or group that carries Tailscale TCP (control + DERP) on restricted networks.
    pub dialer_proxy: String,
    /// Local TCP ports exposed to tailnet peers (inbound). Never includes 1 (PeerAPI).
    pub inbound_tcp: Vec<u16>,
    /// Local UDP ports exposed to tailnet peers (inbound).
    pub inbound_udp: Vec<u16>,
}

impl Default for TailscalePreferences {
    fn default() -> Self {
        Self {
            enable: false,
            hostname: String::new(),
            auth_key: String::new(),
            control_url: String::new(),
            ephemeral: false,
            accept_routes: false,
            exit_node: String::new(),
            exit_node_allow_lan_access: false,
            dialer_proxy: String::new(),
            inbound_tcp: Vec::new(),
            inbound_udp: Vec::new(),
        }
    }
}

impl TailscalePreferences {
    pub fn validate(&self) -> Result<(), String> {
        if self.control_url.trim().is_empty() == false {
            let url = self.control_url.trim();
            let rest = url
                .strip_prefix("https://")
                .or_else(|| url.strip_prefix("http://"))
                .ok_or_else(|| "控制服务器 URL 需以 http:// 或 https:// 开头".to_owned())?;
            if rest.is_empty() || rest.starts_with('/') || rest.contains(' ') {
                return Err("控制服务器 URL 格式无效".into());
            }
        }
        if self.dialer_proxy.trim().eq_ignore_ascii_case("TAILSCALE") {
            return Err("拨号代理不能设为 TAILSCALE 自身（会循环）".into());
        }
        for &p in self.inbound_tcp.iter().chain(self.inbound_udp.iter()) {
            if p == 0 {
                return Err("入站端口号必须在 1-65535 之间".into());
            }
        }
        if self.inbound_tcp.contains(&1) {
            return Err("TCP 端口 1 是节点内置 PeerAPI 保留端口，不可用作入站".into());
        }
        Ok(())
    }
}

/// Live Tailscale node status (normalized from Concord's `mesh.status` RPC).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TailscaleStatus {
    /// `starting` | `needsLogin` | `needsApproval` | `running` | `stopped` | `failed`
    pub state: String,
    /// `idle` | `fetching` | `ready` | `failed`
    pub login_state: String,
    pub login_url: Option<String>,
    pub login_error: Option<String>,
    pub error: String,
    pub tailnet_name: String,
    pub own_ip: String,
    pub own_name: String,
    pub own_hostname: String,
    pub exit_node: String,
    pub peers: Vec<TailscalePeer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TailscalePeer {
    pub id: String,
    pub name: String,
    pub dns_name: String,
    pub addrs: Vec<String>,
    pub os: String,
    pub online: bool,
    pub exit_option: bool,
    pub last_seen: i64,
    pub routes: Vec<String>,
    pub rx: u64,
    pub tx: u64,
}

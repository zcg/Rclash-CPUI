mod flclash;

pub use flclash::detect_flclash_dir;

use crate::storage::{copy_file_secure, override_ext, unique_id, unix_timestamp_str, ProfileStore};
use rclash_core::config::{
    migrate_profiles_toml, AppPaths, Preferences, ProfileIndex, DEFAULT_MIXED_PORT,
};
use rclash_core::models::{LogLevel, Override, OverrideKind, ProfileKind, SubscriptionUserinfo};
use rclash_core::CoreError;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportedCoreSettings {
    pub mixed_port: Option<u16>,
    pub allow_lan: Option<bool>,
    pub ipv6: Option<bool>,
    pub log_level: Option<LogLevel>,
    pub enable_tun_mode: Option<bool>,
    pub enable_system_proxy: Option<bool>,
}

impl ImportedCoreSettings {
    pub fn apply_to(&self, prefs: &mut Preferences, had_profiles: bool) {
        // Only seed the port during initial setup. Other apps may depend on it afterwards.
        if !had_profiles
            && !prefs.managed_mode_enabled
            && prefs.managed_mixed_port == DEFAULT_MIXED_PORT
        {
            if let Some(port) = self.mixed_port.filter(|&port| port != 0) {
                prefs.managed_mixed_port = port;
            }
        }
        if let Some(lan) = self.allow_lan {
            prefs.managed_allow_lan = lan;
        }
        if let Some(ipv6) = self.ipv6 {
            prefs.managed_ipv6 = ipv6;
        }
        if let Some(level) = self.log_level {
            prefs.managed_log_level = level;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedImportItem {
    pub feature: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub source_dir: PathBuf,
    pub imported_profiles: Vec<String>,
    pub imported_overrides: Vec<String>,
    pub imported_geodb: Vec<String>,
    pub active_profile_id: Option<String>,
    pub imported_settings: ImportedCoreSettings,
    pub skipped_items: Vec<SkippedImportItem>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
struct SourceProfiles {
    current: Option<String>,
    chain: Option<Vec<String>>,
    #[serde(default)]
    items: Vec<SourceItem>,
}

#[derive(Debug, Deserialize, Default)]
struct SourceItem {
    uid: Option<String>,
    #[serde(rename = "type")]
    item_type: Option<String>,
    name: Option<String>,
    file: Option<String>,
    url: Option<String>,
    extra: Option<SourceExtra>,
    option: Option<SourceOptions>,
}

#[derive(Debug, Deserialize, Default)]
struct SourceExtra {
    upload: Option<u64>,
    download: Option<u64>,
    total: Option<u64>,
    expire: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
struct SourceOptions {
    update_interval: Option<u64>,
    user_agent: Option<String>,
    merge: Option<String>,
    script: Option<String>,
    rules: Option<String>,
    proxies: Option<String>,
    groups: Option<String>,
}

/// Standard locations for Clash Verge Rev and the original Clash Verge.
pub fn default_clash_verge_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for name in ["io.github.clash-verge-rev.clash-verge-rev", "clash-verge"] {
        for base in [dirs::data_dir(), dirs::config_dir()].into_iter().flatten() {
            let path = base.join(name);
            if !dirs.contains(&path) {
                dirs.push(path);
            }
        }
    }
    if let Some(home) = dirs::home_dir() {
        let legacy = home.join(".config/clash-verge");
        if !dirs.contains(&legacy) {
            dirs.push(legacy);
        }
    }
    dirs
}

/// Read-only one-click importer from Clash Verge Rev into Rclash's independent data directory.
pub struct ClashVergeImporter;

impl ClashVergeImporter {
    pub fn detect_source_dir() -> Option<PathBuf> {
        default_clash_verge_dirs()
            .into_iter()
            .find(|d| d.join("profiles.yaml").is_file())
    }

    pub fn import_from_dir(
        source_dir: &Path,
        target_paths: &AppPaths,
    ) -> Result<ImportReport, CoreError> {
        let source = read_verge_profiles(source_dir)?;
        import_source(source_dir, target_paths, source, true).map(|(report, _)| report)
    }
}

fn read_verge_profiles(dir: &Path) -> Result<SourceProfiles, CoreError> {
    let raw = fs::read_to_string(dir.join("profiles.yaml"))?;
    serde_yaml_ng::from_str(&raw)
        .map_err(|e| CoreError::Import(format!("failed to parse profiles.yaml: {e}")))
}

pub fn import_profiles(
    dir: &Path,
    target: &AppPaths,
) -> Result<(ImportReport, ProfileIndex), CoreError> {
    let verge = dir.join("profiles.yaml").is_file();
    let source = if verge {
        read_verge_profiles(dir)?
    } else {
        flclash::read_profiles(dir)?
    };
    import_source(dir, target, source, verge)
}

fn import_source(
    source_dir: &Path,
    target_paths: &AppPaths,
    source: SourceProfiles,
    verge: bool,
) -> Result<(ImportReport, ProfileIndex), CoreError> {
    let store = ProfileStore::new(target_paths.clone());
    store.ensure_layout()?;
    let mut index = match fs::read_to_string(target_paths.profiles_file()) {
        Ok(raw) => migrate_profiles_toml(&raw)?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Default::default(),
        Err(err) => return Err(err.into()),
    };
    let first_import = index.profiles.is_empty();
    let mut report = ImportReport {
        source_dir: source_dir.to_path_buf(),
        imported_profiles: Vec::new(),
        imported_overrides: Vec::new(),
        imported_geodb: Vec::new(),
        active_profile_id: None,
        imported_settings: ImportedCoreSettings::default(),
        skipped_items: Vec::new(),
        warnings: Vec::new(),
    };

    let profile_path = |file: &str| {
        resolve_safe_child(source_dir, &format!("profiles/{file}"))
            .or_else(|| resolve_safe_child(source_dir, file))
    };
    let item_by_uid: HashMap<String, &SourceItem> = source
        .items
        .iter()
        .filter_map(|it| it.uid.as_ref().map(|u| (u.clone(), it)))
        .collect();
    let mut imported_override_by_uid: HashMap<String, Override> = HashMap::new();
    // Resolve the profiles before writing any overrides, settings or GeoDB files.
    let mut pending = Vec::new();
    for item in &source.items {
        let remote = match item.item_type.as_deref() {
            Some("remote") => item
                .url
                .as_deref()
                .is_some_and(|url| !url.trim().is_empty()),
            Some("local") => false,
            Some("unsupported") => {
                let name = item.name.as_deref().unwrap_or_default();
                report
                    .warnings
                    .push(format!("FlClash custom/encrypted profile: {name}"));
                continue;
            }
            _ => continue,
        };
        let uid = item.uid.as_deref().unwrap_or("profile");
        let name = item.name.as_deref().unwrap_or(uid);
        let file = item.file.clone().unwrap_or_else(|| format!("{uid}.yaml"));
        let Some(path) = profile_path(&file) else {
            report
                .warnings
                .push(format!("missing profile file for {name}: {file}"));
            continue;
        };
        let yaml = fs::read_to_string(path)?;
        if yaml.trim().is_empty() {
            report.warnings.push(format!("empty profile: {name}"));
            continue;
        }
        if serde_yaml_ng::from_str::<serde_yaml_ng::Mapping>(&yaml).is_err() {
            report.warnings.push(format!("invalid YAML: {name}"));
            continue;
        }
        let duplicate = index.profiles.iter().any(|profile| match &profile.kind {
            ProfileKind::Subscription { url, .. } => {
                remote && !url.is_empty() && item.url.as_ref() == Some(url) && profile.name == name
            }
            ProfileKind::Local { .. } => {
                !remote
                    && profile.name == name
                    && store
                        .read_profile_yaml(profile)
                        .is_ok_and(|text| text == yaml)
            }
        });
        if duplicate {
            report.warnings.push(format!("already imported: {name}"));
            continue;
        }
        pending.push((item, name.to_owned(), remote, yaml));
    }
    if pending.is_empty() {
        if report.warnings.is_empty() {
            return Err(CoreError::Import(
                "No local or remote profiles found".into(),
            ));
        }
        report.active_profile_id = index.active_profile_id.clone();
        return Ok((report, index));
    }

    // 1. Import override items (merge / script / rules / proxies / groups)
    for item in &source.items {
        let kind_str = item.item_type.as_deref().unwrap_or("");
        let kind = match kind_str {
            "merge" | "rules" | "proxies" | "groups" => OverrideKind::YamlMerge,
            "script" => OverrideKind::JsScript,
            _ => continue,
        };
        let Some(uid) = item.uid.as_deref() else {
            continue;
        };
        let name = item
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(uid);
        let Some(path) = item.file.as_deref().and_then(profile_path) else {
            report
                .warnings
                .push(format!("missing override file: {name}"));
            continue;
        };
        let mut content = fs::read_to_string(path)?;
        if matches!(kind_str, "rules" | "proxies" | "groups") {
            content = convert_chain_list_to_merge(kind_str, &content)?;
        }
        let ov = create_imported_override(&store, uid, name, kind, &content)?;
        report.imported_overrides.push(ov.name.clone());
        imported_override_by_uid.insert(uid.to_owned(), ov);
    }

    // On later imports scope the incoming chain to new profiles only.
    let mut chain = Vec::new();
    for uid in ["Merge", "Script"]
        .into_iter()
        .chain(source.chain.iter().flatten().map(String::as_str))
    {
        if let Some(ov) = imported_override_by_uid.get(uid) {
            if !index
                .global_overrides
                .iter()
                .chain(&chain)
                .any(|o| o.id == ov.id)
            {
                chain.push(ov.clone());
            }
        }
    }
    if first_import {
        index.global_overrides.append(&mut chain);
    }

    // 2. Import remote & local profiles
    for (item, name, remote, yaml_content) in pending {
        let mut profile_overrides = chain.clone();
        if let Some(opt) = &item.option {
            for ov_uid in [
                &opt.merge,
                &opt.script,
                &opt.rules,
                &opt.proxies,
                &opt.groups,
            ]
            .into_iter()
            .flatten()
            {
                if let Some(ov) = imported_override_by_uid.get(ov_uid) {
                    profile_overrides.push(ov.clone());
                } else if let Some(ov_item) = item_by_uid.get(ov_uid) {
                    report.warnings.push(format!(
                        "referenced override {} for profile {} was not imported",
                        ov_item.name.as_deref().unwrap_or(ov_uid),
                        name
                    ));
                }
            }
        }

        let prof = if remote {
            let userinfo = item.extra.as_ref().map(|ex| SubscriptionUserinfo {
                upload: ex.upload.unwrap_or(0),
                download: ex.download.unwrap_or(0),
                total: ex.total.unwrap_or(0),
                expire: ex.expire,
            });
            store.stage_subscription_profile(
                &mut index,
                name.clone(),
                item.url.clone().unwrap_or_default(),
                &yaml_content,
                userinfo,
                item.option.as_ref().and_then(|o| o.update_interval),
                item.option.as_ref().and_then(|o| o.user_agent.clone()),
            )?
        } else {
            store.stage_local_profile(&mut index, name.clone(), &yaml_content)?
        };

        if let ProfileKind::Subscription {
            schedule,
            update_interval_mins,
            ..
        } = &mut prof.kind
        {
            schedule.custom_minutes = *update_interval_mins;
        }
        prof.overrides = profile_overrides;
        if first_import && item.uid.is_some() && item.uid == source.current {
            index.active_profile_id = Some(prof.id.clone());
        }
        report.imported_profiles.push(name);
    }
    report.active_profile_id = index.active_profile_id.clone();

    if verge {
        read_verge_settings(source_dir, &mut report)?;
    } else {
        report.skipped_items.push(SkippedImportItem {
            feature: "FlClash UI / Scripts / Rules".into(),
            reason: "Only file and URL profiles are migrated".into(),
        });
    }

    // 4. Copy GeoDB files read-only into Rclash geodb_dir
    for geodb_name in ["Country.mmdb", "geoip.dat", "geosite.dat", "ASN.mmdb"] {
        if let Some(src) = resolve_safe_child(source_dir, geodb_name) {
            let dst = target_paths.geodb_dir().join(geodb_name);
            if dst.exists() {
                continue;
            }
            copy_file_secure(&src, &dst)?;
            report.imported_geodb.push(geodb_name.to_string());
        }
    }

    store.save_index(&index)?;
    Ok((report, index))
}

fn read_verge_settings(source_dir: &Path, report: &mut ImportReport) -> Result<(), CoreError> {
    let verge_yaml_path = source_dir.join("verge.yaml");
    if verge_yaml_path.is_file() {
        let raw = fs::read_to_string(&verge_yaml_path)?;
        if let Ok(doc) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&raw) {
            parse_verge_settings(&doc, report);
        }
    }
    let clash_yaml_path = source_dir.join("clash.yaml");
    let clash_settings_path = if clash_yaml_path.is_file() {
        Some(clash_yaml_path)
    } else {
        let config_yaml_path = source_dir.join("config.yaml");
        config_yaml_path.is_file().then_some(config_yaml_path)
    };
    if let Some(settings_path) = clash_settings_path {
        let raw = fs::read_to_string(&settings_path)?;
        if let Ok(doc) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&raw) {
            parse_clash_settings(&doc, &mut report.imported_settings);
        }
    }

    Ok(())
}

fn resolve_safe_child(base: &Path, rel: &str) -> Option<PathBuf> {
    if rel.contains("..") || Path::new(rel).is_absolute() {
        return None;
    }
    let candidate = base.join(rel);
    if candidate.is_file()
        && candidate
            .canonicalize()
            .ok()?
            .starts_with(base.canonicalize().ok()?)
    {
        Some(candidate)
    } else {
        None
    }
}

fn create_imported_override(
    store: &ProfileStore,
    uid: &str,
    name: &str,
    kind: OverrideKind,
    content: &str,
) -> Result<Override, CoreError> {
    let ext = override_ext(kind);
    let dir = store.paths().overrides_dir();
    let id = unique_id("verge", uid, |candidate| {
        let file = dir.join(format!("{candidate}.{ext}"));
        file.exists() && !fs::read_to_string(file).is_ok_and(|text| text == content)
    });
    let file_name = format!("{id}.{ext}");
    let dst = dir.join(&file_name);
    if !dst.exists() {
        rclash_core::config::write_atomic_secure(&dst, content.as_bytes())?;
    }
    Ok(Override {
        id,
        name: if name.trim().is_empty() {
            format!("imported_{}", unix_timestamp_str())
        } else {
            name.to_string()
        },
        kind,
        file_name,
        enabled: true,
    })
}

fn convert_chain_list_to_merge(kind: &str, raw_yaml: &str) -> Result<String, CoreError> {
    let doc: serde_yaml_ng::Value = serde_yaml_ng::from_str(raw_yaml)
        .map_err(|e| CoreError::Import(format!("invalid {kind} chain YAML: {e}")))?;
    let target = match kind {
        "rules" => "rules",
        "proxies" => "proxies",
        "groups" => "proxy-groups",
        _ => kind,
    };
    let mut out_map = serde_yaml_ng::Mapping::new();
    if let Some(map) = doc.as_mapping() {
        for op in ["prepend", "append", "delete"] {
            if let Some(val) = map.get(serde_yaml_ng::Value::String(op.to_string())) {
                out_map.insert(
                    serde_yaml_ng::Value::String(format!("{op}-{target}")),
                    val.clone(),
                );
            }
        }
    }
    serde_yaml_ng::to_string(&serde_yaml_ng::Value::Mapping(out_map))
        .map_err(|e| CoreError::Serialization(e.to_string()))
}

fn parse_verge_settings(doc: &serde_yaml_ng::Value, report: &mut ImportReport) {
    let Some(map) = doc.as_mapping() else {
        return;
    };
    let get_bool = |k: &str| {
        map.get(serde_yaml_ng::Value::String(k.to_string()))
            .and_then(|v| v.as_bool())
    };
    let has_non_empty = |k: &str| {
        map.get(serde_yaml_ng::Value::String(k.to_string()))
            .is_some_and(|v| match v {
                serde_yaml_ng::Value::String(s) => !s.trim().is_empty(),
                serde_yaml_ng::Value::Sequence(seq) => !seq.is_empty(),
                serde_yaml_ng::Value::Bool(b) => *b,
                serde_yaml_ng::Value::Mapping(m) => !m.is_empty(),
                _ => false,
            })
    };

    report.imported_settings.enable_tun_mode = get_bool("enable_tun_mode");
    report.imported_settings.enable_system_proxy = get_bool("enable_system_proxy");

    if has_non_empty("webdav_url") || has_non_empty("webdav_username") {
        report.skipped_items.push(SkippedImportItem {
            feature: "WebDAV Sync".into(),
            reason: "WebDAV cloud sync is out of scope for Rclash v1.0".into(),
        });
    }
    if has_non_empty("hotkeys") || get_bool("enable_global_hotkey") == Some(true) {
        report.skipped_items.push(SkippedImportItem {
            feature: "Global OS Hotkeys".into(),
            reason: "Global OS hotkeys are excluded in Rclash v1.0; use in-app shortcuts".into(),
        });
    }
    if let Some(theme_val) = map.get(serde_yaml_ng::Value::String("theme_setting".into())) {
        if let Some(theme_map) = theme_val.as_mapping() {
            if theme_map
                .get(serde_yaml_ng::Value::String("css_injection".into()))
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty())
            {
                report.skipped_items.push(SkippedImportItem {
                    feature: "Verge CSS Injection".into(),
                    reason: "Rclash-CPUI uses native CPUI themes instead of WebView CSS".into(),
                });
            }
        }
    }
}

fn parse_clash_settings(doc: &serde_yaml_ng::Value, settings: &mut ImportedCoreSettings) {
    let Some(map) = doc.as_mapping() else {
        return;
    };
    if let Some(p) = map
        .get(serde_yaml_ng::Value::String("mixed-port".into()))
        .and_then(|v| v.as_u64())
    {
        settings.mixed_port = u16::try_from(p).ok();
    }
    if let Some(b) = map
        .get(serde_yaml_ng::Value::String("allow-lan".into()))
        .and_then(|v| v.as_bool())
    {
        settings.allow_lan = Some(b);
    }
    if let Some(b) = map
        .get(serde_yaml_ng::Value::String("ipv6".into()))
        .and_then(|v| v.as_bool())
    {
        settings.ipv6 = Some(b);
    }
    if let Some(lvl) = map
        .get(serde_yaml_ng::Value::String("log-level".into()))
        .and_then(|v| v.as_str())
    {
        settings.log_level = match lvl.trim().to_ascii_lowercase().as_str() {
            "silent" => Some(LogLevel::Silent),
            "error" => Some(LogLevel::Error),
            "warning" | "warn" => Some(LogLevel::Warning),
            "info" => Some(LogLevel::Info),
            "debug" => Some(LogLevel::Debug),
            _ => None,
        };
    }
}

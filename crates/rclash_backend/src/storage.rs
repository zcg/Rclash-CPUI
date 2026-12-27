use rclash_core::config::{
    ensure_secure_dir, write_atomic_secure, write_new_secure, AppPaths, ProfileIndex,
};
use rclash_core::models::{Override, OverrideKind, Profile, ProfileKind, SubscriptionUserinfo};
use rclash_core::CoreError;
use std::fs;
use std::path::{Path, PathBuf};

/// Manages Rclash's independent Stage 4 profile, override, and runtime config storage.
#[derive(Debug, Clone)]
pub struct ProfileStore {
    paths: AppPaths,
}

impl ProfileStore {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths }
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn ensure_layout(&self) -> Result<(), CoreError> {
        ensure_secure_dir(&self.paths.config_dir)?;
        ensure_secure_dir(&self.paths.data_dir)?;
        ensure_secure_dir(&self.paths.profiles_dir())?;
        ensure_secure_dir(&self.paths.overrides_dir())?;
        ensure_secure_dir(&self.paths.runtime_dir())?;
        ensure_secure_dir(&self.paths.geodb_dir())?;
        Ok(())
    }

    pub fn load_index(&self) -> ProfileIndex {
        ProfileIndex::load_or_default(&self.paths.profiles_file())
    }

    /// Only a missing file starts an empty library. A damaged index must not
    /// silently turn the next edit into a replacement of all profiles.
    pub fn try_load_index(&self) -> Result<ProfileIndex, CoreError> {
        let raw = match fs::read_to_string(self.paths.profiles_file()) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.ensure_layout()?;
                let index = ProfileIndex::default();
                self.remove_orphan_profile_files(&index)?;
                self.remove_orphan_override_files(&index)?;
                return Ok(index);
            }
            Err(e) => return Err(e.into()),
        };
        let index = rclash_core::config::migrate_profiles_toml(&raw)
            .map_err(|_| CoreError::Validation("Invalid profiles.toml".into()))?;
        self.ensure_layout()?;
        let mut ids = std::collections::HashSet::new();
        for profile in &index.profiles {
            if profile.id.is_empty()
                || !ids.insert(&profile.id)
                || self.profile_file_path(profile).parent()
                    != Some(self.paths.profiles_dir().as_path())
            {
                return Err(CoreError::Validation(
                    "Invalid profile identifier or file".into(),
                ));
            }
            let path = self.profile_file_path(profile);
            let metadata = fs::symlink_metadata(&path).map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    CoreError::Validation(format!("Missing profile file for {}", profile.id))
                } else {
                    error.into()
                }
            })?;
            if !metadata.is_file() {
                return Err(CoreError::Validation(format!(
                    "Invalid profile file for {}",
                    profile.id
                )));
            }
        }
        if let Some(active_id) = index.active_profile_id.as_deref() {
            if !index.profiles.iter().any(|profile| profile.id == active_id) {
                return Err(CoreError::Validation(
                    "Active profile does not exist".into(),
                ));
            }
        }
        let mut override_files = std::collections::HashSet::new();
        for ov in index
            .global_overrides
            .iter()
            .chain(index.profiles.iter().flat_map(|p| &p.overrides))
        {
            let path = self.override_file_path(ov);
            if ov.file_name.is_empty()
                || !override_files.insert(ov.file_name.to_ascii_lowercase())
                || path.parent() != Some(self.paths.overrides_dir().as_path())
            {
                return Err(CoreError::Validation("Invalid override file".into()));
            }
            let metadata = fs::symlink_metadata(&path).map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    CoreError::Validation(format!("Missing override file for {}", ov.id))
                } else {
                    error.into()
                }
            })?;
            if !metadata.is_file() {
                return Err(CoreError::Validation(format!(
                    "Invalid override file for {}",
                    ov.id
                )));
            }
        }
        self.remove_orphan_profile_files(&index)?;
        self.remove_orphan_override_files(&index)?;
        Ok(index)
    }

    pub fn import_yaml(
        &self,
        index: &mut ProfileIndex,
        name: &str,
        yaml: &str,
    ) -> Result<Profile, CoreError> {
        crate::override_pipeline::parse_profile(yaml)?;
        self.create_local_profile(index, name.trim(), yaml)
    }

    pub fn save_index(&self, index: &ProfileIndex) -> Result<(), CoreError> {
        self.ensure_layout()?;
        index.save_atomic(&self.paths.profiles_file())
    }

    fn remove_orphan_profile_files(&self, index: &ProfileIndex) -> Result<(), CoreError> {
        let retained = index
            .profiles
            .iter()
            .map(|profile| {
                self.profile_file_path(profile)
                    .file_name()
                    .unwrap()
                    .to_owned()
            })
            .collect::<std::collections::HashSet<_>>();
        for entry in fs::read_dir(self.paths.profiles_dir())? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.ends_with(".yaml")
                || !(name.starts_with("prof_") || name.starts_with("sub_"))
                || retained.contains(&entry.file_name())
            {
                continue;
            }
            let metadata = fs::symlink_metadata(entry.path())?;
            if metadata.is_file() {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    fn remove_orphan_override_files(&self, index: &ProfileIndex) -> Result<(), CoreError> {
        let retained = index
            .global_overrides
            .iter()
            .chain(index.profiles.iter().flat_map(|profile| &profile.overrides))
            .map(|override_item| override_item.file_name.to_ascii_lowercase())
            .collect::<std::collections::HashSet<_>>();
        let prefixes = index
            .profiles
            .iter()
            .map(|profile| format!("{}_", profile.id.to_ascii_lowercase()))
            .chain(std::iter::once("global_".to_owned()))
            .collect::<Vec<_>>();
        for entry in fs::read_dir(self.paths.overrides_dir())? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !matches!(
                Path::new(&name).extension().and_then(|ext| ext.to_str()),
                Some("yaml" | "js")
            ) || !prefixes.iter().any(|prefix| name.starts_with(prefix))
                || retained.contains(&name)
            {
                continue;
            }
            let metadata = fs::symlink_metadata(entry.path())?;
            if metadata.is_file() {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    pub fn profile_file_path(&self, profile: &Profile) -> PathBuf {
        match &profile.kind {
            ProfileKind::Local { file_name } => self.paths.profiles_dir().join(file_name),
            ProfileKind::Subscription { .. } => self
                .paths
                .profiles_dir()
                .join(format!("{}.yaml", profile.id)),
        }
    }

    pub fn override_file_path(&self, ov: &Override) -> PathBuf {
        self.paths.overrides_dir().join(&ov.file_name)
    }

    /// Called only after the updated index has been committed. Imports may share files.
    pub fn remove_profile_files(
        &self,
        removed: &Profile,
        remaining: &ProfileIndex,
    ) -> Result<(), CoreError> {
        let yaml = self.profile_file_path(removed);
        if !remaining.profiles.iter().any(|p| {
            self.profile_file_path(p)
                .as_os_str()
                .eq_ignore_ascii_case(yaml.as_os_str())
        }) {
            remove_managed_file(&self.paths.profiles_dir(), &yaml)?;
        }
        let mut retained = remaining
            .global_overrides
            .iter()
            .chain(remaining.profiles.iter().flat_map(|p| &p.overrides))
            .map(|ov| ov.file_name.to_ascii_lowercase())
            .collect::<std::collections::HashSet<_>>();
        for ov in &removed.overrides {
            if retained.insert(ov.file_name.to_ascii_lowercase()) {
                remove_managed_file(&self.paths.overrides_dir(), &self.override_file_path(ov))?;
            }
        }
        Ok(())
    }

    fn next_profile_id(&self, index: &ProfileIndex, prefix: &str, name: &str) -> String {
        let dir = self.paths.profiles_dir();
        unique_id(prefix, name, |id| {
            index.profiles.iter().any(|p| p.id == id)
                || fs::symlink_metadata(dir.join(format!("{id}.yaml"))).is_ok()
        })
    }

    // The caller serializes changes. Each file is atomic, but this pair cannot
    // recover automatically from a process crash between the two writes.
    pub(crate) fn save_index_or_restore_yaml(
        &self,
        index: &ProfileIndex,
        path: &Path,
        previous: Option<&[u8]>,
    ) -> Result<(), CoreError> {
        if let Err(save) = self.save_index(index) {
            let restored = match previous {
                Some(bytes) => write_atomic_secure(path, bytes),
                None => remove_managed_file(&self.paths.profiles_dir(), path),
            };
            if let Err(restore) = restored {
                return Err(CoreError::Io(std::io::Error::other(format!(
                    "Failed to save profile index ({save}) and restore profile YAML ({restore})"
                ))));
            }
            return Err(save);
        }
        Ok(())
    }

    pub fn create_local_profile(
        &self,
        index: &mut ProfileIndex,
        name: impl Into<String>,
        yaml_content: &str,
    ) -> Result<Profile, CoreError> {
        let mut staged = index.clone();
        let profile = self
            .stage_local_profile(&mut staged, name.into(), yaml_content)?
            .clone();
        self.save_index_or_restore_yaml(&staged, &self.profile_file_path(&profile), None)?;
        *index = staged;
        Ok(profile)
    }

    // Batch imports publish the index once, after attaching overrides and selecting a profile.
    pub(crate) fn stage_local_profile<'a>(
        &self,
        index: &'a mut ProfileIndex,
        name: String,
        yaml_content: &str,
    ) -> Result<&'a mut Profile, CoreError> {
        self.ensure_layout()?;
        let id = self.next_profile_id(index, "prof", &name);
        let file_name = format!("{id}.yaml");
        let path = self.paths.profiles_dir().join(&file_name);
        write_new_secure(&path, yaml_content.as_bytes())?;
        let profile = Profile {
            id: id.clone(),
            name,
            kind: ProfileKind::Local { file_name },
            updated_at: Some(unix_timestamp_str()),
            overrides: Vec::new(),
            proxy_chains: Default::default(),
        };
        if index.active_profile_id.is_none() {
            index.active_profile_id = Some(id);
        }
        index.profiles.push(profile);
        Ok(index.profiles.last_mut().unwrap())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_subscription_profile(
        &self,
        index: &mut ProfileIndex,
        name: impl Into<String>,
        url: impl Into<String>,
        yaml_content: &str,
        userinfo: Option<SubscriptionUserinfo>,
        update_interval_mins: Option<u64>,
        user_agent: Option<String>,
    ) -> Result<Profile, CoreError> {
        let mut staged = index.clone();
        let profile = self
            .stage_subscription_profile(
                &mut staged,
                name.into(),
                url.into(),
                yaml_content,
                userinfo,
                update_interval_mins,
                user_agent,
            )?
            .clone();
        self.save_index_or_restore_yaml(&staged, &self.profile_file_path(&profile), None)?;
        *index = staged;
        Ok(profile)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn stage_subscription_profile<'a>(
        &self,
        index: &'a mut ProfileIndex,
        name: String,
        url: String,
        yaml_content: &str,
        userinfo: Option<SubscriptionUserinfo>,
        update_interval_mins: Option<u64>,
        user_agent: Option<String>,
    ) -> Result<&'a mut Profile, CoreError> {
        self.ensure_layout()?;
        let id = self.next_profile_id(index, "sub", &name);
        let path = self.paths.profiles_dir().join(format!("{id}.yaml"));
        write_new_secure(&path, yaml_content.as_bytes())?;
        let profile = Profile {
            id: id.clone(),
            name,
            kind: ProfileKind::Subscription {
                schedule: Default::default(),
                url,
                update_interval_mins,
                user_agent,
                userinfo,
            },
            updated_at: Some(unix_timestamp_str()),
            overrides: Vec::new(),
            proxy_chains: Default::default(),
        };
        if index.active_profile_id.is_none() {
            index.active_profile_id = Some(id);
        }
        index.profiles.push(profile);
        Ok(index.profiles.last_mut().unwrap())
    }

    pub fn add_global_override(
        &self,
        index: &mut ProfileIndex,
        name: impl Into<String>,
        kind: OverrideKind,
        source: &str,
    ) -> Result<Override, CoreError> {
        self.ensure_layout()?;
        let name = name.into();
        let id = unique_id("ov", &name, |cand| {
            index.global_overrides.iter().any(|o| o.id == cand)
        });
        let ext = override_ext(kind);
        let file_name = format!("global_{id}.{ext}");
        write_atomic_secure(
            &self.paths.overrides_dir().join(&file_name),
            source.as_bytes(),
        )?;
        let ov = Override {
            id,
            name,
            kind,
            file_name,
            enabled: true,
        };
        index.global_overrides.push(ov.clone());
        self.save_index(index)?;
        Ok(ov)
    }

    pub fn add_profile_override(
        &self,
        index: &mut ProfileIndex,
        profile_id: &str,
        name: impl Into<String>,
        kind: OverrideKind,
        source: &str,
    ) -> Result<Override, CoreError> {
        self.ensure_layout()?;
        let name = name.into();
        let prof = index
            .profiles
            .iter_mut()
            .find(|p| p.id == profile_id)
            .ok_or_else(|| CoreError::NotFound(format!("profile {profile_id}")))?;
        let id = unique_id("ov", &name, |cand| {
            prof.overrides.iter().any(|o| o.id == cand)
        });
        let ext = override_ext(kind);
        let file_name = format!("{profile_id}_{id}.{ext}");
        write_atomic_secure(
            &self.paths.overrides_dir().join(&file_name),
            source.as_bytes(),
        )?;
        let ov = Override {
            id,
            name,
            kind,
            file_name,
            enabled: true,
        };
        prof.overrides.push(ov.clone());
        self.save_index(index)?;
        Ok(ov)
    }

    pub fn read_profile_yaml(&self, profile: &Profile) -> Result<String, CoreError> {
        let path = self.profile_file_path(profile);
        fs::read_to_string(path).map_err(CoreError::Io)
    }

    pub fn write_profile_yaml(&self, profile: &Profile, content: &str) -> Result<(), CoreError> {
        let path = self.profile_file_path(profile);
        write_atomic_secure(&path, content.as_bytes())
    }

    pub fn read_override_source(&self, ov: &Override) -> Result<String, CoreError> {
        let path = self.override_file_path(ov);
        fs::read_to_string(path).map_err(CoreError::Io)
    }

    pub fn write_override_source(&self, ov: &Override, content: &str) -> Result<(), CoreError> {
        let path = self.override_file_path(ov);
        write_atomic_secure(&path, content.as_bytes())
    }

    /// Called only after the updated index has been committed. Imports may share files.
    pub fn remove_override_file(
        &self,
        ov: &Override,
        remaining: &ProfileIndex,
    ) -> Result<(), CoreError> {
        let target = ov.file_name.to_ascii_lowercase();
        let still_used = remaining
            .global_overrides
            .iter()
            .chain(remaining.profiles.iter().flat_map(|p| &p.overrides))
            .any(|other| other.file_name.eq_ignore_ascii_case(&target));
        if !still_used {
            remove_managed_file(&self.paths.overrides_dir(), &self.override_file_path(ov))?;
        }
        Ok(())
    }

    pub fn read_runtime_config(&self) -> Option<String> {
        fs::read_to_string(self.paths.runtime_config_file()).ok()
    }

    pub fn read_last_good_config(&self) -> Option<String> {
        fs::read_to_string(self.paths.last_good_config_file()).ok()
    }
}

fn remove_managed_file(dir: &Path, path: &Path) -> Result<(), CoreError> {
    // Never follow a directory link or a path outside the managed directory.
    if path.parent() != Some(dir) || !fs::symlink_metadata(dir)?.is_dir() {
        return Err(CoreError::Validation("Invalid managed file path".into()));
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

pub fn override_ext(kind: OverrideKind) -> &'static str {
    match kind {
        OverrideKind::YamlMerge => "yaml",
        OverrideKind::JsScript => "js",
    }
}

pub fn sanitize_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(32));
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
        if out.len() >= 32 {
            break;
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "item".to_string()
    } else {
        trimmed
    }
}

pub fn unique_id(prefix: &str, name: &str, exists: impl Fn(&str) -> bool) -> String {
    let base = format!("{prefix}_{}", sanitize_slug(name));
    if !exists(&base) {
        return base;
    }
    let mut idx = 2usize;
    loop {
        let cand = format!("{base}_{idx}");
        if !exists(&cand) {
            return cand;
        }
        idx += 1;
    }
}

pub fn unix_timestamp_str() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    secs.to_string()
}

pub fn copy_file_secure(src: &Path, dst: &Path) -> Result<(), CoreError> {
    let bytes = fs::read(src)?;
    write_atomic_secure(dst, &bytes)
}

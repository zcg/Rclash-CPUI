//! Shared subscription and secret-reference operations. Network work is
//! independent of the UI and publication always uses the latest index.
use crate::{ProfileStore, SubscriptionFetchResult, SubscriptionFetcher};
use rclash_core::{
    config::{Preferences, ProfileIndex, SubscriptionProxyMode},
    models::{Profile, ProfileKind},
    CoreError,
};
use std::sync::Arc;

mod recovery;
pub mod schedule;
pub use recovery::{recover_subscription, RefreshTransaction};

pub fn open_library(store: &ProfileStore) -> Result<ProfileIndex, CoreError> {
    recover_subscription(store)?;
    store.try_load_index()
}

const REFERENCE: &str = "rclash-secret:";

/// Host-owned opaque vault for subscription URLs and controller secrets.
/// Insert allocates a fresh identifier. Implementations must not include
/// secret values in errors.
pub trait SubscriptionSecrets: Send + Sync {
    fn insert(&self, url: &str) -> Result<String, CoreError>;
    fn get(&self, key: &str) -> Result<String, CoreError>;
    fn remove(&self, key: &str) -> Result<(), CoreError>;
}

pub fn store_secret_reference(
    secrets: &dyn SubscriptionSecrets,
    value: &str,
) -> Result<String, CoreError> {
    secrets.insert(value).map(|key| format!("{REFERENCE}{key}"))
}

pub fn resolve_secret_reference(
    secrets: &dyn SubscriptionSecrets,
    value: &str,
) -> Result<String, CoreError> {
    match value.strip_prefix(REFERENCE) {
        Some(key) => secrets.get(key),
        None => Ok(value.to_owned()),
    }
}

pub fn remove_secret_reference(
    secrets: &dyn SubscriptionSecrets,
    reference: &str,
) -> Result<(), CoreError> {
    if let Some(key) = reference.strip_prefix(REFERENCE) {
        secrets.remove(key)?;
    }
    Ok(())
}

pub fn remove_subscription_secret(
    secrets: &dyn SubscriptionSecrets,
    removed: &Profile,
    remaining: &ProfileIndex,
) -> Result<(), CoreError> {
    if let ProfileKind::Subscription { url, .. } = &removed.kind {
        if url.starts_with(REFERENCE) {
            if !remaining.profiles.iter().any(
                |p| matches!(&p.kind, ProfileKind::Subscription { url: other, .. } if other == url),
            ) {
                remove_secret_reference(secrets, url)?;
            }
        }
    }
    Ok(())
}

#[derive(Clone)]
pub enum SubscriptionTask {
    Add(String),
    Refresh(String),
}

pub struct SubscriptionRequest {
    pub task: SubscriptionTask,
    source: String,
    user_agent: String,
    mode: SubscriptionProxyMode,
    proxy: Option<String>,
    original: Option<Profile>,
}

pub struct SubscriptionDownload {
    request: SubscriptionRequest,
    fetched: SubscriptionFetchResult,
    secrets: Option<Arc<dyn SubscriptionSecrets>>,
}

impl SubscriptionRequest {
    pub fn add(name: String, url: &str, prefs: &Preferences) -> Self {
        Self {
            task: SubscriptionTask::Add(name),
            source: url.trim().to_owned(),
            user_agent: prefs.subscription_user_agent.clone(),
            mode: prefs.subscription_proxy_mode,
            proxy: None,
            original: None,
        }
    }

    pub fn refresh(index: &ProfileIndex, id: String, prefs: &Preferences) -> Option<Self> {
        let profile = index.profiles.iter().find(|p| p.id == id)?;
        let ProfileKind::Subscription {
            url, user_agent, ..
        } = &profile.kind
        else {
            return None;
        };
        let mut request = Self::add(String::new(), url, prefs);
        request.original = Some(profile.clone());
        request.task = SubscriptionTask::Refresh(id);
        request.source.clone_from(url);
        if let Some(agent) = user_agent {
            request.user_agent.clone_from(agent);
        }
        Some(request)
    }

    pub fn with_proxy(mut self, proxy: Option<String>) -> Self {
        self.proxy = proxy;
        self
    }

    pub async fn download(
        self,
        secrets: Option<Arc<dyn SubscriptionSecrets>>,
    ) -> Result<SubscriptionDownload, CoreError> {
        if cfg!(any(target_os = "android", target_os = "ios")) && secrets.is_none() {
            return Err(CoreError::Unsupported(
                "Subscription storage is unavailable".into(),
            ));
        }
        let url = match &self.task {
            SubscriptionTask::Refresh(_) if self.source.starts_with(REFERENCE) => {
                resolve_secret_reference(
                    secrets.as_deref().ok_or_else(|| {
                        CoreError::Unsupported("Subscription storage is unavailable".into())
                    })?,
                    &self.source,
                )?
            }
            SubscriptionTask::Refresh(_) | SubscriptionTask::Add(_) => self.source.clone(),
        };
        let fetched = SubscriptionFetcher::new()
            .fetch(&url, &self.user_agent, self.mode, self.proxy.as_deref())
            .await?;
        Ok(SubscriptionDownload {
            request: self,
            fetched,
            secrets,
        })
    }
}

pub struct Candidate {
    pub(crate) original: ProfileIndex,
    pub index: ProfileIndex,
    pub yaml: String,
    pub id: String,
    pub changed: bool,
}

impl Candidate {
    pub fn publish(
        self,
        store: &ProfileStore,
        index: &mut ProfileIndex,
    ) -> Result<String, CoreError> {
        if self.original != *index || store.try_load_index()? != *index {
            return Err(CoreError::Validation("Subscription library changed".into()));
        }
        if self.changed {
            let profile = index
                .profiles
                .iter()
                .find(|profile| profile.id == self.id)
                .ok_or_else(|| CoreError::NotFound("Subscription".into()))?;
            if !profile.proxy_chains.is_empty()
                && crate::override_pipeline::has_script_overrides(index, profile)
            {
                return Err(CoreError::Unsupported(
                    "Refresh this proxy chain with the managed core running to validate script overrides".into(),
                ));
            }
            RefreshTransaction::begin(store, index, profile, false)?
                .commit(&self.index, &self.yaml)?;
        } else {
            store.save_index(&self.index)?;
        }
        *index = self.index;
        Ok(self.id)
    }
}

impl SubscriptionDownload {
    pub fn candidate(
        self,
        store: &ProfileStore,
        index: &ProfileIndex,
    ) -> Result<Candidate, CoreError> {
        let original = self
            .request
            .original
            .ok_or_else(|| CoreError::Validation("Expected a refresh".into()))?;
        if !index.profiles.contains(&original) {
            return Err(CoreError::Validation(
                "Subscription changed during download".into(),
            ));
        }
        self.fetched
            .stage_refresh(store, index, &original.id, &self.request.source)
    }

    pub fn publish(
        self,
        store: &ProfileStore,
        index: &mut ProfileIndex,
    ) -> Result<String, CoreError> {
        if matches!(self.request.task, SubscriptionTask::Refresh(_)) {
            return self.candidate(store, index)?.publish(store, index);
        }
        let SubscriptionRequest {
            task,
            source,
            user_agent,
            ..
        } = self.request;
        match task {
            SubscriptionTask::Refresh(id) => {
                self.fetched.refresh_profile(store, index, &id, &source)?;
                Ok(id)
            }
            SubscriptionTask::Add(name) => {
                let Some(secrets) = self.secrets else {
                    // Preserve the legacy desktop index format when no secret vault is available.
                    return Ok(self
                        .fetched
                        .create_profile(store, index, &name, &source, user_agent)?
                        .id);
                };
                let reference = store_secret_reference(secrets.as_ref(), &source)?;
                // An untrusted Content-Disposition may echo the subscription URL.
                let name = if name.trim().is_empty() {
                    "Subscription"
                } else {
                    &name
                };
                match self
                    .fetched
                    .create_profile(store, index, name, &reference, user_agent)
                {
                    Ok(profile) => Ok(profile.id),
                    Err(err) => {
                        remove_secret_reference(secrets.as_ref(), &reference)?;
                        Err(err)
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FetchRoute;
    use rclash_core::config::AppPaths;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Vault(Mutex<Option<String>>);
    impl SubscriptionSecrets for Vault {
        fn insert(&self, url: &str) -> Result<String, CoreError> {
            *self.0.lock().unwrap() = Some(url.to_owned());
            Ok("opaque".into())
        }
        fn get(&self, key: &str) -> Result<String, CoreError> {
            assert_eq!(key, "opaque");
            self.0
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| CoreError::NotFound("secret".into()))
        }
        fn remove(&self, key: &str) -> Result<(), CoreError> {
            assert_eq!(key, "opaque");
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    #[test]
    fn subscription_source_stays_out_of_index_and_is_released_on_failure_and_removal() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(AppPaths {
            config_dir: dir.path().join("cfg"),
            data_dir: dir.path().join("data"),
        });
        let vault = Arc::new(Vault::default());
        let url = "https://example.invalid/private-value";
        let mut index = ProfileIndex::default();
        let download = || SubscriptionDownload {
            request: SubscriptionRequest::add(String::new(), url, &Preferences::default()),
            secrets: Some(vault.clone()),
            fetched: SubscriptionFetchResult {
                yaml: "proxies: []".into(),
                userinfo: None,
                update_interval_mins: None,
                suggested_name: Some(url.into()),
                route: FetchRoute::Direct,
            },
        };
        let file = store.paths().profiles_file();
        std::fs::create_dir_all(&file).unwrap();
        assert!(download().publish(&store, &mut index).is_err());
        assert!(vault.get("opaque").is_err());
        std::fs::remove_dir(&file).unwrap();
        let id = download().publish(&store, &mut index).unwrap();
        assert!(!std::fs::read_to_string(&file)
            .unwrap()
            .contains("private-value"));
        assert_eq!(vault.get("opaque").unwrap(), url);
        let mut reopened = store.try_load_index().unwrap();
        let removed = reopened.remove_profile(&id).unwrap();
        store.save_index(&reopened).unwrap();
        remove_subscription_secret(vault.as_ref(), &removed, &reopened).unwrap();
        assert!(vault.get("opaque").is_err());
    }

    #[test]
    fn refresh_rejects_renamed_chain_member_and_keeps_saved_profile() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(AppPaths {
            config_dir: dir.path().join("cfg"),
            data_dir: dir.path().join("data"),
        });
        let mut index = ProfileIndex::default();
        let raw = "proxies: [{name: Exit, type: socks5}, {name: Hop, type: socks5}]";
        let source = "https://example.invalid/sub";
        let profile = store
            .create_subscription_profile(&mut index, "Test", source, raw, None, None, None)
            .unwrap();
        index.profiles[0]
            .proxy_chains
            .insert("Exit".into(), "Hop".into());
        store.save_index(&index).unwrap();
        let saved = store.try_load_index().unwrap();
        assert_eq!(saved, index);
        let refresh = SubscriptionFetchResult {
            yaml: raw.replace("Hop", "Renamed"),
            userinfo: None,
            update_interval_mins: None,
            suggested_name: None,
            route: FetchRoute::Direct,
        };
        let err = refresh
            .refresh_profile(&store, &mut index, &profile.id, source)
            .unwrap_err();
        assert!(err.to_string().contains("Exit → Hop"));
        assert_eq!(store.read_profile_yaml(&profile).unwrap(), raw);
        assert_eq!(store.try_load_index().unwrap(), saved);
    }

    #[test]
    fn malformed_import_or_index_does_not_replace_existing_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(AppPaths {
            config_dir: dir.path().join("cfg"),
            data_dir: dir.path().join("data"),
        });
        let mut index = store.try_load_index().unwrap();
        store
            .import_yaml(&mut index, "first", "proxies: []")
            .unwrap();
        for invalid in ["", "[]", "rules: [", "error"] {
            assert!(store.import_yaml(&mut index, "bad", invalid).is_err());
        }
        assert_eq!(store.try_load_index().unwrap(), index);
        std::fs::write(store.paths().profiles_file(), "profiles = [").unwrap();
        assert!(store.try_load_index().is_err());
    }

    #[test]
    fn endpoint_secret_references_resolve_without_exposing_literals() {
        let vault = Vault::default();
        let reference = store_secret_reference(&vault, "controller-secret").unwrap();
        assert_eq!(reference, "rclash-secret:opaque");
        assert!(!reference.contains("controller-secret"));
        assert_eq!(
            resolve_secret_reference(&vault, &reference).unwrap(),
            "controller-secret"
        );
        assert_eq!(
            resolve_secret_reference(&vault, "legacy-secret").unwrap(),
            "legacy-secret"
        );
        remove_secret_reference(&vault, &reference).unwrap();
        assert!(resolve_secret_reference(&vault, &reference).is_err());
    }
}

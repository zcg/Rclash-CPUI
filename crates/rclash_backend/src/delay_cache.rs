//! Persistent per-profile proxy delay cache with a 30-minute TTL.

use rclash_core::config::{ensure_secure_dir, write_atomic_secure, AppPaths};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub const DELAY_TTL_SECS: u64 = 30 * 60;
const MAX_PROFILES: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedDelay {
    pub delay: u32,
    pub at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct DelayCacheFile {
    #[serde(default)]
    profiles: BTreeMap<String, BTreeMap<String, CachedDelay>>,
}

pub struct DelayCache {
    path: PathBuf,
    data: DelayCacheFile,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl DelayCache {
    pub fn load(paths: &AppPaths) -> Self {
        let path = paths.profiles_dir().join("delay_cache.json");
        let data = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<DelayCacheFile>(&s).ok())
            .unwrap_or_default();
        let mut cache = Self { path, data };
        cache.prune();
        cache
    }

    fn prune(&mut self) {
        let now = now_secs();
        for entries in self.data.profiles.values_mut() {
            entries.retain(|_, v| now.saturating_sub(v.at) <= DELAY_TTL_SECS);
        }
        self.data.profiles.retain(|_, m| !m.is_empty());
        while self.data.profiles.len() > MAX_PROFILES {
            let oldest_key = self
                .data
                .profiles
                .iter()
                .min_by_key(|(_, m)| m.values().map(|v| v.at).max().unwrap_or(0))
                .map(|(k, _)| k.clone());
            match oldest_key {
                Some(k) => {
                    self.data.profiles.remove(&k);
                }
                None => break,
            }
        }
    }

    pub fn get_profile(&self, profile_id: &str) -> BTreeMap<String, u32> {
        let now = now_secs();
        self.data
            .profiles
            .get(profile_id)
            .map(|m| {
                m.iter()
                    .filter(|(_, v)| now.saturating_sub(v.at) <= DELAY_TTL_SECS)
                    .map(|(k, v)| (k.clone(), v.delay))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn record(&mut self, profile_id: &str, entries: &BTreeMap<String, u32>) {
        if profile_id.is_empty() || entries.is_empty() {
            return;
        }
        let now = now_secs();
        let map = self.data.profiles.entry(profile_id.to_string()).or_default();
        for (k, &d) in entries {
            map.insert(k.clone(), CachedDelay { delay: d, at: now });
        }
        self.prune();
        self.flush();
    }

    pub fn flush(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = ensure_secure_dir(parent);
        }
        if let Ok(bytes) = serde_json::to_vec(&self.data) {
            let _ = write_atomic_secure(&self.path, &bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_roundtrip_and_ttl() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths::portable(tmp.path().to_path_buf());
        fs::create_dir_all(paths.profiles_dir()).unwrap();
        let mut c = DelayCache::load(&paths);
        let mut m = BTreeMap::new();
        m.insert("JP-01".to_string(), 88u32);
        m.insert("US-01".to_string(), 142u32);
        c.record("p1", &m);
        let c2 = DelayCache::load(&paths);
        let got = c2.get_profile("p1");
        assert_eq!(got.get("JP-01"), Some(&88));
        assert_eq!(got.get("US-01"), Some(&142));
    }
}

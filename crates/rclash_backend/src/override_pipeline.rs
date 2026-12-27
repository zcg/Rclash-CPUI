use crate::proxy_chain;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
use crate::script_engine::SubprocessScriptEngine;
use crate::storage::ProfileStore;
use futures::future::BoxFuture;
use rclash_core::config::{write_atomic_secure, CoreEngine, ProfileIndex};
use rclash_core::models::{
    CoreEndpoint, EndpointTransport, LogLevel, Override, OverrideKind, Profile, RoutingMode,
};
use rclash_core::CoreError;
use serde_yaml_ng::{Mapping, Value};
use std::fs;
use std::path::Path;

pub trait ConfigValidator: Send + Sync {
    fn validate<'a>(
        &'a self,
        runtime_dir: &'a Path,
        candidate_file: &'a Path,
    ) -> BoxFuture<'a, Result<(), CoreError>>;
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
mod cli;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub use cli::{ConcordCliValidator, MihomoCliValidator};

/// Built-in structural YAML validator when `mihomo` binary is not yet bundled (Stage 4).
#[derive(Debug, Clone, Default)]
pub struct YamlSyntaxValidator;

impl ConfigValidator for YamlSyntaxValidator {
    fn validate<'a>(
        &'a self,
        _runtime_dir: &'a Path,
        candidate_file: &'a Path,
    ) -> BoxFuture<'a, Result<(), CoreError>> {
        Box::pin(async move {
            let raw = fs::read_to_string(candidate_file)?;
            let val: Value = serde_yaml_ng::from_str(&raw)
                .map_err(|e| CoreError::Validation(format!("invalid YAML: {e}")))?;
            let Some(map) = val.as_mapping() else {
                return Err(CoreError::Validation(
                    "runtime config root must be a YAML mapping".into(),
                ));
            };
            let has_port = map.contains_key(Value::String("mixed-port".into()))
                || map.contains_key(Value::String("port".into()));
            if !has_port {
                return Err(CoreError::Validation(
                    "runtime config missing mixed-port or port".into(),
                ));
            }
            if map
                .get(Value::String("invalid-force-fail".into()))
                .and_then(|v| v.as_bool())
                == Some(true)
            {
                return Err(CoreError::Validation(
                    "candidate rejected by validator (invalid-force-fail)".into(),
                ));
            }
            Ok(())
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct RuntimeInjection {
    pub engine: CoreEngine,
    pub mixed_port: u16,
    pub allow_lan: bool,
    pub ipv6: bool,
    pub log_level: LogLevel,
    pub routing_mode: Option<RoutingMode>,
    pub tun_enable: Option<bool>,
    pub external_controller: Option<String>,
    pub external_controller_unix: Option<String>,
    pub external_controller_pipe: Option<String>,
    pub secret: Option<String>,
    /// Explicit physical egress interface for kernel outbound sockets (avoids TUN loopbacks
    /// and binding to Hyper-V / VMware virtual switches on Windows).
    pub interface_name: Option<String>,
    pub tailscale: Option<rclash_core::config::TailscalePreferences>,
    pub find_process_mode: Option<String>,
}

impl RuntimeInjection {
    pub fn with_controller(mut self, endpoint: Option<&CoreEndpoint>) -> Self {
        if let Some(endpoint) = endpoint {
            match &endpoint.transport {
                EndpointTransport::Http { base_url, .. } => {
                    self.external_controller = base_url.strip_prefix("http://").map(str::to_owned);
                }
                EndpointTransport::UnixSocket { path } => {
                    self.external_controller_unix = Some(path.display().to_string());
                }
                EndpointTransport::NamedPipe { path } => {
                    self.external_controller_pipe = Some(path.clone());
                }
            }
            self.secret.clone_from(&endpoint.secret);
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineOutcome {
    pub success: bool,
    pub rolled_back_to_last_good: bool,
    pub error: Option<String>,
    pub console_logs: Vec<String>,
    pub base_yaml: String,
    pub runtime_yaml: Option<String>,
}

/// Deep-merges `patch` into `base`, supporting Clash Verge `prepend-*`, `append-*`, and `delete-*` list operators.
pub fn apply_yaml_merge(base: &mut Value, patch: &Value) {
    if patch.is_null() {
        return;
    }
    let (Some(base_map), Some(patch_map)) = (base.as_mapping_mut(), patch.as_mapping()) else {
        *base = patch.clone();
        return;
    };

    // First apply regular keys recursively (excluding list-operator keys)
    for (k, v) in patch_map {
        if let Some(ks) = k.as_str() {
            if ks.starts_with("prepend-") || ks.starts_with("append-") || ks.starts_with("delete-")
            {
                continue;
            }
        }
        if let Some(existing) = base_map.get_mut(k) {
            if existing.is_mapping() && v.is_mapping() {
                apply_yaml_merge(existing, v);
            } else {
                *existing = v.clone();
            }
        } else {
            base_map.insert(k.clone(), v.clone());
        }
    }

    // Then apply Clash Verge list operators: prepend-<target>, append-<target>, delete-<target>
    for (k, v) in patch_map {
        let Some(ks) = k.as_str() else {
            continue;
        };
        let Some(items) = v.as_sequence() else {
            continue;
        };
        if let Some(target) = ks.strip_prefix("prepend-") {
            let t_key = Value::String(target.to_string());
            let seq = ensure_sequence(base_map, t_key);
            let mut combined = items.clone();
            combined.append(seq);
            *seq = combined;
        } else if let Some(target) = ks.strip_prefix("append-") {
            let t_key = Value::String(target.to_string());
            let seq = ensure_sequence(base_map, t_key);
            seq.extend(items.iter().cloned());
        } else if let Some(target) = ks.strip_prefix("delete-") {
            let t_key = Value::String(target.to_string());
            if let Some(Value::Sequence(seq)) = base_map.get_mut(&t_key) {
                seq.retain(|entry| !items.iter().any(|del| entry_matches_delete(entry, del)));
            }
        }
    }
}

fn ensure_sequence(map: &mut Mapping, key: Value) -> &mut Vec<Value> {
    if !map.get(&key).is_some_and(Value::is_sequence) {
        map.insert(key.clone(), Value::Sequence(Vec::new()));
    }
    match map.get_mut(&key) {
        Some(Value::Sequence(seq)) => seq,
        _ => unreachable!(),
    }
}

fn entry_matches_delete(entry: &Value, del: &Value) -> bool {
    if entry == del {
        return true;
    }
    if let (Some(e_map), Some(d_str)) = (entry.as_mapping(), del.as_str()) {
        if let Some(name) = e_map
            .get(Value::String("name".into()))
            .and_then(|v| v.as_str())
        {
            return name == d_str;
        }
    }
    false
}

/// Prepare a private candidate before asking a host to apply it.
pub struct OverridePipeline {
    candidate: Option<crate::profile_sync::Candidate>,
    store: ProfileStore,
}

impl OverridePipeline {
    pub fn new(store: ProfileStore) -> Self {
        Self {
            store,
            candidate: None,
        }
    }

    pub fn with_candidate(mut self, candidate: Option<crate::profile_sync::Candidate>) -> Self {
        self.candidate = candidate;
        self
    }

    pub(crate) fn validate_candidate(
        &self,
        index: &ProfileIndex,
        id: &str,
        yaml: &str,
    ) -> Result<(), CoreError> {
        let profile = index
            .profiles
            .iter()
            .find(|profile| profile.id == id)
            .ok_or_else(|| CoreError::NotFound("Subscription".into()))?;
        let mut doc = self
            .merge_profile(index, profile, yaml)
            .map_err(|_| CoreError::Validation("Invalid merged subscription".into()))?;
        if !has_script_overrides(index, profile) {
            proxy_chain::inject(&mut doc, &profile.proxy_chains)?;
        }
        Ok(())
    }

    /// File-only entry point for callers without a running core. Live hosts must
    /// use prepare and wait for the core to accept the staged file.
    pub async fn apply_and_commit<V: ConfigValidator + ?Sized>(
        &self,
        index: &ProfileIndex,
        profile: &Profile,
        injection: &RuntimeInjection,
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        script_engine: &SubprocessScriptEngine,
        validator: &V,
    ) -> PipelineOutcome {
        let mut outcome = self
            .prepare(
                index,
                profile,
                injection,
                #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
                script_engine,
                validator,
            )
            .await;
        let result = self.stage(&outcome).map(RuntimeUpdate::confirm);
        match result {
            Ok(Ok(())) => (),
            Ok(Err(err)) => outcome
                .console_logs
                .push(format!("Could not save rollback config: {err}")),
            Err(err) => {
                let reason = outcome.error.take().unwrap_or_else(|| err.to_string());
                return self.rollback_outcome(reason, outcome.console_logs, outcome.base_yaml);
            }
        }
        outcome
    }

    /// Reload a running host, then publish the selection. If either step fails,
    /// put the old bytes back and ask the host to load them again, including
    /// when the first acknowledgement was lost.
    pub async fn reload<F, Fut>(
        &self,
        outcome: &mut PipelineOutcome,
        apply: F,
        selection: Option<&ProfileIndex>,
    ) -> Result<(), CoreError>
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = Result<(), CoreError>>,
    {
        let refresh = if let Some(candidate) = &self.candidate {
            let previous = self.store.try_load_index()?;
            if previous != candidate.original {
                return Err(CoreError::Validation("Subscription library changed".into()));
            }
            let profile = previous
                .active_profile_or_first()
                .filter(|profile| profile.id == candidate.id)
                .ok_or_else(|| CoreError::Validation("Active profile changed".into()))?;
            Some((
                crate::profile_sync::RefreshTransaction::begin(
                    &self.store,
                    &previous,
                    profile,
                    true,
                )?,
                candidate,
            ))
        } else {
            None
        };
        let update = self.stage(outcome)?;
        if update.previous().is_none() {
            return Err(CoreError::Validation(
                "Missing running configuration".into(),
            ));
        }
        let result = apply().await.and_then(|_| match refresh {
            Some((transaction, candidate)) => transaction.commit(&candidate.index, &candidate.yaml),
            None => match selection {
                Some(index) => self.store.save_index(index),
                None => Ok(()),
            },
        });
        if let Err(err) = result {
            update.rollback().map_err(|restore| {
                CoreError::Transport(format!("{err}. Runtime restore failed: {restore}"))
            })?;
            apply().await.map_err(|restore| {
                CoreError::Transport(format!(
                    "{err}. Previous configuration reload failed: {restore}"
                ))
            })?;
            return Err(err);
        }
        if let Err(err) = update.confirm() {
            outcome
                .console_logs
                .push(format!("Could not save rollback config: {err}"));
        }
        Ok(())
    }

    /// Neither success nor failure changes the runtime files. Safe for diff previews.
    pub async fn prepare<V: ConfigValidator + ?Sized>(
        &self,
        index: &ProfileIndex,
        profile: &Profile,
        injection: &RuntimeInjection,
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        script_engine: &SubprocessScriptEngine,
        validator: &V,
    ) -> PipelineOutcome {
        if let Err(e) = self.store.ensure_layout() {
            return rejected(e.to_string(), Vec::new(), String::new());
        }
        let base_yaml = match self
            .candidate
            .as_ref()
            .filter(|candidate| candidate.id == profile.id)
            .map_or_else(
                || self.store.read_profile_yaml(profile),
                |candidate| Ok(candidate.yaml.clone()),
            ) {
            Ok(raw) => raw,
            Err(e) => {
                return rejected(e.to_string(), Vec::new(), String::new());
            }
        };

        let mut doc = match self.merge_profile(index, profile, &base_yaml) {
            Ok(doc) => doc,
            Err(err) => return rejected(err.to_string(), Vec::new(), base_yaml),
        };

        // Stage 4 & 5: Execute Global then Profile JS Script overrides in sandbox
        #[allow(unused_mut)]
        let mut console_logs = Vec::new();
        let scripts = index
            .global_overrides
            .iter()
            .chain(profile.overrides.iter())
            .filter(|o| o.enabled && o.kind == OverrideKind::JsScript);
        #[cfg(any(target_os = "android", target_os = "ios"))]
        if let Some(ov) = scripts.into_iter().next() {
            return rejected(
                format!("Unsupported JavaScript override '{}'. Disable it before activating this profile.", ov.name),
                console_logs,
                base_yaml,
            );
        }
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        for ov in scripts {
            let script = match self.store.read_override_source(ov) {
                Ok(s) => s,
                Err(e) => {
                    return rejected(
                        format!("failed to read script {}: {e}", ov.name),
                        console_logs,
                        base_yaml,
                    );
                }
            };
            let config_json = match serde_json::to_string(&doc) {
                Ok(j) => j,
                Err(e) => {
                    return rejected(e.to_string(), console_logs, base_yaml);
                }
            };
            match script_engine
                .execute_with_logs(&script, &config_json, &profile.name)
                .await
            {
                Ok(out) => {
                    console_logs.extend(out.console_logs);
                    match serde_json::from_str::<Value>(&out.config_json) {
                        Ok(next_doc) => doc = next_doc,
                        Err(e) => {
                            return rejected(
                                format!("invalid JSON returned by {}: {e}", ov.name),
                                console_logs,
                                base_yaml,
                            );
                        }
                    }
                }
                Err((err, logs)) => {
                    console_logs.extend(logs);
                    return rejected(
                        format!("script '{}' failed: {err}", ov.name),
                        console_logs,
                        base_yaml,
                    );
                }
            }
        }

        if !profile.proxy_chains.is_empty() {
            if let Err(err) = proxy_chain::validate_engine(injection.engine)
                .and_then(|_| proxy_chain::inject(&mut doc, &profile.proxy_chains))
            {
                return rejected(err.to_string(), console_logs, base_yaml);
            }
        }

        // Stage 6: Inject Rclash managed runtime parameters so scripts cannot cut off control
        inject_runtime_params(&mut doc, injection);

        let candidate_yaml = match serde_yaml_ng::to_string(&doc) {
            Ok(s) => s,
            Err(e) => {
                return rejected(e.to_string(), console_logs, base_yaml);
            }
        };

        // Keep the exact bytes under validation private to this invocation.
        let runtime_dir = self.store.paths().runtime_dir();
        let candidate = match tempfile::Builder::new()
            .suffix(".yaml")
            .tempfile_in(&runtime_dir)
        {
            Ok(file) => file.into_temp_path(),
            Err(e) => return rejected(e.to_string(), console_logs, base_yaml),
        };
        if let Err(e) = fs::write(&candidate, candidate_yaml.as_bytes()) {
            return rejected(e.to_string(), console_logs, base_yaml);
        }

        // Stage 7: Validate the exact candidate
        if let Err(err) = validator.validate(&runtime_dir, &candidate).await {
            return rejected(err.to_string(), console_logs, base_yaml);
        }

        PipelineOutcome {
            success: true,
            rolled_back_to_last_good: false,
            error: None,
            console_logs,
            base_yaml,
            runtime_yaml: Some(candidate_yaml),
        }
    }

    /// Caller serializes staging through confirmation/rollback for a runtime directory.
    pub fn stage<'a>(&self, outcome: &'a PipelineOutcome) -> Result<RuntimeUpdate<'a>, CoreError> {
        let yaml = outcome
            .runtime_yaml
            .as_deref()
            .filter(|_| outcome.success)
            .ok_or_else(|| {
                CoreError::Validation(
                    outcome
                        .error
                        .clone()
                        .unwrap_or_else(|| "No validated configuration".into()),
                )
            })?;
        let paths = self.store.paths().clone();
        let path = paths.runtime_config_file();
        let previous = match fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        write_atomic_secure(&path, yaml.as_bytes())?;
        Ok(RuntimeUpdate {
            paths,
            previous,
            yaml,
            pending: true,
        })
    }

    /// Structural check for offline selection. A host must still validate the
    /// injected configuration with its actual engine before taking traffic.
    pub fn validate_offline(
        &self,
        index: &ProfileIndex,
        profile: &Profile,
        scripts_supported: bool,
    ) -> Result<(), CoreError> {
        if !scripts_supported {
            if let Some(ov) = index
                .global_overrides
                .iter()
                .chain(&profile.overrides)
                .find(|ov| ov.enabled && ov.kind == OverrideKind::JsScript)
            {
                return Err(CoreError::Unsupported(format!(
                    "Disable JavaScript override '{}' before activating this profile.",
                    ov.name
                )));
            }
        }
        let mut doc =
            self.merge_profile(index, profile, &self.store.read_profile_yaml(profile)?)?;
        if !has_script_overrides(index, profile) {
            proxy_chain::inject(&mut doc, &profile.proxy_chains)?;
        }
        Ok(())
    }

    pub(crate) fn static_chain_doc(
        &self,
        index: &ProfileIndex,
        profile: &Profile,
        source: Option<&str>,
    ) -> Result<Value, CoreError> {
        if has_script_overrides(index, profile) {
            return Err(CoreError::Unsupported(
                "This host cannot preview script overrides".into(),
            ));
        }
        let saved;
        let yaml = match source {
            Some(yaml) => yaml,
            None => {
                saved = self.store.read_profile_yaml(profile)?;
                &saved
            }
        };
        let mut doc = self.merge_profile(index, profile, yaml)?;
        proxy_chain::inject(&mut doc, &profile.proxy_chains)?;
        Ok(doc)
    }

    pub fn prepare_static_chain(
        &self,
        index: &ProfileIndex,
        profile: &Profile,
        source: &str,
    ) -> Result<String, CoreError> {
        proxy_chain::serialize(&self.static_chain_doc(index, profile, Some(source))?)
    }

    fn merge_profile(
        &self,
        index: &ProfileIndex,
        profile: &Profile,
        yaml: &str,
    ) -> Result<Value, CoreError> {
        let mut doc = parse_profile(yaml)?;
        self.apply_yaml_overrides(&mut doc, &index.global_overrides)?;
        self.apply_yaml_overrides(&mut doc, &profile.overrides)?;
        if !doc.is_mapping() {
            return Err(CoreError::Validation(
                "Merged profile must be a YAML mapping".into(),
            ));
        }
        Ok(doc)
    }

    fn apply_yaml_overrides(
        &self,
        doc: &mut Value,
        overrides: &[Override],
    ) -> Result<(), CoreError> {
        for ov in overrides
            .iter()
            .filter(|o| o.enabled && o.kind == OverrideKind::YamlMerge)
        {
            let raw = self.store.read_override_source(ov)?;
            let mut patch: Value = serde_yaml_ng::from_str(&raw).map_err(|e| {
                CoreError::Validation(format!("invalid YAML merge '{}': {e}", ov.name))
            })?;
            patch.apply_merge().map_err(|e| {
                CoreError::Validation(format!("YAML anchor error in '{}': {e}", ov.name))
            })?;
            apply_yaml_merge(doc, &patch);
        }
        Ok(())
    }

    fn rollback_outcome(
        &self,
        error: String,
        console_logs: Vec<String>,
        base_yaml: String,
    ) -> PipelineOutcome {
        let last_good = self.store.read_last_good_config();
        let mut error = error;
        let rolled_back = last_good.as_ref().is_some_and(|good| {
            match write_atomic_secure(&self.store.paths().runtime_config_file(), good.as_bytes()) {
                Ok(()) => true,
                Err(e) => {
                    error.push_str(&format!(". Rollback failed: {e}"));
                    false
                }
            }
        });
        PipelineOutcome {
            success: false,
            rolled_back_to_last_good: rolled_back,
            error: Some(error),
            console_logs,
            base_yaml,
            runtime_yaml: last_good.filter(|_| rolled_back),
        }
    }
}

pub(crate) fn has_script_overrides(index: &ProfileIndex, profile: &Profile) -> bool {
    index
        .global_overrides
        .iter()
        .chain(&profile.overrides)
        .any(|o| o.enabled && o.kind == OverrideKind::JsScript)
}

pub(crate) fn parse_profile(yaml: &str) -> Result<Value, CoreError> {
    let mut doc: Value = serde_yaml_ng::from_str(yaml).map_err(|err| {
        let position = err
            .location()
            .map(|pos| format!(" at {}:{}", pos.line(), pos.column()))
            .unwrap_or_default();
        CoreError::Validation(format!("Invalid profile YAML{position}"))
    })?;
    doc.apply_merge()
        .map_err(|_| CoreError::Validation("Invalid YAML merge".into()))?;
    if !doc.as_mapping().is_some_and(|map| !map.is_empty()) {
        return Err(CoreError::Validation(
            "Expected a non-empty YAML mapping".into(),
        ));
    }
    Ok(doc)
}

fn rejected(error: String, console_logs: Vec<String>, base_yaml: String) -> PipelineOutcome {
    PipelineOutcome {
        success: false,
        rolled_back_to_last_good: false,
        error: Some(error),
        console_logs,
        base_yaml,
        runtime_yaml: None,
    }
}

/// Holds the previous bytes across an asynchronous launch or reload. Dropping
/// the future before acknowledgement must not promote the unconfirmed file.
#[must_use]
pub struct RuntimeUpdate<'a> {
    paths: rclash_core::config::AppPaths,
    previous: Option<Vec<u8>>,
    yaml: &'a str,
    pending: bool,
}

impl RuntimeUpdate<'_> {
    pub fn yaml(&self) -> &str {
        self.yaml
    }

    pub fn previous(&self) -> Option<&[u8]> {
        self.previous.as_deref()
    }

    /// The host has accepted the file. A backup error must not roll back a live core.
    pub fn confirm(mut self) -> Result<(), CoreError> {
        self.pending = false;
        write_atomic_secure(&self.paths.last_good_config_file(), self.yaml.as_bytes())
    }

    pub fn rollback(mut self) -> Result<(), CoreError> {
        self.restore()
    }

    fn restore(&mut self) -> Result<(), CoreError> {
        let path = self.paths.runtime_config_file();
        match &self.previous {
            Some(bytes) => write_atomic_secure(&path, bytes)?,
            None => match fs::remove_file(path) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            },
        }
        self.pending = false;
        Ok(())
    }
}

impl Drop for RuntimeUpdate<'_> {
    fn drop(&mut self) {
        if self.pending {
            if let Err(err) = self.restore() {
                eprintln!("[rclash] could not restore runtime configuration: {err}");
            }
        }
    }
}

fn inject_runtime_params(doc: &mut Value, inj: &RuntimeInjection) {
    let Some(map) = doc.as_mapping_mut() else {
        return;
    };
    if inj.mixed_port > 0 {
        map.insert(
            Value::String("mixed-port".into()),
            Value::Number(inj.mixed_port.into()),
        );
    }
    map.insert(
        Value::String("allow-lan".into()),
        Value::Bool(inj.allow_lan),
    );
    map.insert(Value::String("ipv6".into()), Value::Bool(inj.ipv6));
    map.insert(
        Value::String("log-level".into()),
        Value::String(inj.log_level.as_mihomo_str().to_string()),
    );
    if let Some(fpm) = inj.find_process_mode.as_deref().filter(|v| matches!(*v, "off" | "strict" | "always")) {
        map.insert(
            Value::String("find-process-mode".into()),
            Value::String(fpm.to_string()),
        );
    }
    if let Some(mode) = inj.routing_mode {
        map.insert(
            Value::String("mode".into()),
            Value::String(mode.as_mihomo_str().to_string()),
        );
    }
    if let Some(tun_en) = inj.tun_enable {
        let tun_key = Value::String("tun".into());
        if !map.get(&tun_key).is_some_and(Value::is_mapping) {
            map.insert(tun_key.clone(), Value::Mapping(Mapping::new()));
        }
        if let Some(Value::Mapping(tun_map)) = map.get_mut(&tun_key) {
            tun_map.insert(Value::String("enable".into()), Value::Bool(tun_en));
            if tun_en {
                let stack_key = Value::String("stack".into());
                if !tun_map.contains_key(&stack_key) {
                    tun_map.insert(stack_key, Value::String("mixed".into()));
                }
                let auto_route_key = Value::String("auto-route".into());
                if !tun_map.contains_key(&auto_route_key) {
                    tun_map.insert(auto_route_key, Value::Bool(true));
                }
                let auto_detect_key = Value::String("auto-detect-interface".into());
                if !tun_map.contains_key(&auto_detect_key) {
                    tun_map.insert(auto_detect_key, Value::Bool(true));
                }
                let hijack_key = Value::String("dns-hijack".into());
                if !tun_map.contains_key(&hijack_key) {
                    tun_map.insert(
                        hijack_key,
                        Value::Sequence(vec![Value::String("any:53".into())]),
                    );
                }
                // Concord defaults to MTU 9000 when omitted; physical Wi-Fi/Ethernet links are
                // 1500, and oversized TUN frames cause PMTUD blackholes when ICMP is filtered.
                let mtu_key = Value::String("mtu".into());
                if !tun_map.contains_key(&mtu_key)
                    || tun_map.get(&mtu_key).and_then(Value::as_u64) == Some(0)
                {
                    tun_map.insert(mtu_key, Value::Number(1500u32.into()));
                }
            }
        }
        if tun_en {
            let dns_key = Value::String("dns".into());
            if !map.get(&dns_key).is_some_and(Value::is_mapping) {
                map.insert(dns_key.clone(), Value::Mapping(Mapping::new()));
            }
            if let Some(Value::Mapping(dns_map)) = map.get_mut(&dns_key) {
                let enable_key = Value::String("enable".into());
                if dns_map.get(&enable_key) != Some(&Value::Bool(true)) {
                    dns_map.insert(enable_key, Value::Bool(true));
                }
                let mode_key = Value::String("enhanced-mode".into());
                if !dns_map.contains_key(&mode_key) {
                    dns_map.insert(mode_key, Value::String("fake-ip".into()));
                }
                let ns_key = Value::String("nameserver".into());
                if !dns_map.contains_key(&ns_key) {
                    dns_map.insert(
                        ns_key,
                        Value::Sequence(vec![
                            Value::String("223.5.5.5".into()),
                            Value::String("119.29.29.29".into()),
                        ]),
                    );
                }
            }
        }
    }
    if let Some(iface) = &inj.interface_name {
        let trimmed = iface.trim();
        if !trimmed.is_empty() {
            map.insert(
                Value::String("interface-name".into()),
                Value::String(trimmed.to_owned()),
            );
        }
    }
    if let Some(ctrl) = &inj.external_controller {
        map.insert(
            Value::String("external-controller".into()),
            Value::String(ctrl.clone()),
        );
    }
    if let Some(unix) = &inj.external_controller_unix {
        map.insert(
            Value::String("external-controller-unix".into()),
            Value::String(unix.clone()),
        );
    }
    if let Some(pipe) = &inj.external_controller_pipe {
        map.insert(
            Value::String("external-controller-pipe".into()),
            Value::String(pipe.clone()),
        );
    }
    if let Some(sec) = &inj.secret {
        map.insert(Value::String("secret".into()), Value::String(sec.clone()));
    }
    match inj.engine {
        CoreEngine::Meow => normalize_dns_for_meow(map),
        CoreEngine::ClashRs => normalize_config_for_clash_rs(map),
        CoreEngine::Concord => {
            map.remove(Value::String("external-controller-unix".into()));
            map.remove(Value::String("external-controller-pipe".into()));
        }
        CoreEngine::Mihomo => {}
    }
    if let Some(ts) = &inj.tailscale {
        if ts.enable {
            let mut ts_map = Mapping::new();
            ts_map.insert(Value::String("enable".into()), Value::Bool(true));
            let opt_str = |k: &str, v: &str, m: &mut Mapping| {
                if !v.trim().is_empty() {
                    m.insert(Value::String(k.into()), Value::String(v.trim().to_owned()));
                }
            };
            opt_str("hostname", &ts.hostname, &mut ts_map);
            opt_str("auth-key", &ts.auth_key, &mut ts_map);
            opt_str("control-url", &ts.control_url, &mut ts_map);
            ts_map.insert(Value::String("ephemeral".into()), Value::Bool(ts.ephemeral));
            ts_map.insert(Value::String("accept-routes".into()), Value::Bool(ts.accept_routes));
            opt_str("exit-node", &ts.exit_node, &mut ts_map);
            ts_map.insert(
                Value::String("exit-node-allow-lan-access".into()),
                Value::Bool(ts.exit_node_allow_lan_access),
            );
            opt_str("dialer-proxy", &ts.dialer_proxy, &mut ts_map);
            let port_seq = |ports: &[u16]| -> Value {
                Value::Sequence(ports.iter().map(|p| Value::Number(u64::from(*p).into())).collect())
            };
            let mut inb = Mapping::new();
            inb.insert(Value::String("tcp".into()), port_seq(&ts.inbound_tcp));
            inb.insert(Value::String("udp".into()), port_seq(&ts.inbound_udp));
            ts_map.insert(Value::String("inbound".into()), Value::Mapping(inb));
            let mut mesh_map = Mapping::new();
            mesh_map.insert(Value::String("tailscale".into()), Value::Mapping(ts_map));
            map.insert(Value::String("mesh".into()), Value::Mapping(mesh_map));
        } else if let Some(Value::Mapping(mesh)) = map.get_mut(Value::String("mesh".into())) {
            // An explicit profile's own mesh stays if the user never enabled it; if our previous
            // runtime wrote one, runtime_config is rebuilt fresh from profile each time, so
            // nothing stale lingers. Still guard dialer loops.
            let _ = mesh;
        }
    }

}

fn normalize_meow_nameserver_entry(raw: &str) -> String {
    let Some((base, frag)) = raw.split_once('#') else {
        return raw.to_string();
    };
    if !frag.contains('=') {
        return raw.to_string();
    }
    if base.starts_with("https://") || base.starts_with("http://") {
        let sep = if base.contains('?') { '&' } else { '?' };
        format!("{base}{sep}{frag}")
    } else {
        base.to_string()
    }
}

fn normalize_dns_value_for_meow(val: &mut Value) {
    match val {
        Value::String(s) => {
            let normalized = normalize_meow_nameserver_entry(s);
            if normalized != *s {
                *s = normalized;
            }
        }
        Value::Sequence(seq) => {
            for item in seq {
                normalize_dns_value_for_meow(item);
            }
        }
        Value::Mapping(m) => {
            for (_, v) in m {
                normalize_dns_value_for_meow(v);
            }
        }
        _ => {}
    }
}

fn normalize_dns_for_meow(root: &mut Mapping) {
    let Some(Value::Mapping(dns_map)) = root.get_mut(Value::String("dns".into())) else {
        return;
    };
    for key in [
        "nameserver",
        "default-nameserver",
        "proxy-server-nameserver",
        "fallback",
        "direct-nameserver",
        "nameserver-policy",
    ] {
        if let Some(val) = dns_map.get_mut(Value::String(key.into())) {
            normalize_dns_value_for_meow(val);
        }
    }
}

/// Normalizes Mihomo-oriented profiles so `ibigbug/clash-rs` can load them cleanly:
/// - Strips explicit `network: tcp` from proxies (trojan/vmess converters reject `"tcp"` even though omitted `network` means TCP).
/// - Ensures `mmdb` and `geosite` default to Rclash's bundled asset filenames.
fn normalize_config_for_clash_rs(root: &mut Mapping) {
    if let Some(Value::Sequence(proxies)) = root.get_mut(Value::String("proxies".into())) {
        let network_key = Value::String("network".into());
        for entry in proxies {
            if let Some(proxy_map) = entry.as_mapping_mut() {
                let is_tcp = proxy_map
                    .get(&network_key)
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.eq_ignore_ascii_case("tcp"));
                if is_tcp {
                    proxy_map.remove(&network_key);
                }
            }
        }
    }
    let mmdb_key = Value::String("mmdb".into());
    if !root.contains_key(&mmdb_key) {
        root.insert(mmdb_key, Value::String("Country.mmdb".into()));
    }
    let geosite_key = Value::String("geosite".into());
    if !root.contains_key(&geosite_key) {
        root.insert(geosite_key, Value::String("geosite.dat".into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clash_rs_normalization_strips_network_tcp_and_sets_geodb_defaults() {
        let yaml = r#"
mixed-port: 7890
proxies:
  - name: t1
    type: trojan
    server: example.com
    port: 443
    password: secret
    network: tcp
  - name: v1
    type: vmess
    server: example.com
    port: 443
    uuid: 11111111-1111-1111-1111-111111111111
    alterId: 0
    cipher: auto
    network: ws
"#;
        let mut doc: Value = serde_yaml_ng::from_str(yaml).unwrap();
        let inj = RuntimeInjection {
            engine: CoreEngine::ClashRs,
            mixed_port: 7897,
            ..Default::default()
        };
        inject_runtime_params(&mut doc, &inj);
        let map = doc.as_mapping().unwrap();
        assert_eq!(
            map.get(Value::String("mmdb".into()))
                .and_then(Value::as_str),
            Some("Country.mmdb")
        );
        assert_eq!(
            map.get(Value::String("geosite".into()))
                .and_then(Value::as_str),
            Some("geosite.dat")
        );
        let proxies = map
            .get(Value::String("proxies".into()))
            .and_then(Value::as_sequence)
            .unwrap();
        assert!(!proxies[0]
            .as_mapping()
            .unwrap()
            .contains_key(Value::String("network".into())));
        assert_eq!(
            proxies[1]
                .as_mapping()
                .unwrap()
                .get(Value::String("network".into()))
                .and_then(Value::as_str),
            Some("ws")
        );
    }

    #[test]
    fn inject_runtime_params_writes_remembered_routing_mode() {
        let yaml = "mixed-port: 7890\nmode: rule\n";
        let mut doc: Value = serde_yaml_ng::from_str(yaml).unwrap();
        let inj = RuntimeInjection {
            routing_mode: Some(RoutingMode::Global),
            ..Default::default()
        };
        inject_runtime_params(&mut doc, &inj);
        assert_eq!(
            doc.as_mapping()
                .unwrap()
                .get(Value::String("mode".into()))
                .and_then(Value::as_str),
            Some("global")
        );
    }

    #[test]
    fn tun_runtime_injects_mtu_1500_and_physical_interface_name() {
        let yaml = "mixed-port: 7890\ntun:\n  enable: true\n";
        let mut doc: Value = serde_yaml_ng::from_str(yaml).unwrap();
        let inj = RuntimeInjection {
            tun_enable: Some(true),
            interface_name: Some("WLAN".into()),
            ..Default::default()
        };
        inject_runtime_params(&mut doc, &inj);
        let map = doc.as_mapping().unwrap();
        assert_eq!(
            map.get(Value::String("interface-name".into()))
                .and_then(Value::as_str),
            Some("WLAN")
        );
        let tun = map
            .get(Value::String("tun".into()))
            .unwrap()
            .as_mapping()
            .unwrap();
        assert_eq!(
            tun.get(Value::String("mtu".into())).and_then(Value::as_u64),
            Some(1500)
        );
    }

    #[test]
    fn non_tun_runtime_does_not_force_interface_name() {
        let yaml = "mixed-port: 7890\n";
        let mut doc: Value = serde_yaml_ng::from_str(yaml).unwrap();
        let inj = RuntimeInjection {
            tun_enable: Some(false),
            interface_name: None,
            ..Default::default()
        };
        inject_runtime_params(&mut doc, &inj);
        assert!(doc
            .as_mapping()
            .unwrap()
            .get(Value::String("interface-name".into()))
            .is_none());
    }
}

/// Rewrites only `interface-name` on an existing live runtime YAML, preserving every other
/// field (external-controller, secret, mode, DNS, rule providers, selectors) untouched.
pub fn rewrite_interface_in_yaml(
    base_yaml: &str,
    interface_name: Option<&str>,
    live_controller: Option<&rclash_core::models::CoreEndpoint>,
) -> Result<String, CoreError> {
    let mut doc: Value = serde_yaml_ng::from_str(base_yaml)
        .map_err(|e| CoreError::Serialization(format!("parse runtime yaml: {e}")))?;
    if let Some(map) = doc.as_mapping_mut() {
        match interface_name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) => {
                map.insert(
                    Value::String("interface-name".into()),
                    Value::String(name.to_owned()),
                );
            }
            None => {
                map.remove(Value::String("interface-name".into()));
            }
        }
    }
    if let Some(ep) = live_controller {
        if let Some(map) = doc.as_mapping_mut() {
            // Pin controller keys to the live endpoint the client is already connected to,
            // so hot reload never moves or closes the active controller listener.
            let remove_key = |map: &mut serde_yaml_ng::Mapping, k: &str| {
                map.remove(Value::String(k.into()));
            };
            remove_key(map, "external-controller-unix");
            remove_key(map, "external-controller-pipe");
            match &ep.transport {
                rclash_core::models::EndpointTransport::Http { base_url, .. } => {
                    if let Some(addr) = base_url.strip_prefix("http://") {
                        map.insert(
                            Value::String("external-controller".into()),
                            Value::String(addr.to_owned()),
                        );
                    }
                }
                rclash_core::models::EndpointTransport::UnixSocket { path } => {
                    remove_key(map, "external-controller");
                    map.insert(
                        Value::String("external-controller-unix".into()),
                        Value::String(path.display().to_string()),
                    );
                }
                rclash_core::models::EndpointTransport::NamedPipe { path } => {
                    remove_key(map, "external-controller");
                    map.insert(
                        Value::String("external-controller-pipe".into()),
                        Value::String(path.clone()),
                    );
                }
            }
            match &ep.secret {
                Some(sec) if !sec.is_empty() => {
                    map.insert(Value::String("secret".into()), Value::String(sec.clone()));
                }
                _ => {
                    remove_key(map, "secret");
                }
            }
        }
    }
    serde_yaml_ng::to_string(&doc)
        .map_err(|e| CoreError::Serialization(format!("serialize runtime yaml: {e}")))
}

#[cfg(test)]
mod interface_rewrite_tests {
    use super::rewrite_interface_in_yaml;
    use rclash_core::models::{CoreEndpoint, EndpointTransport, TlsMode};

    #[test]
    fn rewrite_interface_keeps_live_controller_and_secret_untouched() {
        let yaml = "mixed-port: 7890
mode: global
external-controller: 127.0.0.1:9999
secret: oldsecret
interface-name: Ethernet
";
        let ep = CoreEndpoint {
            id: "live".into(),
            name: "Live".into(),
            transport: EndpointTransport::Http {
                base_url: "http://127.0.0.1:49686".into(),
                tls_mode: TlsMode::SystemRoots,
            },
            secret: Some("realsecret".into()),
            is_auto_discovered: false,
            is_verge_managed: false,
            allow_runtime_config_patch: Some(true),
        };
        let out = rewrite_interface_in_yaml(yaml, Some("WLAN"), Some(&ep)).unwrap();
        let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(&out).unwrap();
        assert_eq!(v["interface-name"].as_str(), Some("WLAN"));
        assert_eq!(v["external-controller"].as_str(), Some("127.0.0.1:49686"));
        assert_eq!(v["secret"].as_str(), Some("realsecret"));
        assert_eq!(v["mode"].as_str(), Some("global"));
    }
}

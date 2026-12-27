use crate::models::CoreEndpoint;

/// Explicit capability matrix distinguishing Phase 1 external endpoints from Phase 2 managed cores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BackendCapabilities {
    pub is_managed: bool,
    pub is_remote: bool,
    pub can_manage_profiles: bool,
    pub can_control_sysproxy: bool,
    pub can_control_tun: bool,
    pub allow_runtime_config_patch: bool,
    /// Extended kernel capabilities (Concord / Mihomo compatible APIs).
    /// Disabled per-kernel when unsupported; Client also disables them on runtime Unsupported.
    pub can_disable_rules: bool,
    pub can_flush_caches: bool,
    pub can_query_dns: bool,
    pub can_inspect_connections: bool,
    pub can_healthcheck_providers: bool,
    pub can_manage_tailscale: bool,
}

impl BackendCapabilities {
    pub fn for_external_endpoint(endpoint: &CoreEndpoint) -> Self {
        Self {
            is_managed: false,
            is_remote: endpoint.transport.is_remote(),
            can_manage_profiles: false,
            can_control_sysproxy: false,
            can_control_tun: false,
            allow_runtime_config_patch: endpoint
                .allow_runtime_config_patch
                .unwrap_or(!endpoint.is_verge_managed),
            can_disable_rules: false,
            can_flush_caches: false,
            can_query_dns: false,
            can_inspect_connections: false,
            can_healthcheck_providers: false,
            can_manage_tailscale: false,
        }
    }

    pub fn managed() -> Self {
        Self {
            is_managed: true,
            is_remote: false,
            can_manage_profiles: true,
            can_control_sysproxy: true,
            can_control_tun: true,
            allow_runtime_config_patch: true,
            can_disable_rules: false,
            can_flush_caches: false,
            can_query_dns: false,
            can_inspect_connections: false,
            can_healthcheck_providers: false,
            can_manage_tailscale: false,
        }
    }

    /// Detects the real core implementation from `/version` output (with optional engine hint).
    /// Concord reports e.g. "0.1.0" with CORE_NAME; clients often return "Concord ..." or "Mihomo" / "mihomo" / "Clash.Meta".
    pub fn detect_engine_kind(engine_hint: &str, version_str: &str) -> &'static str {
        let v = version_str.to_ascii_lowercase();
        if v.contains("concord") {
            return "concord";
        }
        if v.contains("mihomo") || v.contains("clash.meta") || v.contains("metacubex") {
            return "mihomo";
        }
        if v.contains("meow") {
            return "meow";
        }
        if v.contains("clash.rs") || v.contains("clash-rs") || v.contains("clashrs") {
            return "clash-rs";
        }
        match engine_hint.trim().to_ascii_lowercase().as_str() {
            "concord" => "concord",
            "mihomo" | "clash" => "mihomo",
            "meow" | "meow-rs" => "meow",
            "clashrs" | "clash_rs" | "clash.rs" => "clash-rs",
            _ => "unknown",
        }
    }

    pub fn apply_engine_features(&mut self, engine: &str) {
        let e = engine.trim().to_ascii_lowercase();
        match e.as_str() {
            "concord" => {
                self.can_manage_tailscale = true;
                self.can_disable_rules = true;
                self.can_flush_caches = true;
                self.can_query_dns = true;
                self.can_inspect_connections = true;
                self.can_healthcheck_providers = true;
            }
            "mihomo" | "clash" => {
                self.can_manage_tailscale = false;
                self.can_disable_rules = true;
                self.can_flush_caches = true;
                self.can_query_dns = false;
                self.can_inspect_connections = false;
                self.can_healthcheck_providers = true;
            }
            "clash-rs" | "clashrs" | "clash.rs" | "meow" | "meow-rs" => {
                self.can_manage_tailscale = false;
                self.can_disable_rules = false;
                self.can_flush_caches = false;
                self.can_query_dns = false;
                self.can_inspect_connections = false;
                self.can_healthcheck_providers = false;
            }
            // Unknown engine: keep what the backend reported (an embedded host may have
            // filled the matrix already; a bare /version name changes nothing).
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{EndpointTransport, TlsMode};
    use std::path::PathBuf;

    #[test]
    fn engine_feature_matrix_matches_multikernel_differences() {
        let mut c = BackendCapabilities::default();
        c.apply_engine_features("concord");
        assert!(c.can_query_dns && c.can_inspect_connections && c.can_disable_rules);

        let mut m = BackendCapabilities::default();
        m.apply_engine_features("mihomo");
        assert!(!m.can_query_dns && !m.can_inspect_connections);
        assert!(m.can_disable_rules && m.can_flush_caches && m.can_healthcheck_providers);

        let mut meow = BackendCapabilities::default();
        meow.apply_engine_features("meow");
        assert!(!meow.can_disable_rules && !meow.can_flush_caches);

        // An unknown engine leaves the backend-reported matrix untouched.
        c.apply_engine_features("unknown");
        assert!(c.can_query_dns && c.can_inspect_connections && c.can_disable_rules);

        assert_eq!(
            BackendCapabilities::detect_engine_kind("mihomo", "Concord 0.1.0"),
            "concord"
        );
        assert_eq!(
            BackendCapabilities::detect_engine_kind("concord", "Mihomo v1.19"),
            "mihomo"
        );
    }

    #[test]
    fn capabilities_three_modes() {
        let local_verge = CoreEndpoint {
            id: "verge".into(),
            name: "Clash Verge".into(),
            transport: EndpointTransport::UnixSocket {
                path: PathBuf::from("/tmp/verge-mihomo.sock"),
            },
            secret: None,
            is_auto_discovered: true,
            is_verge_managed: true,
            allow_runtime_config_patch: None,
        };
        let caps = BackendCapabilities::for_external_endpoint(&local_verge);
        assert!(!caps.is_managed);
        assert!(!caps.is_remote);
        assert!(!caps.can_manage_profiles);
        assert!(!caps.can_control_sysproxy);
        assert!(!caps.can_control_tun);
        assert!(!caps.allow_runtime_config_patch);

        let remote_nas = CoreEndpoint {
            id: "nas".into(),
            name: "Home NAS".into(),
            transport: EndpointTransport::Http {
                base_url: "http://192.168.1.2:9090".into(),
                tls_mode: TlsMode::SystemRoots,
            },
            secret: Some("sec".into()),
            is_auto_discovered: false,
            is_verge_managed: false,
            allow_runtime_config_patch: None,
        };
        let remote_caps = BackendCapabilities::for_external_endpoint(&remote_nas);
        assert!(!remote_caps.is_managed);
        assert!(remote_caps.is_remote);
        assert!(!remote_caps.can_control_sysproxy);
        assert!(!remote_caps.can_control_tun);
        assert!(remote_caps.allow_runtime_config_patch);

        let managed = BackendCapabilities::managed();
        assert!(managed.is_managed);
        assert!(!managed.is_remote);
        assert!(managed.can_manage_profiles);
        assert!(managed.can_control_sysproxy);
        assert!(managed.can_control_tun);
        assert!(managed.allow_runtime_config_patch);
    }
}

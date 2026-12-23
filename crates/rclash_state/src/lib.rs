//! UI-agnostic state shared by the CPUI desktop and mobile clients.
pub mod delay;
mod diagnostics;
pub mod managed;
pub use diagnostics::{close_connections, fetch_rules, ProviderKind, RuleSnapshot};
pub mod proxies;
mod routing;
pub use routing::{ModeRequest, ModeUpdate};
mod session;
pub use session::{EndpointSession, HostCapabilities, RestoredSnapshot, Snapshot};

use rclash_core::buffers::redact_secrets;
use rclash_core::config::Preferences;
use rclash_core::models::{ProxiesSnapshot, RoutingMode};
use rclash_core::traits::CoreBackend;
use rclash_core::CoreError;
use std::collections::HashMap;

#[derive(Default)]
pub struct Selections {
    session: u64,
    revision: u64,
    // Only one write per group may be in flight. Keep just the latest intent.
    pending: HashMap<String, String>,
}

#[derive(Clone)]
pub struct Selection {
    session: u64,
    group: String,
    node: String,
}

pub struct SelectionFailure {
    pub error: String,
    pub actual: Option<String>,
}

pub struct SelectionUpdate {
    pub next: Option<Selection>,
    pub save: bool,
    pub error: Option<String>,
}

impl Selections {
    pub fn reset(&mut self) {
        self.session = self.session.wrapping_add(1);
        self.pending.clear();
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn pending(&self, group: &str) -> Option<&str> {
        self.pending.get(group).map(String::as_str)
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn begin(&mut self, group: String, node: String) -> Option<Selection> {
        if self.pending.insert(group.clone(), node.clone()).is_some() {
            return None;
        }
        Some(Selection {
            session: self.session,
            group,
            node,
        })
    }

    pub fn finish(
        &mut self,
        request: Selection,
        result: Result<(), SelectionFailure>,
        proxies: &mut ProxiesSnapshot,
        preferences: &mut Preferences,
    ) -> Option<SelectionUpdate> {
        if request.session != self.session {
            return None;
        }
        let wanted = self.pending.remove(&request.group)?;
        self.revision = self.revision.wrapping_add(1);
        let save = result.is_ok();
        let (actual, error) = match result {
            Ok(()) => {
                preferences
                    .selected_proxies
                    .insert(request.group.clone(), request.node.clone());
                (Some(&request.node), None)
            }
            Err(ref failure) => (failure.actual.as_ref(), Some(failure.error.clone())),
        };
        // A recovery GET may predate another group's PUT. Merge this group only.
        if let Some(node) = actual {
            if let Some(group) = proxies.groups.iter_mut().find(|g| g.name == request.group) {
                group.now.clone_from(node);
                group.delay = proxies.nodes.get(node).and_then(|n| n.delay);
                proxies.recompute_group_delays();
            }
        }
        let next = if wanted != request.node {
            self.begin(request.group, wanted)
        } else {
            None
        };
        Some(SelectionUpdate {
            error: error.filter(|_| next.is_none()),
            next,
            save,
        })
    }
}

impl Selection {
    pub fn affects_exit(
        &self,
        proxies: &ProxiesSnapshot,
        mode: RoutingMode,
        primary: Option<&str>,
        home: Option<&str>,
    ) -> bool {
        if proxies
            .groups
            .iter()
            .any(|g| g.name == self.group && g.now == self.node)
        {
            return false;
        }
        let uses_group = |name: &str| {
            proxies
                .resolve_proxy(name)
                .chain()
                .contains(&self.group.as_str())
        };
        match mode {
            RoutingMode::Direct => false,
            RoutingMode::Global => uses_group("GLOBAL"),
            RoutingMode::Rule => primary.is_some_and(uses_group) || home.is_some_and(uses_group),
        }
    }

    pub async fn execute(&self, backend: &dyn CoreBackend) -> Result<(), SelectionFailure> {
        if let Err(error) = backend
            .select_proxy(self.group.clone(), self.node.clone())
            .await
        {
            let actual = backend
                .get_proxies()
                .await
                .ok()
                .and_then(|snapshot| snapshot.groups.into_iter().find(|g| g.name == self.group))
                .map(|g| g.now);
            let reason = match error {
                CoreError::HttpStatus { status, body } => {
                    let json = serde_json::from_str::<serde_json::Value>(&body).ok();
                    match json
                        .as_ref()
                        .and_then(|v| v.get("message"))
                        .and_then(|m| m.as_str())
                    {
                        Some(message) => format!("{message} (HTTP {status})"),
                        None => format!("HTTP {status}"),
                    }
                }
                other => other.to_string(),
            };
            return Err(SelectionFailure {
                error: format!("{}  {}", self.node, redact_secrets(&reason)),
                actual,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rclash_core::models::ProxyGroup;

    #[test]
    fn coalesce_clicks_and_keep_last_confirmation_on_failure() {
        let mut choices = Selections::default();
        let mut prefs = Preferences::default();
        let mut proxies = ProxiesSnapshot::default();
        proxies.groups.push(ProxyGroup {
            name: "g".into(),
            now: "a".into(),
            ..Default::default()
        });
        let first = choices.begin("g".into(), "b".into()).unwrap();
        assert!(choices.begin("g".into(), "c".into()).is_none());
        assert!(choices.begin("g".into(), "d".into()).is_none());
        assert_eq!(choices.pending("g"), Some("d"));
        assert!(prefs.selected_proxies.is_empty());
        let next = choices
            .finish(first, Ok(()), &mut proxies, &mut prefs)
            .unwrap()
            .next
            .unwrap();
        assert_eq!(next.node, "d");
        assert_eq!(proxies.groups[0].now, "b");
        let failure = SelectionFailure {
            error: "503".into(),
            actual: Some("a".into()),
        };
        let update = choices
            .finish(next, Err(failure), &mut proxies, &mut prefs)
            .unwrap();
        assert_eq!(update.error.as_deref(), Some("503"));
        assert!(!update.save);
        assert_eq!(choices.pending("g"), None);
        assert_eq!(proxies.groups[0].now, "a");
        assert_eq!(prefs.selected_proxies["g"], "b");
    }

    #[test]
    fn late_completion_does_not_consume_new_sessions_pending_choice() {
        let mut choices = Selections::default();
        let mut prefs = Preferences::default();
        let mut proxies = ProxiesSnapshot::default();
        let old = choices.begin("g".into(), "stale".into()).unwrap();
        choices.reset();
        let new = choices.begin("g".into(), "current".into()).unwrap();
        assert!(choices
            .finish(old, Ok(()), &mut proxies, &mut prefs)
            .is_none());
        assert!(prefs.selected_proxies.is_empty());
        assert_eq!(choices.pending("g"), Some("current"));
        assert!(
            choices
                .finish(new, Ok(()), &mut proxies, &mut prefs)
                .unwrap()
                .save
        );
        assert_eq!(prefs.selected_proxies["g"], "current");
    }
}

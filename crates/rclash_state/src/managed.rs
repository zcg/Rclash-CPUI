//! Lifecycle of the host's local core. No controller URL, remote endpoint or
//! window lifetime participates in deciding whether traffic is taken over.
use futures::{future::BoxFuture, stream::BoxStream};
use rclash_core::{buffers::redact_secrets, models::TrafficTakeover, CoreError};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LocalStatus {
    #[default]
    Unknown,
    Stopped,
    PermissionRequired,
    Running(TrafficTakeover),
}

impl LocalStatus {
    pub fn connected(self) -> bool {
        matches!(self, Self::Running(t) if t.system_proxy || t.tun)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostCommand {
    Query,
    Start(String),
    Apply(String),
    Stop,
    SystemProxy(bool),
    Tunnel(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostEvent {
    Changed,
    PermissionRevoked,
    Exited,
    Unreachable,
}

/// A host resolves the profile ID in its private storage, validates the merged
/// candidate and waits for application acknowledgement. Dropping the client
/// or its event subscription must not stop the system service.
pub trait ManagedHost: Send + Sync {
    /// Returns only the controller owned by this host. External controllers are never promoted.
    fn backend(&self) -> Option<std::sync::Arc<dyn rclash_core::traits::CoreBackend>> {
        None
    }
    fn set_system_proxy(&self, _enabled: bool) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async { Err(CoreError::Unsupported("System proxy".into())) })
    }
    fn set_tunnel(&self, _enabled: bool) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async { Err(CoreError::Unsupported("TUN".into())) })
    }
    fn start(&self, profile: String) -> BoxFuture<'_, Result<(), CoreError>>;
    fn apply(&self, profile: String) -> BoxFuture<'_, Result<(), CoreError>>;
    fn apply_candidate(
        &self,
        _profile: String,
        _yaml: String,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async {
            Err(CoreError::Unsupported(
                "Host cannot validate subscription candidates".into(),
            ))
        })
    }
    /// Validate and apply YAML with profile overrides already merged. The host
    /// still owns engine checks, runtime settings, acknowledgement and rollback.
    fn apply_chain_config(
        &self,
        _profile: String,
        _yaml: String,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async {
            Err(CoreError::Unsupported(
                "Host cannot apply managed proxy chains".into(),
            ))
        })
    }
    fn stop(&self) -> BoxFuture<'_, Result<(), CoreError>>;
    /// Only report takeover flags confirmed by the OS.
    fn status(&self) -> BoxFuture<'_, Result<LocalStatus, CoreError>>;
    fn events(&self) -> BoxStream<'static, HostEvent>;
}

#[derive(Default)]
pub struct LocalSession {
    status: LocalStatus,
    pending: Option<(u64, HostCommand)>,
    revision: u64,
    query_again: bool,
    error: Option<String>,
}

pub struct LocalRequest {
    revision: u64,
    command: HostCommand,
}

pub struct LocalResponse {
    revision: u64,
    status: LocalStatus,
    error: Option<String>,
}

impl LocalResponse {
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

impl LocalRequest {
    pub fn command(&self) -> &HostCommand {
        &self.command
    }

    pub async fn execute(self, host: &dyn ManagedHost) -> LocalResponse {
        let action = match self.command {
            HostCommand::Query => Ok(()),
            HostCommand::Start(id) => host.start(id).await,
            HostCommand::Apply(id) => host.apply(id).await,
            HostCommand::SystemProxy(enabled) => host.set_system_proxy(enabled).await,
            HostCommand::Tunnel(enabled) => host.set_tunnel(enabled).await,
            HostCommand::Stop => host.stop().await,
        };
        // Even a failed operation may have partially changed the OS state.
        let observed = host.status().await;
        let (status, query_error) = match observed {
            Ok(status) => (status, None),
            Err(err) => (LocalStatus::Unknown, Some(err)),
        };
        LocalResponse {
            revision: self.revision,
            status,
            error: action
                .err()
                .or(query_error)
                .map(|err| redact_secrets(&err.to_string())),
        }
    }
}

impl LocalSession {
    pub fn status(&self) -> LocalStatus {
        self.status
    }
    pub fn pending_command(&self) -> Option<&HostCommand> {
        self.pending.as_ref().map(|(_, command)| command)
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn begin(&mut self, command: HostCommand) -> Option<LocalRequest> {
        if self.busy() {
            self.query_again |= matches!(command, HostCommand::Query);
            return None;
        }
        let allowed = match &command {
            HostCommand::Query => true,
            HostCommand::Start(id) => {
                !id.is_empty()
                    && matches!(
                        self.status,
                        LocalStatus::Stopped | LocalStatus::PermissionRequired
                    )
            }
            HostCommand::Apply(id) => {
                !id.is_empty() && matches!(self.status, LocalStatus::Running(_))
            }
            HostCommand::Stop | HostCommand::SystemProxy(_) | HostCommand::Tunnel(_) => {
                matches!(self.status, LocalStatus::Running(_))
            }
        };
        if !allowed {
            return None;
        }
        self.revision = self.revision.wrapping_add(1);
        self.pending = Some((self.revision, command.clone()));
        self.error = None;
        Some(LocalRequest {
            revision: self.revision,
            command,
        })
    }

    pub fn finish(&mut self, response: LocalResponse) -> Option<LocalRequest> {
        if self.pending.as_ref().map(|(rev, _)| *rev) != Some(response.revision) {
            return None;
        }
        self.pending = None;
        if self.revision == response.revision {
            self.status = response.status;
            self.error = response.error;
        }
        if std::mem::take(&mut self.query_again) {
            self.begin(HostCommand::Query)
        } else {
            None
        }
    }

    pub fn event(&mut self, event: HostEvent) -> Option<LocalRequest> {
        self.revision = self.revision.wrapping_add(1);
        self.error = None;
        self.query_again = false;
        self.status = match event {
            HostEvent::PermissionRevoked => LocalStatus::PermissionRequired,
            HostEvent::Exited => LocalStatus::Stopped,
            HostEvent::Unreachable | HostEvent::Changed => LocalStatus::Unknown,
        };
        if event == HostEvent::Changed {
            // A host event supersedes an in-flight query. Clear its marker so
            // the fresh query can start immediately and late results stay stale.
            self.pending = None;
            return self.begin(HostCommand::Query);
        }
        // The host has gone away or revoked authorization. Never let a late
        // acknowledgement from that session restore a connected indicator.
        self.pending = None;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::executor::block_on;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Host {
        calls: Mutex<Vec<HostCommand>>,
        observed: Mutex<LocalStatus>,
    }

    impl ManagedHost for Host {
        fn start(&self, profile: String) -> BoxFuture<'_, Result<(), CoreError>> {
            self.calls.lock().unwrap().push(HostCommand::Start(profile));
            Box::pin(async {
                if *self.observed.lock().unwrap() == LocalStatus::PermissionRequired {
                    Err(CoreError::Privilege("Cancelled".into()))
                } else {
                    Ok(())
                }
            })
        }
        fn apply(&self, profile: String) -> BoxFuture<'_, Result<(), CoreError>> {
            self.calls.lock().unwrap().push(HostCommand::Apply(profile));
            Box::pin(async { Ok(()) })
        }
        fn stop(&self) -> BoxFuture<'_, Result<(), CoreError>> {
            self.calls.lock().unwrap().push(HostCommand::Stop);
            Box::pin(async { Ok(()) })
        }
        fn status(&self) -> BoxFuture<'_, Result<LocalStatus, CoreError>> {
            let status = *self.observed.lock().unwrap();
            Box::pin(async move {
                if status == LocalStatus::Unknown {
                    Err(CoreError::Transport("offline".into()))
                } else {
                    Ok(status)
                }
            })
        }
        fn events(&self) -> BoxStream<'static, HostEvent> {
            Box::pin(futures::stream::pending())
        }
    }

    fn issue(session: &mut LocalSession, host: &Host, command: HostCommand, status: LocalStatus) {
        *host.observed.lock().unwrap() = status;
        let request = session.begin(command.clone()).unwrap();
        if command != HostCommand::Query {
            assert!(session.begin(command).is_none());
        }
        assert!(session.finish(block_on(request.execute(host))).is_none());
    }

    #[test]
    fn cancellation_retry_takeover_and_stop_follow_the_system() {
        let mut session = LocalSession::default();
        let host = Host::default();
        let start = HostCommand::Start("profile".into());
        assert!(session.begin(start.clone()).is_none());
        issue(
            &mut session,
            &host,
            HostCommand::Query,
            LocalStatus::Stopped,
        );
        issue(
            &mut session,
            &host,
            start.clone(),
            LocalStatus::PermissionRequired,
        );
        assert!(session.error().is_some());
        assert!(!session.status().connected());
        issue(
            &mut session,
            &host,
            start,
            LocalStatus::Running(Default::default()),
        );
        assert!(!session.status().connected());
        let vpn = LocalStatus::Running(TrafficTakeover {
            tun: true,
            system_proxy: false,
        });
        issue(
            &mut session,
            &host,
            HostCommand::Apply("profile".into()),
            vpn,
        );
        assert!(session.status().connected());
        issue(&mut session, &host, HostCommand::Stop, LocalStatus::Unknown);
        assert_eq!(session.status(), LocalStatus::Unknown);
        assert!(!session.status().connected());
        assert_eq!(host.calls.lock().unwrap().len(), 4);
    }

    #[test]
    fn host_exit_revocation_and_reconnect_invalidate_old_observations() {
        let mut session = LocalSession::default();
        let host = Host::default();
        let vpn = LocalStatus::Running(TrafficTakeover {
            tun: true,
            system_proxy: false,
        });
        *host.observed.lock().unwrap() = vpn;
        let late = block_on(session.begin(HostCommand::Query).unwrap().execute(&host));
        session.event(HostEvent::Exited);
        let reconnect = session.event(HostEvent::Changed).unwrap();
        session.finish(late);
        assert!(session.busy());
        assert!(!session.status().connected());
        session.finish(block_on(reconnect.execute(&host)));
        assert!(session.status().connected());
        let late = block_on(session.begin(HostCommand::Query).unwrap().execute(&host));
        session.event(HostEvent::PermissionRevoked);
        session.finish(late);
        assert_eq!(session.status(), LocalStatus::PermissionRequired);
        assert!(!session.status().connected());
    }

    #[test]
    fn changed_event_replaces_an_in_flight_query() {
        let mut session = LocalSession::default();
        let host = Host::default();
        *host.observed.lock().unwrap() = LocalStatus::Stopped;
        let late = session.begin(HostCommand::Query).unwrap();

        let fresh = session.event(HostEvent::Changed).unwrap();
        assert!(session.busy());
        session.finish(block_on(late.execute(&host)));
        assert!(session.busy());
        assert_eq!(session.status(), LocalStatus::Unknown);

        *host.observed.lock().unwrap() = LocalStatus::Running(TrafficTakeover {
            tun: true,
            system_proxy: false,
        });
        session.finish(block_on(fresh.execute(&host)));
        assert!(session.status().connected());
    }
}

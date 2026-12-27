//! Macro defining `CoreBackend` Tailscale methods for `forward_core_backend!` implementations.

macro_rules! ts_methods {
    ($self:ident) => {
        fn tailscale_status(&self) -> futures::future::BoxFuture<'_, Result<rclash_core::config::TailscaleStatus, rclash_core::CoreError>> {
            Box::pin(async { Err(rclash_core::CoreError::Unsupported("tailscale unsupported".into())) })
        }
        fn tailscale_watch(&self) -> futures::stream::BoxStream<'static, rclash_core::config::TailscaleStatus> {
            Box::pin(futures::stream::empty())
        }
        fn tailscale_login(&self) -> futures::future::BoxFuture<'_, Result<(), rclash_core::CoreError>> {
            Box::pin(async { Err(rclash_core::CoreError::Unsupported("tailscale unsupported".into())) })
        }
        fn tailscale_logout(&self) -> futures::future::BoxFuture<'_, Result<(), rclash_core::CoreError>> {
            Box::pin(async { Err(rclash_core::CoreError::Unsupported("tailscale unsupported".into())) })
        }
        fn tailscale_ping(&self, _addr: String) -> futures::future::BoxFuture<'_, Result<(u64, String, String), rclash_core::CoreError>> {
            Box::pin(async { Err(rclash_core::CoreError::Unsupported("tailscale unsupported".into())) })
        }
        fn tailscale_apply_prefs(&self, _prefs: rclash_core::config::TailscalePreferences) -> futures::future::BoxFuture<'_, Result<(), rclash_core::CoreError>> {
            Box::pin(async { Err(rclash_core::CoreError::Unsupported("tailscale unsupported".into())) })
        }
    };
    ($self:ident, ts_managed) => {
        fn tailscale_status(&self) -> futures::future::BoxFuture<'_, Result<rclash_core::config::TailscaleStatus, rclash_core::CoreError>> {
            self.ts_status_inner()
        }
        fn tailscale_watch(&self) -> futures::stream::BoxStream<'static, rclash_core::config::TailscaleStatus> {
            self.ts_watch_stream()
        }
        fn tailscale_login(&self) -> futures::future::BoxFuture<'_, Result<(), rclash_core::CoreError>> {
            self.ts_simple_action("mesh.login")
        }
        fn tailscale_logout(&self) -> futures::future::BoxFuture<'_, Result<(), rclash_core::CoreError>> {
            self.ts_simple_action("mesh.logout")
        }
        fn tailscale_ping(&self, addr: String) -> futures::future::BoxFuture<'_, Result<(u64, String, String), rclash_core::CoreError>> {
            self.ts_ping_inner(addr)
        }
        fn tailscale_apply_prefs(&self, prefs: rclash_core::config::TailscalePreferences) -> futures::future::BoxFuture<'_, Result<(), rclash_core::CoreError>> {
            self.ts_apply_prefs_inner(prefs)
        }
    };
}

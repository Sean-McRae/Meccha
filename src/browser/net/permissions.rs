//! browser-use's `PermissionsWatchdog` (spec Part F §3.7).
//!
//! On connect it grants the profile's permissions to every origin with one
//! `Browser.grantPermissions` (no `origin`). Pyris keeps browser-use's
//! default list. The WP0 launch sequence already sends exactly this grant
//! at the moment browser-use does (before the first tab is used), so
//! `net::on_session_start` does not send it a second time; this module
//! keeps the list and the call for anything that needs to re-grant (a
//! profile with its own list, or a reconnect).

use super::super::session::BrowserInstance;
use serde_json::json;

/// `BrowserProfile.permissions` default.
pub const DEFAULT_PERMISSIONS: [&str; 2] = ["clipboardReadWrite", "notifications"];

/// pyris engine: `PermissionsWatchdog.on_BrowserConnectedEvent`. Never
/// fails: an error is logged, as browser-use does.
pub async fn grant_permissions(instance: &BrowserInstance, permissions: &[&str]) {
    if permissions.is_empty() {
        return;
    }
    if let Err(e) = instance
        .cdp()
        .send(
            "Browser.grantPermissions",
            json!({"permissions": permissions}),
            None,
        )
        .await
    {
        log::error!("browser: Failed to grant permissions: {e}");
    }
}

/// The default grant ([`DEFAULT_PERMISSIONS`]).
pub async fn grant_default(instance: &BrowserInstance) {
    grant_permissions(instance, &DEFAULT_PERMISSIONS).await;
}

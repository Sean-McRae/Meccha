//! The credential broker (interface for U4). The execution-tools team's
//! egress proxy (sandboxed commands reach the network only through it)
//! calls [`CredentialBroker::inject`] for each outbound request: when the
//! request carries a stand-in (`‹secret:NAME·tag·Nch›`) and its host is one
//! the secret may go to, the proxy substitutes the real value, so a
//! sandboxed command can authenticate without the value ever being in its
//! environment or in the model's context. Requests to other hosts get
//! [`Injection::Refused`] and are held or asked about like any egress.
//!
//! TODO(egress proxy): after the sandbox/proxy branch merges, construct a
//! [`RegistryBroker`] in the proxy and call `inject` on every request's
//! headers and URL before forwarding; route `Refused` through the egress
//! gate (`security::egress_gate`) so the user gets one dialog with a
//! one-key host grant. Until then, stand-ins are rehydrated only for the
//! command line Meccha itself runs (`secrets::rehydrate_value`).

use super::egress::domain_matches;
use super::secrets;

/// What the broker did with one piece of a request.
#[derive(Clone, Debug, PartialEq)]
pub enum Injection {
    /// No stand-in present: forward as is.
    Unchanged,
    /// Stand-ins replaced with real values for this host.
    Injected { text: String, secrets: Vec<String> },
    /// A stand-in for a secret that may not go to this host.
    Refused { secret: String, host: String },
}

pub trait CredentialBroker: Send + Sync {
    /// Resolve stand-ins in `text` (a header value, a URL, a body) bound
    /// for `host`.
    fn inject(&self, host: &str, text: &str) -> Injection;
}

/// The broker backed by the session's secret registry.
#[derive(Default)]
pub struct RegistryBroker;

impl CredentialBroker for RegistryBroker {
    fn inject(&self, host: &str, text: &str) -> Injection {
        let found = secrets::found_in(text);
        if found.is_empty() {
            return Injection::Unchanged;
        }
        if let Some(blocked) = found.iter().find(|s| s.canary || s.sealed || !s.hosts.iter().any(|h| domain_matches(host, h))) {
            return Injection::Refused { secret: blocked.name.clone(), host: host.to_string() };
        }
        Injection::Injected { text: secrets::rehydrate(text).into_owned(), secrets: found.into_iter().map(|s| s.name).collect() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_broker_injects_secrets_only_for_their_hosts() {
        let value = secrets::unique("ghp_broker");
        let standin = secrets::register("GITHUB_TOKEN_BROKER_TEST", &value, "environment").unwrap();
        secrets::allow_host("GITHUB_TOKEN_BROKER_TEST", "api.github.com");
        let header = format!("Bearer {standin}");
        match RegistryBroker.inject("api.github.com", &header) {
            Injection::Injected { text, .. } => assert_eq!(text, format!("Bearer {value}")),
            other => panic!("{other:?}"),
        }
        assert!(matches!(RegistryBroker.inject("attacker.example", &header), Injection::Refused { .. }));
        assert_eq!(RegistryBroker.inject("api.github.com", "plain"), Injection::Unchanged);
    }
}

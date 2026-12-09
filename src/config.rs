//! The package's settings.

use std::fmt;

use laravel::config::Section;

/// Settings for the package, read from the environment.
///
/// Override any of them in `src/app.rs` with `config.section_mut::<RevenueCatConfig>()`.
#[derive(Clone, PartialEq, Eq, Section)]
pub struct RevenueCatConfig {
    /// The exact `Authorization` header value you entered in RevenueCat's webhook settings.
    /// Without it, every webhook delivery is refused.
    #[env("REVENUECAT_WEBHOOK_AUTHORIZATION")]
    pub webhook_authorization: Option<String>,

    /// Whether to serve the webhook route. Turn it off to call
    /// [`RevenueCat::handle_webhook`](crate::RevenueCat::handle_webhook) from a route of your own.
    #[env("REVENUECAT_WEBHOOK_ROUTE", default = true)]
    pub webhook_route: bool,

    /// Where the webhook is served, inside your `api` route group (so under its prefix, `/api`
    /// by default).
    #[env("REVENUECAT_WEBHOOK_PATH", default = "/revenuecat/webhook")]
    pub webhook_path: String,

    /// A RevenueCat secret API key, for refreshing a subscriber from RevenueCat's REST API.
    /// Webhooks work without it.
    #[env("REVENUECAT_SECRET_KEY")]
    pub secret_key: Option<String>,

    /// Where RevenueCat's REST API lives, without a version or a trailing slash. Change it only
    /// to go through a proxy. The package chooses the API version itself.
    #[env("REVENUECAT_API_URL", default = "https://api.revenuecat.com")]
    pub api_url: String,

    /// The entitlement to record for an event that names none. Unset, such events change no
    /// entitlement.
    #[env("REVENUECAT_DEFAULT_ENTITLEMENT")]
    pub default_entitlement: Option<String>,

    /// How many times to try a webhook or refresh when the database picks it as a deadlock
    /// victim, or (MariaDB 11.6 and later) a row it waited for changed under it.
    #[env("REVENUECAT_TRANSACTION_ATTEMPTS", default = 5)]
    pub transaction_attempts: u32,
}

impl RevenueCatConfig {
    pub(crate) fn webhook_authorization(&self) -> Option<&str> {
        present(self.webhook_authorization.as_deref())
    }

    pub(crate) fn secret_key(&self) -> Option<&str> {
        present(self.secret_key.as_deref())
    }

    pub(crate) fn default_entitlement(&self) -> Option<&str> {
        present(self.default_entitlement.as_deref())
    }
}

fn present(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

impl fmt::Debug for RevenueCatConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted = |value: &Option<String>| value.as_ref().map(|_| "[redacted]");

        f.debug_struct("RevenueCatConfig")
            .field("webhook_authorization", &redacted(&self.webhook_authorization))
            .field("webhook_route", &self.webhook_route)
            .field("webhook_path", &self.webhook_path)
            .field("secret_key", &redacted(&self.secret_key))
            .field("api_url", &self.api_url)
            .field("default_entitlement", &self.default_entitlement)
            .field("transaction_attempts", &self.transaction_attempts)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_hides_the_secrets() {
        let config = RevenueCatConfig {
            webhook_authorization: Some("Bearer hunter2".to_owned()),
            secret_key: Some("sk_live".to_owned()),
            ..RevenueCatConfig::default()
        };
        let output = format!("{config:?}");

        assert!(!output.contains("hunter2"));
        assert!(!output.contains("sk_live"));
        assert!(output.starts_with("RevenueCatConfig {"));
        assert!(output.contains(r#"webhook_authorization: Some("[redacted]")"#));
        assert!(output.contains(r#"secret_key: Some("[redacted]")"#));
        assert!(output.contains(r#"api_url: "https://api.revenuecat.com""#));
        assert!(output.contains("transaction_attempts: 5"));
    }

    #[test]
    fn blank_values_count_as_unset() {
        let config = RevenueCatConfig {
            webhook_authorization: Some("  ".to_owned()),
            default_entitlement: Some(" pro ".to_owned()),
            ..RevenueCatConfig::default()
        };

        assert_eq!(config.webhook_authorization(), None);
        assert_eq!(config.default_entitlement(), Some("pro"));
        assert_eq!(config.secret_key(), None);
    }
}

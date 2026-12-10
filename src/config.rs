//! The package's settings.

use std::fmt;

use laravel::config::Section;

use crate::names::Environment;

/// Settings for the package, read from the environment.
///
/// Override any of them in `src/app.rs` with `config.section_mut::<RevenueCatConfig>()`.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq, Section)]
// Each is a setting of its own, read from its own environment variable.
#[allow(clippy::struct_excessive_bools)]
pub struct RevenueCatConfig {
    /// The exact `Authorization` header value you entered in RevenueCat's webhook settings, at
    /// least [`MIN_WEBHOOK_AUTHORIZATION`](Self::MIN_WEBHOOK_AUTHORIZATION) characters long. Without
    /// it, every webhook delivery is refused. A shorter one stops the application from booting.
    #[env("REVENUECAT_WEBHOOK_AUTHORIZATION")]
    pub webhook_authorization: Option<String>,

    /// The value the header had before you changed it, accepted as well. Set it while you rotate
    /// the header, so deliveries are accepted whichever value RevenueCat is sending, and unset it
    /// afterwards. The same length rule applies.
    #[env("REVENUECAT_WEBHOOK_AUTHORIZATION_PREVIOUS")]
    pub webhook_authorization_previous: Option<String>,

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
    /// to go through a proxy. The package chooses the API version itself. It must begin with
    /// `https://`, or with `http://` where `APP_ENV` isn't `production`; anything else stops the
    /// application from booting.
    #[env("REVENUECAT_API_URL", default = "https://api.revenuecat.com")]
    pub api_url: String,

    /// The entitlement to record for an event that names none. Unset, such events change no
    /// entitlement.
    #[env("REVENUECAT_DEFAULT_ENTITLEMENT")]
    pub default_entitlement: Option<String>,

    /// The store environments whose purchases grant access, separated by commas: `PRODUCTION`,
    /// `SANDBOX`, or both. Events from any other environment are recorded but not applied, so
    /// `revenuecat:replay` can apply them if you change this later. Unset, the provider chooses
    /// `PRODUCTION` when `APP_ENV` is `production`, and both everywhere else; a service built with
    /// [`RevenueCat::new`](crate::RevenueCat::new) accepts only `PRODUCTION`. A setting that
    /// can't be read accepts nothing.
    #[env("REVENUECAT_ENVIRONMENTS")]
    pub environments: Option<String>,

    /// Whether a billing grace period keeps access past the expiry: RevenueCat gives its end while
    /// a store retries a failed renewal. Turned off, access ends at the expiry.
    #[env("REVENUECAT_GRACE_PERIODS", default = true)]
    pub grace_periods: bool,

    /// Whether recorded events keep the `subscriber_attributes` RevenueCat sends with them, which
    /// can hold email addresses, phone numbers and device ids. Listeners get them with the
    /// delivery either way; an event `revenuecat:replay` applies later has them only when kept.
    #[env("REVENUECAT_KEEP_SUBSCRIBER_ATTRIBUTES", default = false)]
    pub keep_subscriber_attributes: bool,

    /// Whether the provider schedules `revenuecat:prune` daily.
    #[env("REVENUECAT_PRUNE", default = true)]
    pub prune: bool,

    /// How many times to try a webhook or refresh when the database picks it as a deadlock
    /// victim, or (MariaDB 11.6 and later) a row it waited for changed under it.
    #[env("REVENUECAT_TRANSACTION_ATTEMPTS", default = 5)]
    pub transaction_attempts: u32,
}

impl RevenueCatConfig {
    /// The fewest characters `REVENUECAT_WEBHOOK_AUTHORIZATION` may have.
    pub const MIN_WEBHOOK_AUTHORIZATION: usize = 32;

    pub(crate) fn webhook_authorization(&self) -> Option<&str> {
        present(self.webhook_authorization.as_deref())
            .filter(|value| value.chars().count() >= Self::MIN_WEBHOOK_AUTHORIZATION)
    }

    pub(crate) fn weak_webhook_authorization(&self) -> bool {
        present(self.webhook_authorization.as_deref()).is_some() && self.webhook_authorization().is_none()
    }

    fn webhook_authorization_previous(&self) -> Option<&str> {
        present(self.webhook_authorization_previous.as_deref())
            .filter(|value| value.chars().count() >= Self::MIN_WEBHOOK_AUTHORIZATION)
    }

    /// Every header value a delivery may carry: the current one, and the previous one while it
    /// is set.
    pub(crate) fn webhook_authorizations(&self) -> impl Iterator<Item = &str> {
        self.webhook_authorization()
            .into_iter()
            .chain(self.webhook_authorization_previous())
    }

    /// The API URL's scheme, in lower case, when it is one the package uses.
    fn api_scheme(&self) -> Option<&'static str> {
        let url = self.api_url.trim().to_ascii_lowercase();

        ["https", "http"]
            .into_iter()
            .find(|scheme| url.strip_prefix(scheme).is_some_and(|rest| rest.starts_with("://")))
    }

    /// The environments accepted when `REVENUECAT_ENVIRONMENTS` isn't set, for an application
    /// running in production or not.
    pub(crate) fn default_environments(production: bool) -> &'static str {
        if production { "PRODUCTION" } else { "PRODUCTION,SANDBOX" }
    }

    /// The environments `REVENUECAT_ENVIRONMENTS` lists, `PRODUCTION` when it isn't set. Fails
    /// with a message when it names anything else, or nothing.
    pub fn environments(&self) -> Result<Vec<Environment>, String> {
        let setting = present(self.environments.as_deref()).unwrap_or("PRODUCTION");
        let mut environments = Vec::new();
        for name in setting.split(',').map(str::trim).filter(|name| !name.is_empty()) {
            let environment = Environment::from_name(name);
            if matches!(environment, Environment::Other(_)) {
                return Err(format!(
                    "REVENUECAT_ENVIRONMENTS names `{name}`, which is not PRODUCTION or SANDBOX."
                ));
            }
            if !environments.contains(&environment) {
                environments.push(environment);
            }
        }
        if environments.is_empty() {
            return Err("REVENUECAT_ENVIRONMENTS names no environment. Use PRODUCTION, SANDBOX or both.".to_owned());
        }

        Ok(environments)
    }

    /// What is wrong with the settings, if anything: a short webhook authorization, an
    /// environment that doesn't exist, or a default entitlement too long to store.
    pub(crate) fn problem(&self) -> Option<String> {
        if self.weak_webhook_authorization() {
            return Some(format!(
                "REVENUECAT_WEBHOOK_AUTHORIZATION must be at least {} characters. Generate one with `openssl rand -hex 32`.",
                Self::MIN_WEBHOOK_AUTHORIZATION
            ));
        }
        if present(self.webhook_authorization_previous.as_deref()).is_some()
            && self.webhook_authorization_previous().is_none()
        {
            return Some(format!(
                "REVENUECAT_WEBHOOK_AUTHORIZATION_PREVIOUS must be at least {} characters, or unset.",
                Self::MIN_WEBHOOK_AUTHORIZATION
            ));
        }
        if let Err(problem) = self.environments() {
            return Some(problem);
        }
        if self.api_scheme().is_none() {
            return Some("REVENUECAT_API_URL must begin with https:// (or http:// outside production).".to_owned());
        }
        if self
            .default_entitlement()
            .is_some_and(|entitlement| !crate::lengths::fits(entitlement, crate::lengths::ID))
        {
            return Some(format!(
                "REVENUECAT_DEFAULT_ENTITLEMENT is longer than {} characters.",
                crate::lengths::ID
            ));
        }

        None
    }

    /// What is wrong with the settings for an application in production, beyond
    /// [`problem`](Self::problem): no webhook authorization while the route is served, or an API
    /// URL that isn't `https://`.
    pub(crate) fn problem_in_production(&self) -> Option<String> {
        if self.webhook_route && self.webhook_authorization().is_none() {
            return Some(
                "REVENUECAT_WEBHOOK_AUTHORIZATION is not set, so every webhook delivery would be refused. Set it, or set REVENUECAT_WEBHOOK_ROUTE=false to serve no webhook."
                    .to_owned(),
            );
        }
        if self.api_scheme() != Some("https") {
            return Some("REVENUECAT_API_URL must begin with https:// in production.".to_owned());
        }

        None
    }

    pub(crate) fn secret_key(&self) -> Option<&str> {
        present(self.secret_key.as_deref())
    }

    pub(crate) fn default_entitlement(&self) -> Option<&str> {
        present(self.default_entitlement.as_deref())
    }
}

/// The store environments whose purchases grant access, read from the settings once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Accepted(Vec<Environment>);

impl Accepted {
    /// The environments these settings accept, or none when the setting can't be read.
    pub(crate) fn by(config: &RevenueCatConfig) -> Self {
        Self(config.environments().unwrap_or_default())
    }

    /// Whether purchases in this store environment grant access. One that isn't given is
    /// accepted here; [`unnamed`](Self::unnamed) says whether a purchase without one may grant
    /// access.
    pub(crate) fn environment(&self, environment: Option<&Environment>) -> bool {
        environment.is_none_or(|environment| self.0.contains(environment))
    }

    /// Whether a purchase that doesn't say which environment it is from grants access: only when
    /// every environment does.
    pub(crate) fn unnamed(&self) -> bool {
        Environment::ALL.iter().all(|environment| self.0.contains(environment))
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
            .field(
                "webhook_authorization_previous",
                &redacted(&self.webhook_authorization_previous),
            )
            .field("webhook_route", &self.webhook_route)
            .field("webhook_path", &self.webhook_path)
            .field("secret_key", &redacted(&self.secret_key))
            .field("api_url", &self.api_url)
            .field("default_entitlement", &self.default_entitlement)
            .field("environments", &self.environments)
            .field("grace_periods", &self.grace_periods)
            .field("keep_subscriber_attributes", &self.keep_subscriber_attributes)
            .field("prune", &self.prune)
            .field("transaction_attempts", &self.transaction_attempts)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepted(config: &RevenueCatConfig) -> Accepted {
        Accepted::by(config)
    }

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
        assert!(output.contains("grace_periods: true"));
    }

    #[test]
    fn a_short_authorization_counts_as_unset() {
        let short = RevenueCatConfig {
            webhook_authorization: Some(format!("{} ", "x".repeat(31))),
            ..RevenueCatConfig::default()
        };
        let long = RevenueCatConfig {
            webhook_authorization: Some("x".repeat(32)),
            ..RevenueCatConfig::default()
        };

        assert_eq!(short.webhook_authorization(), None);
        assert!(short.weak_webhook_authorization());
        assert_eq!(long.webhook_authorization(), Some("x".repeat(32).as_str()));
        assert!(!long.weak_webhook_authorization());
        assert!(!RevenueCatConfig::default().weak_webhook_authorization());
    }

    #[test]
    fn only_listed_environments_are_accepted() {
        let production = RevenueCatConfig::default();
        let both = RevenueCatConfig {
            environments: Some("PRODUCTION, sandbox".to_owned()),
            ..RevenueCatConfig::default()
        };

        assert!(accepted(&production).environment(Some(&Environment::from_name("PRODUCTION"))));
        assert!(!accepted(&production).environment(Some(&Environment::from_name("SANDBOX"))));
        assert!(accepted(&production).environment(None));
        assert!(accepted(&both).environment(Some(&Environment::from_name("SANDBOX"))));
        assert!(!accepted(&both).environment(Some(&Environment::from_name("STAGING"))));
    }

    #[test]
    fn environments_are_read_by_name_in_any_case() {
        assert_eq!(Environment::from_name(" production "), Environment::Production);
        assert_eq!(Environment::from_name("Sandbox"), Environment::Sandbox);
        assert_eq!(
            Environment::from_name("STAGING"),
            Environment::Other("STAGING".to_owned())
        );
        assert_eq!(Environment::from_name(""), Environment::Other(String::new()));
        assert_eq!(Environment::Production.as_str(), "PRODUCTION");
        assert_eq!(Environment::Sandbox.as_str(), "SANDBOX");
    }

    #[test]
    fn the_setting_lists_environments_or_says_what_is_wrong() {
        let with = |setting: Option<&str>| RevenueCatConfig {
            environments: setting.map(str::to_owned),
            ..RevenueCatConfig::default()
        };

        assert_eq!(with(None).environments(), Ok(vec![Environment::Production]));
        assert_eq!(with(Some("  ")).environments(), Ok(vec![Environment::Production]));
        assert_eq!(
            with(Some("sandbox, PRODUCTION,sandbox,")).environments(),
            Ok(vec![Environment::Sandbox, Environment::Production])
        );
        assert!(
            with(Some("PRODUCTION,STAGING"))
                .environments()
                .unwrap_err()
                .contains("`STAGING`")
        );
        assert!(with(Some(",")).environments().unwrap_err().contains("no environment"));
    }

    #[test]
    fn a_purchase_without_an_environment_counts_only_where_every_environment_does() {
        let with = |setting: &str| RevenueCatConfig {
            environments: Some(setting.to_owned()),
            ..RevenueCatConfig::default()
        };

        assert!(!accepted(&RevenueCatConfig::default()).unnamed());
        assert!(!accepted(&with("PRODUCTION")).unnamed());
        assert!(!accepted(&with("SANDBOX")).unnamed());
        assert!(accepted(&with("SANDBOX,production")).unnamed());
        assert!(!accepted(&with("PRODUCTION,STAGING")).unnamed());
        // A setting that can't be read accepts nothing.
        assert!(!accepted(&with("PRODUCTION,STAGING")).environment(Some(&Environment::from_name("production"))));
        assert!(!accepted(&with("PRODUCTION,STAGING")).environment(Some(&Environment::from_name("STAGING"))));
        assert!(accepted(&with("SANDBOX")).environment(Some(&Environment::from_name("SANDBOX"))));
        assert!(!accepted(&with("SANDBOX")).environment(Some(&Environment::from_name("PRODUCTION"))));
    }

    #[test]
    fn sandbox_purchases_count_by_default_outside_production() {
        let config = |production| RevenueCatConfig {
            environments: Some(RevenueCatConfig::default_environments(production).to_owned()),
            ..RevenueCatConfig::default()
        };

        assert!(!accepted(&config(true)).environment(Some(&Environment::from_name("SANDBOX"))));
        assert!(accepted(&config(false)).environment(Some(&Environment::from_name("SANDBOX"))));
        assert!(accepted(&config(false)).environment(Some(&Environment::from_name("PRODUCTION"))));
    }

    proptest::proptest! {
        #[test]
        fn the_setting_accepts_exactly_the_environments_it_names(
            names in proptest::collection::vec(
                proptest::sample::select(vec!["PRODUCTION", "production", " Sandbox ", "SANDBOX", "STAGING", "PROD", ""]),
                0..5,
            ),
        ) {
            let config = RevenueCatConfig {
                environments: Some(names.join(",")),
                ..RevenueCatConfig::default()
            };
            let named = |environment: &Environment| {
                names.iter().any(|name| name.trim().eq_ignore_ascii_case(environment.as_str()))
            };
            let blank = names.iter().all(|name| name.is_empty());
            // An empty setting is the default.
            let production = named(&Environment::Production) || names.is_empty() || (blank && names.len() == 1);
            let sandbox = named(&Environment::Sandbox);
            let unknown = names
                .iter()
                .any(|name| !name.is_empty() && matches!(Environment::from_name(name), Environment::Other(_)));

            let readable = config.environments().is_ok();
            proptest::prop_assert_eq!(
                accepted(&config).environment(Some(&Environment::from_name("PRODUCTION"))),
                production && readable
            );
            proptest::prop_assert_eq!(
                accepted(&config).environment(Some(&Environment::from_name("sandbox"))),
                sandbox && readable
            );
            proptest::prop_assert!(!accepted(&config).environment(Some(&Environment::from_name("STAGING"))));
            proptest::prop_assert!(!accepted(&config).environment(Some(&Environment::from_name("PROD"))));
            proptest::prop_assert!(accepted(&config).environment(None));
            proptest::prop_assert_eq!(accepted(&config).unnamed(), production && sandbox && readable);
            match config.environments() {
                Ok(environments) => {
                    proptest::prop_assert!(!unknown);
                    proptest::prop_assert_eq!(environments.contains(&Environment::Production), production);
                    proptest::prop_assert_eq!(environments.contains(&Environment::Sandbox), sandbox);
                    proptest::prop_assert!(!environments.is_empty());
                }
                Err(_) => proptest::prop_assert!(unknown || !(production || sandbox)),
            }
        }
    }

    #[test]
    fn the_settings_say_what_is_wrong_with_them() {
        let with = |change: fn(&mut RevenueCatConfig)| {
            let mut config = RevenueCatConfig::default();
            change(&mut config);
            config.problem()
        };

        assert_eq!(with(|_| {}), None);
        assert!(
            with(|config| config.webhook_authorization = Some("short".to_owned()))
                .unwrap()
                .contains("at least 32 characters")
        );
        assert!(
            with(|config| config.environments = Some("PROD".to_owned()))
                .unwrap()
                .contains("`PROD`")
        );
        assert_eq!(with(|config| config.default_entitlement = Some("d".repeat(255))), None);
        assert_eq!(
            with(|config| config.default_entitlement = Some("d".repeat(256))).as_deref(),
            Some("REVENUECAT_DEFAULT_ENTITLEMENT is longer than 255 characters.")
        );
    }

    #[test]
    fn a_previous_authorization_must_be_as_long_as_the_current_one() {
        let with = |previous: &str| RevenueCatConfig {
            webhook_authorization: Some("x".repeat(32)),
            webhook_authorization_previous: Some(previous.to_owned()),
            ..RevenueCatConfig::default()
        };

        assert_eq!(with(&"y".repeat(32)).problem(), None);
        assert_eq!(with("  ").problem(), None);
        let problem = with(&"y".repeat(31)).problem().unwrap();
        assert!(
            problem.contains("REVENUECAT_WEBHOOK_AUTHORIZATION_PREVIOUS"),
            "{problem}"
        );
        assert_eq!(with(&"y".repeat(31)).webhook_authorizations().count(), 1);
        assert_eq!(with(&"y".repeat(32)).webhook_authorizations().count(), 2);
        assert_eq!(with(" ").webhook_authorizations().count(), 1);
    }

    #[test]
    fn the_api_url_must_be_a_web_address_and_https_in_production() {
        let with = |url: &str| RevenueCatConfig {
            webhook_authorization: Some("x".repeat(32)),
            api_url: url.to_owned(),
            ..RevenueCatConfig::default()
        };

        for url in ["https://api.revenuecat.com", " HTTPS://proxy.example/rc/ "] {
            assert_eq!(with(url).problem(), None, "{url}");
            assert_eq!(with(url).problem_in_production(), None, "{url}");
        }
        for url in ["http://localhost:8080", "http://proxy.internal"] {
            assert_eq!(with(url).problem(), None, "{url}");
            let problem = with(url).problem_in_production().unwrap();
            assert!(problem.contains("REVENUECAT_API_URL"), "{problem}");
        }
        for url in [
            "",
            "api.revenuecat.com",
            "ftp://api.revenuecat.com",
            "https//api.revenuecat.com",
        ] {
            let problem = with(url).problem().unwrap();
            assert!(problem.contains("REVENUECAT_API_URL"), "{url}: {problem}");
        }
    }

    #[test]
    fn production_needs_a_webhook_authorization_while_the_route_is_served() {
        let unset = RevenueCatConfig::default();
        let route_off = RevenueCatConfig {
            webhook_route: false,
            ..RevenueCatConfig::default()
        };
        let set = RevenueCatConfig {
            webhook_authorization: Some("x".repeat(32)),
            ..RevenueCatConfig::default()
        };

        assert_eq!(unset.problem(), None);
        let problem = unset.problem_in_production().unwrap();
        assert!(problem.contains("REVENUECAT_WEBHOOK_AUTHORIZATION"), "{problem}");
        assert!(problem.contains("REVENUECAT_WEBHOOK_ROUTE"), "{problem}");
        assert_eq!(route_off.problem_in_production(), None);
        assert_eq!(set.problem_in_production(), None);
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

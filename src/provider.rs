//! Wires the package into an application.

use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

use crate::config::RevenueCatConfig;
use crate::revenuecat::RevenueCat;
use crate::users::Users;

laravel::db::migrations!(fn migrations = "database/migrations");

/// Registers the package: its settings, the [`RevenueCat`] service, your [`Users`], the
/// `revenuecat_events` and `revenuecat_entitlements` migrations, the webhook route, and the
/// `revenuecat:refresh`, `revenuecat:replay` and `revenuecat:prune` commands.
///
/// It is built with the [`Users`] that say which of your users a RevenueCat customer is, so
/// every application chooses one:
///
/// ```
/// use revenuecat_for_laravel::{AppUserIdIsUserId, RevenueCatServiceProvider};
///
/// let provider = RevenueCatServiceProvider::new(AppUserIdIsUserId);
/// ```
///
/// There is no provider without them:
///
/// ```compile_fail
/// let provider = revenuecat_for_laravel::RevenueCatServiceProvider;
/// let _: &dyn std::any::Any = &provider;
/// ```
///
/// Booting fails when `REVENUECAT_WEBHOOK_AUTHORIZATION` is set but shorter than
/// [`RevenueCatConfig::MIN_WEBHOOK_AUTHORIZATION`], or when `REVENUECAT_ENVIRONMENTS` names
/// anything but `PRODUCTION` and `SANDBOX`, or when `REVENUECAT_DEFAULT_ENTITLEMENT` is longer than
/// 255 characters.
pub struct RevenueCatServiceProvider {
    users: Arc<dyn Users>,
}

impl RevenueCatServiceProvider {
    /// The provider, with the [`Users`] that map RevenueCat's app user ids to your users.
    /// [`AppUserIdIsUserId`](crate::AppUserIdIsUserId) is the one for applications whose mobile
    /// app logs in to RevenueCat with the user's id.
    pub fn new(users: impl Users) -> Self {
        Self { users: Arc::new(users) }
    }
}

impl ServiceProvider for RevenueCatServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);

        let production = config.app.env.is_production();
        let section = config.section_mut::<RevenueCatConfig>();
        if section.environments.is_none() {
            section.environments = Some(RevenueCatConfig::default_environments(production).to_owned());
        }
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        app.migrations().add(migrations());

        let users = Arc::clone(&self.users);
        app.singleton_as(move |_| {
            let users = Arc::clone(&users);
            async move { Ok(users) }
        });
        app.singleton(async |app| {
            let config = app.config().section::<RevenueCatConfig>().clone();
            let users = app.resolve::<dyn Users>().await?;
            Ok(RevenueCat::with_shared_users(config, users))
        });

        if app.config().section::<RevenueCatConfig>().prune {
            app.schedule().command("revenuecat:prune").daily();
        }

        let config = app.config().section::<RevenueCatConfig>();
        if config.webhook_route {
            let path = config.webhook_path.trim().to_owned();
            app.routing().api(move |route| {
                route.post(&path, crate::handlers::webhook);
            });
        }
    }

    fn boot(&self, app: &Container) -> impl Future<Output = laravel::Result<()>> + Send {
        let config = app.config().section::<RevenueCatConfig>();
        let production = app.config().app.env.is_production();
        let problem = config
            .problem()
            .or_else(|| production.then(|| config.problem_in_production()).flatten());

        async move {
            match problem {
                Some(problem) => Err(laravel::abort_with(500, format!("revenuecat-for-laravel: {problem}"))),
                None => Ok(()),
            }
        }
    }
}

//! Wires the package into an application.

use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::console::{Console, command};
use laravel::container::{Container, Inject, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::prelude::*;

use crate::config::RevenueCatConfig;
use crate::ids::UserId;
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
                route.post(&path, webhook);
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

/// `POST` from RevenueCat: checks the `Authorization` header, then records and applies the event.
/// Answers `{"status": "..."}` with 401, 400 or 200, as [`Handled::status`](crate::Handled::status)
/// says.
pub async fn webhook(revenuecat: Inject<RevenueCat>, request: Request) -> laravel::Result<Response> {
    let body = request.content().cloned().unwrap_or_default();
    let handled = revenuecat
        .handle_webhook(request.header("authorization"), &body)
        .await?;
    let status = StatusCode::from_u16(handled.status()).unwrap_or(StatusCode::OK);

    Ok((status, Json(serde_json::json!({ "status": handled.as_str() }))).into_response())
}

/// Refresh a user's entitlements from RevenueCat's REST API.
#[command("revenuecat:refresh")]
pub async fn refresh(
    console: &mut Console,
    revenuecat: Inject<RevenueCat>,
    /// Your user id.
    user: String,
) -> laravel::Result<()> {
    let entitlements = revenuecat.refresh(&UserId::new(user.as_str())).await?;
    let active = entitlements
        .iter()
        .filter(|entitlement| revenuecat.grants_access(entitlement))
        .count();

    console.info(format!(
        "Refreshed {} entitlements for user {user}, {active} active.",
        entitlements.len()
    ));

    Ok(())
}

/// Apply recorded webhook events that haven't been applied yet: after an upgrade that
/// understands a new webhook format, or once customers who weren't users have signed up.
#[command("revenuecat:replay")]
pub async fn replay(console: &mut Console, revenuecat: Inject<RevenueCat>) -> laravel::Result<()> {
    let replayed = revenuecat.replay().await?;

    console.info(format!(
        "Applied {} events. Notified listeners of {} events applied earlier, {} still to notify. Still unapplied: {} for unknown customers, {} from other environments, {} in an unsupported format, {} without an expiry, {} unreadable.",
        replayed.processed,
        replayed.notified,
        replayed.unnotified,
        replayed.ignored,
        replayed.other_environment,
        replayed.unsupported,
        replayed.incomplete,
        replayed.unreadable
    ));

    Ok(())
}

/// Delete recorded webhook events applied more than `--days` days ago, and those left unapplied
/// for more than `--unapplied-days` days, which `revenuecat:replay` can't apply afterwards.
#[command("revenuecat:prune")]
pub async fn prune(
    console: &mut Console,
    revenuecat: Inject<RevenueCat>,
    /// Keep events applied within this many days.
    #[arg(long, default_value_t = 90)]
    days: u32,
    /// Keep events left unapplied for up to this many days.
    #[arg(long, default_value_t = 90)]
    unapplied_days: u32,
    /// Keep every event that hasn't been applied, however old.
    #[arg(long)]
    keep_unapplied: bool,
) -> laravel::Result<()> {
    let deleted = revenuecat.prune(days).await?;
    console.info(format!(
        "Deleted {deleted} webhook events applied more than {days} days ago."
    ));

    if !keep_unapplied {
        let deleted = revenuecat.prune_unapplied(unapplied_days).await?;
        console.info(format!(
            "Deleted {deleted} webhook events left unapplied for more than {unapplied_days} days."
        ));
    }

    Ok(())
}

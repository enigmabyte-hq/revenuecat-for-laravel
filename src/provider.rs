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
use crate::users::{AppUserIdIsUserId, Users};

laravel::db::migrations!(fn migrations = "database/migrations");

/// Registers the package: its settings, the [`RevenueCat`] service, the default [`Users`]
/// binding, the `revenuecat_events` and `revenuecat_entitlements` migrations, the webhook route,
/// and the `revenuecat:refresh`, `revenuecat:replay` and `revenuecat:prune` commands.
///
/// Booting fails when `REVENUECAT_WEBHOOK_AUTHORIZATION` is set but shorter than
/// [`RevenueCatConfig::MIN_WEBHOOK_AUTHORIZATION`], or when `REVENUECAT_ENVIRONMENTS` names
/// anything but `PRODUCTION` and `SANDBOX`.
///
/// To map app user ids to your users your own way, bind your [`Users`] in `with_services`,
/// which runs after the package's providers:
///
/// ```ignore
/// .with_services(|app| {
///     app.singleton_as(|_| async { Ok(Arc::new(ByPublicId) as Arc<dyn Users>) });
/// })
/// ```
pub struct RevenueCatServiceProvider;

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

        app.singleton_as(|_| async { Ok(Arc::new(AppUserIdIsUserId) as Arc<dyn Users>) });
        app.singleton(async |app| {
            let config = app.config().section::<RevenueCatConfig>().clone();
            let users = app.resolve::<dyn Users>().await?;
            Ok(RevenueCat::with_shared_users(config, users))
        });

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
        let problem = if config.weak_webhook_authorization() {
            Some(format!(
                "REVENUECAT_WEBHOOK_AUTHORIZATION must be at least {} characters. Generate one with `openssl rand -hex 32`.",
                RevenueCatConfig::MIN_WEBHOOK_AUTHORIZATION
            ))
        } else {
            config.environments().err()
        };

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
        .filter(|entitlement| entitlement.is_active())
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
        "Applied {} events. Still unapplied: {} for unknown customers, {} from other environments, {} in an unsupported format, {} without an expiry, {} unreadable.",
        replayed.processed,
        replayed.ignored,
        replayed.other_environment,
        replayed.unsupported,
        replayed.incomplete,
        replayed.unreadable
    ));

    Ok(())
}

/// Delete recorded webhook events applied more than `--days` days ago. Events not applied yet are
/// kept for `revenuecat:replay`.
#[command("revenuecat:prune")]
pub async fn prune(
    console: &mut Console,
    revenuecat: Inject<RevenueCat>,
    /// Keep events applied within this many days.
    #[arg(long, default_value_t = 90)]
    days: u32,
) -> laravel::Result<()> {
    let deleted = revenuecat.prune(days).await?;

    console.info(format!(
        "Deleted {deleted} webhook events applied more than {days} days ago."
    ));

    Ok(())
}

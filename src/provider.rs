//! Wires the package into an application.

use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::console::{Console, command};
use laravel::container::{Inject, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::prelude::*;

use crate::config::RevenueCatConfig;
use crate::revenuecat::RevenueCat;
use crate::users::{AppUserIdIsUserId, Users};

laravel::db::migrations!(fn migrations = "database/migrations");

/// Registers the package: its settings, the [`RevenueCat`] service, the `revenuecat_events` and
/// `revenuecat_entitlements` migrations, the webhook route, and the `revenuecat:refresh` command.
///
/// ```ignore
/// providers.add(RevenueCatServiceProvider::new().users(MyUsers));
/// ```
#[derive(Clone)]
pub struct RevenueCatServiceProvider {
    users: Arc<dyn Users>,
}

impl RevenueCatServiceProvider {
    /// A provider that treats RevenueCat app user ids as your user ids ([`AppUserIdIsUserId`]).
    #[must_use]
    pub fn new() -> Self {
        Self {
            users: Arc::new(AppUserIdIsUserId),
        }
    }

    /// Map app user ids to your users with your own [`Users`].
    #[must_use]
    pub fn users(mut self, users: impl Users) -> Self {
        self.users = Arc::new(users);
        self
    }
}

impl Default for RevenueCatServiceProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl ServiceProvider for RevenueCatServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        app.migrations().add(migrations());

        let users = self.users.clone();
        app.singleton(move |app| {
            let users = users.clone();
            async move {
                let config = app.config().section::<RevenueCatConfig>().clone();
                Ok(RevenueCat::with_shared_users(config, users))
            }
        });

        let config = app.config().section::<RevenueCatConfig>();
        if config.webhook_route {
            let path = config.webhook_path.trim().to_owned();
            app.routing().api(move |route| {
                route.post(&path, webhook);
            });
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
    let entitlements = revenuecat.refresh(&user).await?;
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

//! How RevenueCat's customers map to your application's users.

use std::future::Future;
use std::pin::Pin;

/// What [`Users`] methods return: a boxed future, so implementations can be stored as trait
/// objects.
pub type UsersFuture<'a, T> = Pin<Box<dyn Future<Output = laravel::Result<T>> + Send + 'a>>;

/// Maps RevenueCat app user ids to your application's users, and back.
///
/// Your mobile app logs in to RevenueCat with an app user id, usually your user's id. The package
/// stores your user id as text beside each entitlement, so integer, UUID and ULID keys all work.
///
/// The default, [`AppUserIdIsUserId`], treats the app user id as the user id. Implement this
/// trait when they differ, or to check that the user exists, and bind it in your application's
/// `with_services`, which runs after the package's provider:
///
/// ```ignore
/// app.singleton_as(|_| async { Ok(Arc::new(ByPublicId) as Arc<dyn Users>) });
/// ```
///
/// ```
/// use revenuecat_for_laravel::{Users, UsersFuture};
///
/// struct ByPublicId;
///
/// impl Users for ByPublicId {
///     fn find<'a>(&'a self, app_user_ids: &'a [String]) -> UsersFuture<'a, Option<String>> {
///         Box::pin(async move {
///             // Look each id up in your users table, and return the first user found.
///             Ok(app_user_ids.first().cloned())
///         })
///     }
///
///     fn app_user_id<'a>(&'a self, user_id: &'a str) -> UsersFuture<'a, String> {
///         Box::pin(async move { Ok(user_id.to_owned()) })
///     }
/// }
/// ```
pub trait Users: Send + Sync + 'static {
    /// Your user id for a customer known by these app user ids, most specific first, or `None`
    /// when none of them is one of your users. An event for an unknown customer is recorded but
    /// left unapplied, so a later delivery can apply it.
    fn find<'a>(&'a self, app_user_ids: &'a [String]) -> UsersFuture<'a, Option<String>>;

    /// The app user id to ask RevenueCat about for one of your users.
    fn app_user_id<'a>(&'a self, user_id: &'a str) -> UsersFuture<'a, String>;
}

/// The default [`Users`]: the app user id is the user id. RevenueCat's anonymous ids
/// (`$RCAnonymousID:...`) are never taken for a user.
#[derive(Clone, Copy, Debug, Default)]
pub struct AppUserIdIsUserId;

impl Users for AppUserIdIsUserId {
    fn find<'a>(&'a self, app_user_ids: &'a [String]) -> UsersFuture<'a, Option<String>> {
        let found = app_user_ids.iter().find(|id| !is_anonymous(id)).cloned();

        Box::pin(std::future::ready(Ok(found)))
    }

    fn app_user_id<'a>(&'a self, user_id: &'a str) -> UsersFuture<'a, String> {
        Box::pin(std::future::ready(Ok(user_id.to_owned())))
    }
}

/// Whether RevenueCat made this app user id up for a customer who hadn't logged in.
#[must_use]
pub fn is_anonymous(app_user_id: &str) -> bool {
    app_user_id.starts_with("$RCAnonymousID:")
}

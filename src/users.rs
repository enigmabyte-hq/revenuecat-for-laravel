//! How RevenueCat's customers map to your application's users.

use std::future::Future;
use std::pin::Pin;

use crate::ids::{AppUserId, UserId};

/// What [`Users`] methods return: a boxed future, so implementations can be stored as trait
/// objects.
pub type UsersFuture<'a, T> = Pin<Box<dyn Future<Output = laravel::Result<T>> + Send + 'a>>;

/// Maps RevenueCat app user ids to your application's users, and back.
///
/// Your mobile app logs in to RevenueCat with an app user id, usually your user's id. The package
/// stores your user id as text beside each entitlement, so integer, UUID and ULID keys all work.
///
/// [`AppUserIdIsUserId`] treats the app user id as the user id. Implement this trait when they
/// differ, or to check that the user exists, and give yours to
/// [`RevenueCatServiceProvider::new`](crate::RevenueCatServiceProvider::new).
///
/// ```
/// use revenuecat_for_laravel::{AppUserId, UserId, Users, UsersFuture};
///
/// struct ByPublicId;
///
/// impl Users for ByPublicId {
///     fn find<'a>(&'a self, app_user_ids: &'a [AppUserId]) -> UsersFuture<'a, Option<UserId>> {
///         Box::pin(async move {
///             // Look each id up in your users table, and return the first user found.
///             Ok(app_user_ids.first().map(|id| UserId::new(id.as_str())))
///         })
///     }
///
///     fn app_user_id<'a>(&'a self, user_id: &'a UserId) -> UsersFuture<'a, AppUserId> {
///         Box::pin(async move { Ok(AppUserId::new(user_id.as_str())) })
///     }
/// }
/// ```
pub trait Users: Send + Sync + 'static {
    /// Your user id for a customer known by these app user ids, most specific first, or `None`
    /// when none of them is one of your users. An event for an unknown customer is recorded but
    /// left unapplied, so a later delivery can apply it. So is one for a user id longer than 255
    /// characters or holding a NUL character, which is reported.
    fn find<'a>(&'a self, app_user_ids: &'a [AppUserId]) -> UsersFuture<'a, Option<UserId>>;

    /// The app user id to ask RevenueCat about for one of your users.
    fn app_user_id<'a>(&'a self, user_id: &'a UserId) -> UsersFuture<'a, AppUserId>;
}

/// [`Users`] for applications whose mobile app logs in to RevenueCat with the user's id: the app
/// user id is the user id. RevenueCat's anonymous ids
/// (`$RCAnonymousID:...`) are never taken for a user.
///
/// It doesn't ask whether the user exists, so an event for a customer whose account you deleted
/// is applied like any other. Implement [`Users`] yourself where accounts can be deleted.
#[derive(Clone, Copy, Debug, Default)]
pub struct AppUserIdIsUserId;

impl Users for AppUserIdIsUserId {
    fn find<'a>(&'a self, app_user_ids: &'a [AppUserId]) -> UsersFuture<'a, Option<UserId>> {
        let found = app_user_ids
            .iter()
            .find(|id| !id.is_anonymous())
            .map(|id| UserId::new(id.as_str()));

        Box::pin(std::future::ready(Ok(found)))
    }

    fn app_user_id<'a>(&'a self, user_id: &'a UserId) -> UsersFuture<'a, AppUserId> {
        Box::pin(std::future::ready(Ok(AppUserId::new(user_id.as_str()))))
    }
}

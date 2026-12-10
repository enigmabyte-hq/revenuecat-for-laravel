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
    /// left unapplied, so a later delivery can apply it.
    fn find<'a>(&'a self, app_user_ids: &'a [AppUserId]) -> UsersFuture<'a, Option<UserId>>;

    /// The app user id to ask RevenueCat about for one of your users.
    fn app_user_id<'a>(&'a self, user_id: &'a UserId) -> UsersFuture<'a, AppUserId>;
}

/// [`Users`] for applications whose mobile app logs in to RevenueCat with the user's id: the app
/// user id is the user id. RevenueCat's anonymous ids
/// (`$RCAnonymousID:...`) are never taken for a user.
#[derive(Clone, Copy, Debug, Default)]
pub struct AppUserIdIsUserId;

impl AppUserIdIsUserId {
    /// The same, for the ids `exists` says are your users: the first app user id it accepts is
    /// the user, and a customer none of whose ids it accepts is not one of your users.
    ///
    /// ```
    /// use revenuecat_for_laravel::{AppUserIdIsUserId, RevenueCatServiceProvider};
    ///
    /// let users = AppUserIdIsUserId::when(|user_id| {
    ///     Box::pin(async move {
    ///         // Look the user up in your users table.
    ///         Ok(user_id.as_str().parse::<i64>().is_ok())
    ///     })
    /// });
    /// let provider = RevenueCatServiceProvider::new(users);
    /// ```
    pub fn when<F>(exists: F) -> ExistingUserIds<F>
    where
        F: for<'a> Fn(&'a UserId) -> UsersFuture<'a, bool> + Send + Sync + 'static,
    {
        ExistingUserIds(exists)
    }
}

/// [`AppUserIdIsUserId`] for the ids a check accepts. [`AppUserIdIsUserId::when`] makes one.
#[derive(Clone, Copy)]
pub struct ExistingUserIds<F>(F);

impl<F> Users for ExistingUserIds<F>
where
    F: for<'a> Fn(&'a UserId) -> UsersFuture<'a, bool> + Send + Sync + 'static,
{
    fn find<'a>(&'a self, app_user_ids: &'a [AppUserId]) -> UsersFuture<'a, Option<UserId>> {
        Box::pin(async move {
            for id in app_user_ids.iter().filter(|id| !id.is_anonymous()) {
                let user_id = UserId::new(id.as_str());
                if (self.0)(&user_id).await? {
                    return Ok(Some(user_id));
                }
            }

            Ok(None)
        })
    }

    fn app_user_id<'a>(&'a self, user_id: &'a UserId) -> UsersFuture<'a, AppUserId> {
        AppUserIdIsUserId.app_user_id(user_id)
    }
}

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

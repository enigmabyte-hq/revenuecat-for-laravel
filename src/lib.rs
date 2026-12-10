//! [RevenueCat] webhooks and entitlements, for [Laravel for Rust].
//!
//! Register [`RevenueCatServiceProvider`] and point RevenueCat's webhook at the route it adds.
//! Each event is checked, recorded once, and applied to a table of entitlements per user, in
//! whatever order deliveries arrive. Ask [`RevenueCat`] whether a user has an entitlement, and
//! listen for [`WebhookProcessed`] to act on purchases. See the README for a walk-through.
//!
//! [RevenueCat]: https://www.revenuecat.com
//! [Laravel for Rust]: https://laravel.com/rust

// Library code never panics on what it is sent or on what the database holds.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unwrap_used
    )
)]

pub mod commands;
mod config;
mod event;
pub mod handlers;
mod ids;
mod lengths;
mod names;
mod provider;
mod revenuecat;
mod subscriber;
mod users;

pub use config::RevenueCatConfig;
pub use event::{EventType, InvalidPayload, TEMPORARY_GRANT_MS, WebhookEvent};
pub use ids::{AppUserId, EntitlementId, UserId};
pub use names::{CancelReason, Environment, PeriodType, Store};
pub use provider::RevenueCatServiceProvider;
pub use revenuecat::{Entitlement, Forgotten, Handled, MAX_EARLY_MS, Replayed, RevenueCat, Verified, WebhookProcessed};
pub use subscriber::{Subscriber, SubscriberEntitlement};
pub use users::{AppUserIdIsUserId, ExistingUserIds, Users, UsersFuture};

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;

    bytes
        .iter()
        .fold(String::with_capacity(bytes.len().saturating_mul(2)), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

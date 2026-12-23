# revenuecat-for-laravel

Not affiliated with or endorsed by RevenueCat, Inc.

> [!WARNING]
> **Early beta.** This crate is in early beta. It may have issues, and releases may make breaking changes.

[RevenueCat](https://www.revenuecat.com) webhooks and entitlements for [Laravel for Rust](https://laravel.com/rust). Your mobile apps stay native and sell through the App Store and Google Play. Your Rust backend finds out what each user has paid for and unlocks it.

> [!NOTE]
> This is a package for **Laravel for Rust** (the `laravel-rust` crate, in beta), not for PHP Laravel. Until 1.0 its API may change between minor versions.

```rust
if revenuecat.has_active(&UserId::new(user.id.to_string()), Access::Pro).await? {
    // Show the pro features.
}
```

## What it does

RevenueCat sends your backend a webhook for every purchase, renewal, cancellation and expiry. The package serves that webhook, checks its `Authorization` header, records each event once, and keeps a table of entitlements per user. Deliveries can arrive more than once and in any order: an event older than what is already stored for a purchase leaves it alone.

You can also refresh a user straight from RevenueCat's REST API, for example right after a purchase in the app or to repair a missed webhook. RevenueCat creates the customer when it doesn't have one yet.

It works on PostgreSQL, MySQL, MariaDB and SQLite.

## Installation

Requires Rust 1.99 and Laravel for Rust 0.5.

```shell
cargo add revenuecat-for-laravel
```

Register the provider in `src/app.rs` and run your migrations. The provider takes your `Users`, which say which of your users a RevenueCat customer is. `AppUserIdIsUserId` is the one to use when your app logs in to RevenueCat with your user's id:

```rust
use revenuecat_for_laravel::{AppUserIdIsUserId, RevenueCatServiceProvider};

Application::configure()
    .with_providers(|providers| {
        providers.add(RevenueCatServiceProvider::new(AppUserIdIsUserId));
    })
```

Then set the webhook in RevenueCat (Project settings, Integrations, Webhooks) to `https://your-app/api/revenuecat/webhook`, with a random authorization header value of at least 32 characters (`openssl rand -hex 32` makes one), and put the same value in `.env`. A shorter value stops the application from booting, and so does no value at all where `APP_ENV` is `production` and the webhook route is on.

```ini
REVENUECAT_WEBHOOK_AUTHORIZATION="Bearer <the output of openssl rand -hex 32>"
# Only needed to refresh users from RevenueCat's REST API:
REVENUECAT_SECRET_KEY=sk_...
```

| Variable | Default | |
| --- | --- | --- |
| `REVENUECAT_WEBHOOK_AUTHORIZATION` | none | The header RevenueCat sends, at least 32 characters. Without it every delivery is refused. |
| `REVENUECAT_WEBHOOK_AUTHORIZATION_PREVIOUS` | none | A second header value that is accepted too, at least 32 characters. To change the header, put the old value here, set the new one above and in RevenueCat, then remove this. |
| `REVENUECAT_ENVIRONMENTS` | `PRODUCTION` in production, else `PRODUCTION,SANDBOX` | The store environments whose purchases grant access. Production follows `APP_ENV`. Any other name stops the application from booting. |
| `REVENUECAT_GRACE_PERIODS` | `true` | Whether a billing grace period keeps access past the expiry. `false` ends access at the expiry. |
| `REVENUECAT_WEBHOOK_PATH` | `/revenuecat/webhook` | Inside your `api` route group. |
| `REVENUECAT_WEBHOOK_ROUTE` | `true` | `false` to serve the webhook from a route of your own with `handle_webhook`. |
| `REVENUECAT_SECRET_KEY` | none | A secret API key, for `refresh`. |
| `REVENUECAT_API_URL` | `https://api.revenuecat.com` | Where the REST API is. Must begin with `https://` in production, and with `http://` or `https://` elsewhere, or the application doesn't boot. |
| `REVENUECAT_KEEP_SUBSCRIBER_ATTRIBUTES` | `false` | Whether recorded events keep the `subscriber_attributes` RevenueCat sends, such as email addresses. |
| `REVENUECAT_PRUNE` | `true` | Whether `revenuecat:prune` runs daily on your schedule. |
| `REVENUECAT_DEFAULT_ENTITLEMENT` | none | The entitlement for events that name none, if their access expires. A purchase that never expires (a consumable, say) gets nothing. |
| `REVENUECAT_TRANSACTION_ATTEMPTS` | `5` | How many times a webhook or refresh is tried when the database picks its transaction as a deadlock victim. |

## Your users

Your app logs in to RevenueCat with an app user id. `AppUserIdIsUserId` takes that id to be your user id, and ignores RevenueCat's anonymous ids. If yours differ, or you want to check that the user exists, implement `Users` and give the provider yours:

```rust
providers.add(RevenueCatServiceProvider::new(ByPublicId));
```

`Users` is asked before the event's transaction opens, so it can read another database connection.

Your user ids are `UserId` and RevenueCat's are `AppUserId`, so one can't be passed for the other. Both are stored as text, so integer, UUID and ULID keys all work. An event for someone who isn't one of your users is recorded and answered with 200, and applied if RevenueCat delivers it again once they are. A user id longer than 255 characters, or holding a NUL character, is reported and counts as no user.

Your app chooses its app user id. RevenueCat [recommends](https://www.revenuecat.com/docs/customers/identifying-customers) random ids, such as UUIDs, rather than sequential ones.

### Purchases before sign-up

A purchase made before your app calls RevenueCat's `logIn` belongs to an anonymous app user id, so its events are recorded but not applied. A later subscription event names your user id and applies, but a one-time purchase gets no later event. RevenueCat's webhook guide suggests [calling `GET /subscribers` to sync a customer](https://www.revenuecat.com/docs/integrations/webhooks#syncing-subscription-status), which is what `refresh` does. Adapting that pattern, you can have your app call your backend after `logIn` finishes and refresh the user there. This is our suggestion, not RevenueCat's official guidance; see RevenueCat's docs on [identifying customers](https://www.revenuecat.com/docs/customers/identifying-customers) and its API for details such as rate limits.

## Reading entitlements

Declare the entitlements you set up in RevenueCat, so a misspelt one doesn't compile:

```rust
revenuecat_for_laravel::entitlements! {
    pub enum Access {
        Pro = "pro",
        AdsFree = "ads_free",
    }
}
```

```rust
let revenuecat: Inject<RevenueCat>;
let user = UserId::new(user.id.to_string());

revenuecat.has_active(&user, Access::Pro).await?;   // bool
revenuecat.active::<Access>(&user).await?;          // Vec<Access> that grant access now
revenuecat.active_entitlements(&user).await?;       // the rows behind them
revenuecat.entitlements(&user).await?;              // everything stored, with store, product and expiry
revenuecat.refresh(&user).await?;                   // ask RevenueCat, then store its answer
revenuecat.forget(&user).await?;                    // delete everything stored for the user
```

An `Entitlement` row has two checks. `entitlement.is_current()` says it has neither ended nor expired. `revenuecat.grants_access(&entitlement)` says that and that its store environment is one `REVENUECAT_ENVIRONMENTS` lists, which is what `has_active` and `active_entitlements` go by.

`store`, `environment`, `period_type`, `cancel_reason` and the event type are enums (`Store`, `Environment`, `PeriodType`, `CancelReason`, `EventType`). Each has an `Other(String)` for a name this release doesn't know, and compares with a `&str`, so `entitlement.store == Some(Store::AppStore)` and `event.event_type == "RENEWAL"` both work.

`forget` is for when an account is deleted: it deletes the user's entitlements and the events recorded for them or naming their app user ids, applied or not, and returns how many of each. An event applied for another user that names them, such as a `TRANSFER` away from them, stays until it is pruned. RevenueCat's own records are not touched.

A store subscription keeps running after an account is deleted, and its later events are applied like any other. `AppUserIdIsUserId` doesn't ask whether a user exists, so where accounts can be deleted, implement `Users` and find only the users you still have.

A cancelled subscription keeps access until its expiry date. So does a paused one, until RevenueCat sends the `EXPIRATION`, which ends access at once. A `CANCELLATION` whose `cancel_reason` is `CUSTOMER_SUPPORT`, or that has no expiry, ends access at once (RevenueCat sends these for refunds), and a `REFUND_REVERSED` gives it back. Only a one-time purchase (`NON_RENEWING_PURCHASE`) can give access with no end: a subscription event without an expiry is recorded, answered with `incomplete` and left unapplied. A `TEMPORARY_ENTITLEMENT_GRANT` lasts a day at most, or until an `EXPIRATION` says the store didn't confirm it, and a billing grace period keeps access until it ends, unless `REVENUECAT_GRACE_PERIODS` is `false`. A `TRANSFER` ends what the users it moved purchases away from had under the app user ids it names, whether or not the customer it moved them to is one of your users. The user it moved them to gets them with the next event, or when you refresh them. Other events that aren't about entitlements, such as `TEST` or `EXPERIMENT_ENROLLMENT`, are recorded but unlock nothing.

Purchases from a store environment that `REVENUECAT_ENVIRONMENTS` doesn't list are recorded but grant nothing. By default that means sandbox purchases (from TestFlight, say) count everywhere except where `APP_ENV` is `production`. A purchase that names no environment counts only where both environments do. Elsewhere, a refresh neither stores nor turns off an entitlement RevenueCat lists without one. RevenueCat's temporary grants name none, and always count.

An event counts from the time RevenueCat gives it. One dated more than five minutes after it arrived counts from five minutes after it arrived, and a temporary grant's day runs from then.

A delivery is answered with 400 and not recorded when a value stored in a column of its own is longer than the column or holds a NUL character, or when it names more than 100 entitlements or more than 100 users a `TRANSFER` moved purchases away from.

## Reacting to purchases

Each applied event dispatches `WebhookProcessed` after its transaction commits:

```rust
#[listener]
pub async fn welcome_to_pro(event: Event<WebhookProcessed>) -> laravel::Result<()> {
    if event.event.event_type == "INITIAL_PURCHASE" {
        // Send a receipt, unlock something...
    }
    Ok(())
}
```

Listeners run after the event is marked applied. If one fails, the delivery is answered with an error, RevenueCat's retry is a duplicate, and a `revenuecat:replay` run five minutes or more after the event was applied dispatches it again with `replayed` set, to every listener, including those that finished the first time. Keep listeners to quick steps that can run twice, and push work that can fail, such as sending an email, onto your queue as a job, which retries it.

To test a listener, build what it receives with `WebhookProcessed::new(event, user_id, entitlements)`, `Entitlement::new(user_id, Access::Pro)` and `WebhookEvent::from_event` on a JSON object.

When RevenueCat moves purchases between users (`TRANSFER`), refresh the user it moved them to from a listener, so they have access before their next renewal. When the customer it moved them to isn't one of your users, `user_id` is the first user it moved them away from.

To serve the webhook from a route of your own, mount `revenuecat_for_laravel::handlers::webhook` on it, or call `verify`, which checks the header and reads the body, and `process`, which applies what it returns. `process` takes only a `Verified` event; `Verified::trusted` wraps one you checked yourself.

`revenuecat:replay` applies recorded events that weren't applied when they arrived: after an upgrade that understands a new webhook format, once customers have signed up, or after you accept another environment. Its events reach listeners with `replayed` set, so you can skip receipts for old purchases. It also dispatches events applied more than five minutes ago whose listeners didn't all finish. Schedule it if you rely on either.

## Commands

- `revenuecat:refresh {user}` refreshes one user from RevenueCat's REST API.
- `revenuecat:replay` applies recorded events that haven't been applied yet, and tells listeners of applied events they haven't all heard of.
- `revenuecat:prune` deletes recorded events applied more than 90 days ago, and those left unapplied for more than 90 days, which `revenuecat:replay` can't apply afterwards. `--days` and `--unapplied-days` change the two ages, and `--keep-unapplied` keeps every unapplied event. It runs daily on your schedule with these defaults unless `REVENUECAT_PRUNE` is `false`. A recorded event holds the webhook body without its subscriber attributes, unless `REVENUECAT_KEEP_SUBSCRIBER_ATTRIBUTES` is `true`.

The command functions are in `revenuecat_for_laravel::commands`.

## Upgrading

Each release adds migration files and never changes one that has shipped, so run your migrations after upgrading. Until 1.0 a minor release may change the Rust API; each GitHub release lists what changed.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option. Copyright (c) 2026 Enigma Byte LLC.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

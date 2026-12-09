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

You can also refresh a user straight from RevenueCat's REST API, for example right after a purchase in the app or to repair a missed webhook.

It works on PostgreSQL, MySQL, MariaDB and SQLite.

## Installation

Requires Rust 1.99 and Laravel for Rust 0.3.

```shell
cargo add revenuecat-for-laravel
```

Register the provider in `src/app.rs` and run your migrations:

```rust
Application::configure()
    .with_providers(|providers| {
        providers.add(revenuecat_for_laravel::RevenueCatServiceProvider);
    })
```

Then set the webhook in RevenueCat (Project settings, Integrations, Webhooks) to `https://your-app/api/revenuecat/webhook`, with a random authorization header value of at least 32 characters (`openssl rand -hex 32` makes one), and put the same value in `.env`. A shorter value stops the application from booting.

```ini
REVENUECAT_WEBHOOK_AUTHORIZATION="Bearer <the output of openssl rand -hex 32>"
# Only needed to refresh users from RevenueCat's REST API:
REVENUECAT_SECRET_KEY=sk_...
```

| Variable | Default | |
| --- | --- | --- |
| `REVENUECAT_WEBHOOK_AUTHORIZATION` | none | The header RevenueCat sends, at least 32 characters. Without it every delivery is refused. |
| `REVENUECAT_ENVIRONMENTS` | `PRODUCTION` in production, else `PRODUCTION,SANDBOX` | The store environments whose purchases grant access. Production follows `APP_ENV`. |
| `REVENUECAT_WEBHOOK_PATH` | `/revenuecat/webhook` | Inside your `api` route group. |
| `REVENUECAT_WEBHOOK_ROUTE` | `true` | `false` to serve the webhook from a route of your own with `handle_webhook`. |
| `REVENUECAT_SECRET_KEY` | none | A secret API key, for `refresh`. |
| `REVENUECAT_DEFAULT_ENTITLEMENT` | none | The entitlement for events that name none, if their access expires. A purchase that never expires (a consumable, say) gets nothing. |

## Your users

Your app logs in to RevenueCat with an app user id. By default the package takes that id to be your user id, and ignores RevenueCat's anonymous ids. If yours differ, implement `Users` and bind it in `src/app.rs`:

```rust
.with_services(|app| {
    app.singleton_as(|_| async { Ok(Arc::new(ByPublicId) as Arc<dyn Users>) });
})
```

Your user ids are `UserId` and RevenueCat's are `AppUserId`, so one can't be passed for the other. Both are stored as text, so integer, UUID and ULID keys all work. An event for someone who isn't one of your users is recorded and answered with 200, and applied if RevenueCat delivers it again once they are.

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
```

A cancelled subscription keeps access until its expiry date. So does a paused one, until RevenueCat sends the `EXPIRATION`, which ends access at once. A refunded purchase that never expires (RevenueCat sends a `CANCELLATION` without an expiry) loses access at once, and gets it back on a `REFUND_REVERSED`. A `TEMPORARY_ENTITLEMENT_GRANT` lasts a day at most, or until an `EXPIRATION` says the store didn't confirm it, and a billing grace period keeps access until it ends. A `TRANSFER` ends what the users it moved purchases away from had under the app user ids it names. The user it moved them to gets them with the next event, or when you refresh them. Other events that aren't about entitlements, such as `TEST` or `EXPERIMENT_ENROLLMENT`, are recorded but unlock nothing.

Purchases from a store environment that `REVENUECAT_ENVIRONMENTS` doesn't list are recorded but grant nothing. By default that means sandbox purchases (from TestFlight, say) count everywhere except where `APP_ENV` is `production`.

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

Listeners run after the event is marked applied, so if one fails, RevenueCat's retry is a duplicate and runs no listener again. Keep listeners to quick steps, and push work that can fail, such as sending an email, onto your queue as a job, which retries it.

When RevenueCat moves purchases between users (`TRANSFER`), refresh the user it moved them to from a listener, so they have access before their next renewal.

`revenuecat:replay` applies recorded events that weren't applied when they arrived: after an upgrade that understands a new webhook format, once customers have signed up, or after you accept another environment. Its events reach listeners with `replayed` set, so you can skip receipts for old purchases.

## Commands

- `revenuecat:refresh {user}` refreshes one user from RevenueCat's REST API.
- `revenuecat:replay` applies recorded events that haven't been applied yet.
- `revenuecat:prune --days 90` deletes recorded events applied more than 90 days ago. Each holds the whole webhook body, including subscriber attributes such as email addresses, so schedule it to keep no more than you need.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option. Copyright (c) 2026 Enigma Byte LLC.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

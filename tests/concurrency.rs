//! Racing deliveries on separate database connections.
//!
//! The other tests each run inside one transaction on one connection, so they can't show what
//! happens when RevenueCat delivers several events at once, or retries one while the first try is
//! still running. This one lets many deliveries race, each in a transaction and on a connection of
//! its own, with every row committed.
//!
//! It is one test, because it works in the database itself and not in a per-test copy.

use laravel::db;
use laravel::testing::prelude::*;
use revenuecat_for_laravel::{
    AppUserId, AppUserIdIsUserId, Handled, RevenueCat, RevenueCatServiceProvider, Store, Subscriber,
    SubscriberEntitlement, UserId, Verified, WebhookEvent,
};
use serde_json::{Value, json};

const RACERS: usize = 12;
const ROUNDS: usize = 10;
const ATTEMPTS: &str = "25";
const DAY: i64 = 86_400_000;
const ALLOWED_DEADLOCKS: usize = 4;

fn create() -> Application {
    create_with_attempts(ATTEMPTS)
}

fn create_with_attempts(attempts: &str) -> Application {
    let sqlite = concat!(
        "sqlite://",
        env!("CARGO_MANIFEST_DIR"),
        "/target/tests-concurrency.sqlite?mode=rwc"
    );
    let database = std::env::var("DATABASE_URL").unwrap_or_else(|_| sqlite.to_owned());

    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        // Every racer waits on the same row. MariaDB 11.6+ (innodb_snapshot_isolation) makes a
        // waiter retry each time another racer commits a change to that row first, so a racer
        // may need one attempt per other racer, plus some for deadlocks.
        .with_envs([
            ("DATABASE_URL", database.as_str()),
            ("REVENUECAT_TRANSACTION_ATTEMPTS", attempts),
        ])
        .with_providers(|providers| {
            providers.add(RevenueCatServiceProvider::new(AppUserIdIsUserId));
        })
        .create()
}

async fn all<T>(racers: impl IntoIterator<Item = impl Future<Output = T>>) -> Vec<T> {
    let mut racers: Vec<_> = racers.into_iter().map(Box::pin).collect();
    let mut outcomes: Vec<Option<T>> = racers.iter().map(|_| None).collect();

    std::future::poll_fn(|context| {
        let mut waiting = false;
        for (racer, outcome) in racers.iter_mut().zip(&mut outcomes) {
            if outcome.is_none() {
                match racer.as_mut().poll(context) {
                    std::task::Poll::Ready(value) => *outcome = Some(value),
                    std::task::Poll::Pending => waiting = true,
                }
            }
        }
        if waiting {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
    .await;

    outcomes.into_iter().map(Option::unwrap).collect()
}

fn event(id: &str, event_type: &str, user: &str, at: i64, expires: i64) -> Verified {
    let Value::Object(event) = json!({
        "id": id,
        "type": event_type,
        "app_user_id": user,
        "product_id": "pro_monthly",
        "entitlement_ids": ["pro", "ads_free"],
        "store": "APP_STORE",
        "expiration_at_ms": expires,
        "event_timestamp_ms": at,
    }) else {
        unreachable!()
    };

    Verified::trusted(WebhookEvent::from_event(&event).unwrap())
}

async fn rows(table: &str) -> u64 {
    db::table(table).count().await.unwrap()
}

#[laravel::test]
async fn racing_deliveries_apply_each_event_once_and_the_newest_wins() {
    let app = create();
    app.command("migrate").await.assert_successful();

    app.scope(async || {
        let revenuecat = app.resolve::<RevenueCat>().await;
        let base = laravel::now().timestamp().as_millisecond();
        db::table("revenuecat_events").delete().await.unwrap();
        db::table("revenuecat_entitlements").delete().await.unwrap();

        for round in 0..ROUNDS {
            // One event, delivered many times at once, is applied by exactly one delivery.
            let user = format!("same-event-{round}");
            let once = event(&format!("once-{round}"), "INITIAL_PURCHASE", &user, base, base + DAY);
            let handled = all((0..RACERS).map(|_| revenuecat.process(&once))).await;
            let processed = handled
                .iter()
                .filter(|handled| matches!(handled.as_ref().unwrap(), Handled::Processed { .. }))
                .count();
            assert_eq!(processed, 1, "round {round}: {handled:?}");
            assert!(handled.iter().all(|handled| matches!(
                handled.as_ref().unwrap(),
                Handled::Processed { .. } | Handled::Duplicate { .. }
            )));
            assert_eq!(revenuecat.entitlements(&UserId::new(&user)).await.unwrap().len(), 2);

            // Different events for the same purchase, delivered at once in no particular order,
            // leave it as the newest one says.
            let user = format!("many-events-{round}");
            let events: Vec<Verified> = (0..RACERS)
                .map(|racer| {
                    let racer = i64::try_from(racer).unwrap();
                    // Spread the times so the newest is not always the last one started.
                    let at = base + (racer * 7 + i64::try_from(round).unwrap()) % 12;
                    let event_type = if at % 3 == 0 { "EXPIRATION" } else { "RENEWAL" };
                    event(&format!("many-{round}-{racer}"), event_type, &user, at, base + DAY + at)
                })
                .collect();
            let newest = events.iter().max_by_key(|event| event.event_timestamp_ms).unwrap();
            let handled = all(events.iter().map(|event| revenuecat.process(event))).await;
            assert!(
                handled
                    .iter()
                    .all(|handled| matches!(handled.as_ref().unwrap(), Handled::Processed { .. }))
            );

            for stored in revenuecat.entitlements(&UserId::new(&user)).await.unwrap() {
                assert_eq!(
                    stored.last_event_id.as_deref(),
                    Some(newest.id.as_str()),
                    "round {round}"
                );
                assert_eq!(stored.active, newest.event_type != "EXPIRATION", "round {round}");
                assert_eq!(
                    stored.expires_at.map(laravel::time::Timestamp::as_millisecond),
                    newest.expiration_at_ms
                );
            }

            // Refreshes racing an event: whichever is newer decides.
            let user = format!("refresh-{round}");
            let late_expiry = event(&format!("late-{round}"), "EXPIRATION", &user, base + 5, base + DAY);
            let refreshes: Vec<Subscriber> = (0..RACERS)
                .map(|racer| {
                    let mut pro = SubscriberEntitlement::new("pro");
                    pro.product_id = Some("pro_monthly".to_owned());
                    pro.store = Some(Store::AppStore);
                    pro.expires_at_ms = Some(base + DAY);

                    let mut subscriber = Subscriber::default();
                    subscriber.app_user_id = Some(user.clone());
                    subscriber.entitlements = vec![pro];
                    subscriber.request_date_ms = Some(base + i64::try_from(racer).unwrap());
                    subscriber
                })
                .collect();
            let (user_id, app_user_id) = (UserId::new(&user), AppUserId::new(&user));
            let event_race = revenuecat.process(&late_expiry);
            let refresh_race = all(refreshes
                .iter()
                .map(|subscriber| revenuecat.apply_subscriber(&user_id, &app_user_id, subscriber)));
            let (handled, refresh_results) = all_two(event_race, refresh_race).await;
            handled.unwrap();
            assert!(refresh_results.iter().all(Result::is_ok));

            let pro = revenuecat
                .entitlements(&UserId::new(&user))
                .await
                .unwrap()
                .into_iter()
                .find(|stored| stored.entitlement == "pro")
                .unwrap();
            // The newest refresh (base + RACERS - 1) is newer than the expiry (base + 5).
            let newest_refresh = base + i64::try_from(RACERS).unwrap() - 1;
            assert_eq!(pro.last_event_at.as_millisecond(), newest_refresh, "round {round}");
            assert!(pro.active, "round {round}");
        }

        assert_eq!(rows("revenuecat_events").await, (ROUNDS * (1 + RACERS + 1)) as u64);

        db::table("revenuecat_events").delete().await.unwrap();
        db::table("revenuecat_entitlements").delete().await.unwrap();
    })
    .await;

    first_purchases_of_different_users_take_no_shared_locks().await;
}

/// Racing first purchases of different users touch no row in common, so they don't wait on each
/// other's locks. Each gets one attempt. MySQL and MariaDB can still, rarely, report a deadlock between two
/// inserts into the same index gap, so a few may fail; a lock taken on a row that isn't there yet
/// fails many.
async fn first_purchases_of_different_users_take_no_shared_locks() {
    let app = create_with_attempts("1");

    app.scope(async || {
        let revenuecat = app.resolve::<RevenueCat>().await;
        let base = laravel::now().timestamp().as_millisecond();

        let mut failed = 0;
        for round in 0..ROUNDS {
            db::table("revenuecat_events").delete().await.unwrap();
            db::table("revenuecat_entitlements").delete().await.unwrap();

            let events: Vec<Verified> = (0..RACERS)
                .map(|racer| {
                    let user = format!("first-{round}-{racer}");
                    event(
                        &format!("first-{round}-{racer}"),
                        "INITIAL_PURCHASE",
                        &user,
                        base,
                        base + DAY,
                    )
                })
                .collect();
            let handled = all(events.iter().map(|event| revenuecat.process(event))).await;

            failed += handled
                .iter()
                .filter(|handled| !matches!(handled, Ok(Handled::Processed { .. })))
                .count();
        }

        assert!(
            failed <= ALLOWED_DEADLOCKS,
            "{failed} of {} first purchases failed",
            ROUNDS * RACERS
        );
        db::table("revenuecat_events").delete().await.unwrap();
        db::table("revenuecat_entitlements").delete().await.unwrap();
    })
    .await;
}

async fn all_two<A, B>(a: impl Future<Output = A>, b: impl Future<Output = B>) -> (A, B) {
    let mut a = Box::pin(a);
    let mut b = Box::pin(b);
    let (mut first, mut second) = (None, None);

    std::future::poll_fn(|context| {
        if first.is_none()
            && let std::task::Poll::Ready(value) = a.as_mut().poll(context)
        {
            first = Some(value);
        }
        if second.is_none()
            && let std::task::Poll::Ready(value) = b.as_mut().poll(context)
        {
            second = Some(value);
        }
        if first.is_some() && second.is_some() {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;

    (first.unwrap(), second.unwrap())
}

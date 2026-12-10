//! Model-based and property-based tests through the real database.
//!
//! Every test here runs on whichever database `DATABASE_URL` names, and CI runs the file once per
//! supported database, so a difference between them shows up as a disagreement with the model.

mod common;

use std::sync::atomic::Ordering;

use laravel::db;
use proptest::prelude::prop;
use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::{Config, TestRunner};
use revenuecat_for_laravel::{RevenueCat, WebhookProcessed};

/// How many random cases each test plays. Raise it with `REVENUECAT_TEST_CASES` for a longer run.
fn cases() -> u32 {
    std::env::var("REVENUECAT_TEST_CASES")
        .ok()
        .and_then(|cases| cases.parse().ok())
        .unwrap_or(100)
}

/// Random deliveries (repeated, out of order, for unknown customers, of every kind), refreshes
/// and forgotten users leave the service and the reference model in agreement at every step.
#[laravel::test]
async fn the_service_agrees_with_the_model() {
    agree_with_the_model(common::create()).await;
}

/// The same where billing grace periods don't count.
#[laravel::test]
async fn the_service_agrees_with_the_model_without_grace_periods() {
    let app = common::configure()
        .with_envs([("REVENUECAT_GRACE_PERIODS", "false")])
        .create();

    agree_with_the_model(app).await;
}

async fn agree_with_the_model(app: laravel::testing::prelude::Application) {
    let mut runner = TestRunner::new(Config::default());
    let inputs = common::steps();

    app.scope(async || {
        let service = app.resolve::<RevenueCat>().await;
        let (mut graced, mut forgot) = (0, 0);

        for case in 0..cases() {
            let (facts, steps) = inputs.new_tree(&mut runner).unwrap().current();
            db::table("revenuecat_events").delete().await.unwrap();
            db::table("revenuecat_entitlements").delete().await.unwrap();

            match common::play(&service, &facts, &steps).await {
                Ok(forgotten) => forgot += forgotten,
                Err(disagreement) => panic!("case {case}: {disagreement}\nfacts: {facts:#?}\nsteps: {steps:#?}"),
            }
            graced += usize::from(common::has_a_later_grace_period(&facts));
        }

        // The cases must reach the rule the setting changes.
        assert!(graced > 0, "no case had a grace period ending after its expiry");
        if cases() >= 20 {
            assert!(forgot > 0, "no case forgot anything stored");
        }
    })
    .await;
}

/// An oracle that needs no model: delivering the same events in any order, with repeats, leaves
/// exactly the table that delivering each once in order does.
#[laravel::test]
async fn the_order_of_deliveries_does_not_matter() {
    let app = common::create();
    let mut runner = TestRunner::new(Config::default());
    let inputs = common::shuffled_deliveries();

    app.scope(async || {
        let service = app.resolve::<RevenueCat>().await;
        let clear = async || {
            db::table("revenuecat_events").delete().await.unwrap();
            db::table("revenuecat_entitlements").delete().await.unwrap();
        };

        for case in 0..cases() {
            let (facts, shuffled) = inputs.new_tree(&mut runner).unwrap().current();
            let base = common::now_ms();

            clear().await;
            for index in 0..facts.len() {
                common::deliver(&service, base, &facts, index).await.unwrap();
            }
            let in_order = common::snapshot(&service).await;

            clear().await;
            for &index in &shuffled {
                common::deliver(&service, base, &facts, index).await.unwrap();
            }
            let reordered = common::snapshot(&service).await;

            assert_eq!(
                in_order, reordered,
                "case {case}\nfacts: {facts:#?}\norder: {shuffled:?}"
            );
        }

        clear().await;
    })
    .await;
}

/// Where only production purchases count, no purchase from anywhere else grants access, whatever
/// the events and their order. A temporary grant names no environment, and lasts a day at most.
#[laravel::test]
async fn nothing_from_another_environment_grants_access_in_production() {
    let app = common::configure()
        .with_envs([("REVENUECAT_ENVIRONMENTS", "PRODUCTION")])
        .create();
    let mut runner = TestRunner::new(Config::default());
    let inputs = common::facts_from_other_environments();

    app.scope(async || {
        let service = app.resolve::<RevenueCat>().await;

        for case in 0..cases() {
            let facts = inputs.new_tree(&mut runner).unwrap().current();
            db::table("revenuecat_events").delete().await.unwrap();
            db::table("revenuecat_entitlements").delete().await.unwrap();
            let base = common::now_ms();

            for (index, (fact, environment)) in facts.iter().enumerate() {
                common::deliver_from(&service, base, index, fact, *environment)
                    .await
                    .unwrap();
            }

            for row in common::granting(&service).await {
                assert!(
                    row.last_event_type() == "TEMPORARY_ENTITLEMENT_GRANT"
                        && row.environment().is_none()
                        && row
                            .expires_at()
                            .is_some_and(|expires_at| expires_at <= base + 86_400_000),
                    "case {case}: {row:?}\nfacts: {facts:#?}"
                );
            }
        }

        db::table("revenuecat_events").delete().await.unwrap();
        db::table("revenuecat_entitlements").delete().await.unwrap();
    })
    .await;
}

/// An event is refused when any value is longer than its column, and otherwise stored value for
/// value, on every database alike. Nothing of a refused event is kept.
#[laravel::test]
async fn an_event_is_stored_whole_or_refused() {
    let app = common::create();
    let mut runner = TestRunner::new(Config::default());
    let inputs = common::sized();

    app.scope(async || {
        let service = app.resolve::<RevenueCat>().await;
        let (mut stored, mut refused) = (0, 0);

        for case in 0..cases() {
            let event = inputs.new_tree(&mut runner).unwrap().current();
            db::table("revenuecat_events").delete().await.unwrap();
            db::table("revenuecat_entitlements").delete().await.unwrap();

            let handled = service
                .handle_webhook(Some(common::AUTHORIZATION), event.body(common::now_ms()).as_bytes())
                .await
                .unwrap_or_else(|error| panic!("case {case}: {error}\n{event:#?}"));
            let events = db::table("revenuecat_events").count().await.unwrap();
            let rows = db::table("revenuecat_entitlements").count().await.unwrap();

            if event.fits() {
                assert_eq!(handled.as_str(), "processed", "case {case}: {event:#?}");
                let user = common::user(&event.user);
                let entitlements = service.entitlements(&user).await.unwrap();
                assert!(
                    event.is_stored_as(&entitlements),
                    "case {case}: {event:#?}\n{entitlements:#?}"
                );
                assert_eq!((events, rows), (1, 1), "case {case}");
                stored += 1;
            } else {
                assert_eq!(handled.as_str(), "invalid", "case {case}: {event:#?}");
                assert_eq!(handled.status(), 400);
                assert_eq!((events, rows), (0, 0), "case {case}");
                refused += 1;
            }
        }

        if cases() >= 20 {
            assert!(stored > 0 && refused > 0, "{stored} stored, {refused} refused");
        }
        db::table("revenuecat_events").delete().await.unwrap();
        db::table("revenuecat_entitlements").delete().await.unwrap();
    })
    .await;
}

static LISTENER_FAILS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static HEARD: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// What the listener has heard since it was last asked: event id and user, sorted.
fn heard() -> Vec<(String, String)> {
    let mut heard = std::mem::take(&mut *HEARD.lock().unwrap());
    heard.sort();
    heard
}

/// Whichever deliveries a listener fails on, the entitlements end up the same, and one replay
/// with the listener working tells it of every applied event exactly once, for the same user. A
/// second replay has nothing left to tell.
#[laravel::test]
async fn a_listener_hears_of_every_applied_event_once() {
    let app = common::configure()
        .with_events(|events, _config| {
            events.listen(
                async |event: laravel::event::Event<WebhookProcessed>| -> laravel::Result<()> {
                    if LISTENER_FAILS.load(Ordering::SeqCst) {
                        return Err(laravel::abort_with(500, "the listener failed"));
                    }
                    HEARD
                        .lock()
                        .unwrap()
                        .push((event.event.id.clone(), event.user_id.to_string()));
                    Ok(())
                },
            );
        })
        .create();
    let mut runner = TestRunner::new(Config::default());
    let inputs = (common::steps(), prop::collection::vec(prop::bool::ANY, 12));

    app.scope(async || {
        let service = app.resolve::<RevenueCat>().await;
        let clear = async || {
            db::table("revenuecat_events").delete().await.unwrap();
            db::table("revenuecat_entitlements").delete().await.unwrap();
        };
        let mut failed = 0;

        for case in 0..cases() {
            let ((facts, _), fails) = inputs.new_tree(&mut runner).unwrap().current();
            let base = common::now_ms();

            clear().await;
            LISTENER_FAILS.store(false, Ordering::SeqCst);
            heard();
            for index in 0..facts.len() {
                common::deliver(&service, base, &facts, index).await.unwrap();
            }
            let undisturbed = (common::snapshot(&service).await, heard());

            clear().await;
            for (index, &fails) in fails.iter().enumerate().take(facts.len()) {
                LISTENER_FAILS.store(fails, Ordering::SeqCst);
                let delivery = common::deliver(&service, base, &facts, index).await;
                failed += usize::from(delivery.is_err());
            }
            LISTENER_FAILS.store(false, Ordering::SeqCst);
            let replayed = service.replay().await.unwrap();
            let disturbed = (common::snapshot(&service).await, heard());

            assert_eq!(
                undisturbed, disturbed,
                "case {case}\nfacts: {facts:#?}\nfails: {fails:?}"
            );
            assert_eq!(replayed.unnotified, 0, "case {case}");

            let again = service.replay().await.unwrap();
            assert_eq!((again.notified, again.unnotified), (0, 0), "case {case}");
            assert_eq!(heard(), Vec::new(), "case {case}");
        }

        if cases() >= 20 {
            assert!(failed > 0, "no listener failed in any case");
        }
        clear().await;
    })
    .await;
}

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
use revenuecat_for_laravel::{
    AppUserId, AppUserIdIsUserId, Environment, Handled, MAX_EARLY_MS, RevenueCat, Store, Subscriber,
    SubscriberEntitlement, TEMPORARY_GRANT_MS, UserId, Users, UsersFuture, WebhookProcessed,
};
use serde_json::json;

/// How many random cases each test plays. Raise it with `REVENUECAT_TEST_CASES` for a longer run.
fn cases() -> u32 {
    std::env::var("REVENUECAT_TEST_CASES")
        .ok()
        .and_then(|cases| cases.parse().ok())
        .unwrap_or(100)
}

/// Random deliveries (repeated, out of order, for unknown customers, under ids that customers
/// share, of every kind), refreshes (listing purchases from production, from the sandbox and from
/// nowhere it says) and forgotten users leave the service and the reference model in agreement at
/// every step.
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

/// The same where only production purchases count.
#[laravel::test]
async fn the_service_agrees_with_the_model_where_only_production_counts() {
    let app = common::configure()
        .with_envs([("REVENUECAT_ENVIRONMENTS", "PRODUCTION")])
        .create();

    agree_with_the_model(app).await;
}

async fn agree_with_the_model(app: laravel::testing::prelude::Application) {
    let mut runner = TestRunner::new(Config::default());
    let inputs = common::steps_from_anywhere();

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

            // Forgetting every user deletes every event recorded for one, applied or not, and
            // leaves the ones about no user.
            let about_users = facts.iter().filter(|(fact, _)| common::is_about_a_user(fact)).count() as u64;
            let forgotten = common::forget_everyone(&service).await;
            let left = db::table("revenuecat_events").count().await.unwrap();
            assert_eq!(
                (forgotten, left),
                (about_users, facts.len() as u64 - about_users),
                "case {case}: {facts:#?}"
            );
        }

        db::table("revenuecat_events").delete().await.unwrap();
        db::table("revenuecat_entitlements").delete().await.unwrap();
    })
    .await;
}

/// An event is refused when any value is longer than its column or holds a NUL character, and
/// otherwise stored value for value, on every database alike. Nothing of a refused event is kept.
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
/// What the listener was told on hearing of an event again: event id, user and entitlements.
static TOLD_AGAIN: std::sync::Mutex<Vec<(String, String, Vec<common::Stored>)>> = std::sync::Mutex::new(Vec::new());

/// What the listener has heard since it was last asked: event id and user, sorted.
fn heard() -> Vec<(String, String)> {
    let mut heard = std::mem::take(&mut *HEARD.lock().unwrap());
    heard.sort();
    heard
}

/// Whichever deliveries a listener fails on, the entitlements end up the same, and one replay
/// with the listener working, five minutes after the events were applied and no sooner, tells it
/// of every applied event exactly once, for the same user, with the entitlements the event is
/// about as they are stored by then. A second replay has nothing left to tell.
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
                    if event.replayed {
                        let mut entitlements: Vec<common::Stored> =
                            event.entitlements.iter().map(common::Stored::from).collect();
                        entitlements.sort();
                        TOLD_AGAIN.lock().unwrap().push((
                            event.event.id.clone(),
                            event.user_id.to_string(),
                            entitlements,
                        ));
                    }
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
        let (mut failed, mut told) = (0, 0);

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
            TOLD_AGAIN.lock().unwrap().clear();
            // A replay leaves an event alone until five minutes after it was applied.
            for minutes in [0, 4] {
                common::applied_minutes_ago(minutes).await;
                let early = service.replay().await.unwrap();
                assert_eq!((early.notified, early.unnotified), (0, 0), "case {case}");
            }
            common::applied_minutes_ago(6).await;
            let replayed = service.replay().await.unwrap();
            let disturbed = (common::snapshot(&service).await, heard());

            assert_eq!(
                undisturbed, disturbed,
                "case {case}\nfacts: {facts:#?}\nfails: {fails:?}"
            );
            assert_eq!(replayed.unnotified, 0, "case {case}");
            let told_again = std::mem::take(&mut *TOLD_AGAIN.lock().unwrap());
            assert_eq!(told_again.len() as u64, replayed.notified, "case {case}");
            told += told_again.iter().filter(|(_, _, rows)| !rows.is_empty()).count();
            for (id, user_id, entitlements) in told_again {
                let index: usize = id.trim_start_matches("event-").parse().unwrap();
                assert_eq!(
                    entitlements,
                    common::told_of_again(&facts, index, &user_id, &disturbed.0),
                    "case {case}: {id}\nfacts: {facts:#?}\nfails: {fails:?}"
                );
            }

            let again = service.replay().await.unwrap();
            assert_eq!((again.notified, again.unnotified), (0, 0), "case {case}");
            assert_eq!(heard(), Vec::new(), "case {case}");
        }

        if cases() >= 20 {
            assert!(failed > 0, "no listener failed in any case");
            assert!(
                told > 0,
                "no listener heard again of an event about a stored entitlement"
            );
        }
        clear().await;
    })
    .await;
}

/// 0 while nobody has signed up, 1 once everyone has, 2 while looking anyone up fails.
static SIGNED_UP: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// The events the listener of the test below fails on.
static FAILS_ON: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
static HEARD_REPLAYED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Finds the users [`AppUserIdIsUserId`] does, once they have signed up.
struct SignUpLater;

impl Users for SignUpLater {
    fn find<'a>(&'a self, app_user_ids: &'a [AppUserId]) -> UsersFuture<'a, Option<UserId>> {
        match SIGNED_UP.load(Ordering::SeqCst) {
            0 => Box::pin(std::future::ready(Ok(None))),
            1 => AppUserIdIsUserId.find(app_user_ids),
            _ => Box::pin(std::future::ready(Err(laravel::abort_with(
                503,
                "the users can't be reached",
            )))),
        }
    }

    fn app_user_id<'a>(&'a self, user_id: &'a UserId) -> UsersFuture<'a, AppUserId> {
        AppUserIdIsUserId.app_user_id(user_id)
    }
}

/// An application whose users sign up later, with a listener that fails on the events in
/// `FAILS_ON` and otherwise notes the replayed events it hears of.
fn with_sign_ups_to_come() -> laravel::testing::prelude::Application {
    common::configure_with(SignUpLater)
        .with_events(|events, _config| {
            events.listen(
                async |event: laravel::event::Event<WebhookProcessed>| -> laravel::Result<()> {
                    if FAILS_ON.lock().unwrap().contains(&event.event.id) {
                        return Err(laravel::abort_with(500, "the listener failed"));
                    }
                    if event.replayed {
                        HEARD_REPLAYED.lock().unwrap().push(event.event.id.clone());
                    }
                    Ok(())
                },
            );
        })
        .create()
}

/// Deliver every fact's event once, in order. Returns the ids of the events applied, and how
/// many were ignored and how many incomplete.
async fn deliver_in_order(service: &RevenueCat, base: i64, facts: &[common::Fact]) -> (Vec<String>, u64, u64) {
    let (mut processed, mut ignored, mut incomplete) = (Vec::new(), 0, 0);
    for index in 0..facts.len() {
        match common::deliver(service, base, facts, index).await.unwrap() {
            Handled::Processed { .. } => processed.push(format!("event-{index}")),
            Handled::Ignored { .. } => ignored += 1,
            Handled::Incomplete { .. } => incomplete += 1,
            other => panic!("event-{index}: {other:?}\nfacts: {facts:#?}"),
        }
    }

    (processed, ignored, incomplete)
}

/// Events that arrive before their customers sign up are applied by one replay afterwards, with
/// the result that delivering them in the same order to signed-up users gives, whichever of them
/// a listener fails on: those are counted, and a replay five minutes later tells the listener of
/// exactly those. A replay while the users can't be looked up fails and applies nothing.
#[laravel::test(app = with_sign_ups_to_come)]
async fn a_replay_applies_what_arrived_early_whichever_listeners_fail(app: laravel::testing::prelude::Application) {
    let mut runner = TestRunner::new(Config::default());
    let inputs = (
        common::steps(),
        prop::collection::vec(prop::bool::ANY, 12),
        prop::bool::ANY,
    );

    app.scope(async || {
        let service = app.resolve::<RevenueCat>().await;
        let clear = async || {
            db::table("revenuecat_events").delete().await.unwrap();
            db::table("revenuecat_entitlements").delete().await.unwrap();
        };
        let heard_replayed = || {
            let mut heard = std::mem::take(&mut *HEARD_REPLAYED.lock().unwrap());
            heard.sort();
            heard
        };
        let (mut failures, mut outages) = (0, 0);

        for case in 0..cases() {
            let ((facts, _), fails, outage) = inputs.new_tree(&mut runner).unwrap().current();
            let base = common::now_ms();
            let context = || format!("case {case}\nfacts: {facts:#?}\nfails: {fails:?}");

            clear().await;
            FAILS_ON.lock().unwrap().clear();
            SIGNED_UP.store(1, Ordering::SeqCst);
            let (processed, ignored, incomplete) = deliver_in_order(&service, base, &facts).await;
            let in_time = common::snapshot(&service).await;

            clear().await;
            SIGNED_UP.store(0, Ordering::SeqCst);
            let (applied_early, ..) = deliver_in_order(&service, base, &facts).await;
            assert_eq!(applied_early, Vec::<String>::new(), "{}", context());

            if outage {
                SIGNED_UP.store(2, Ordering::SeqCst);
                let error = service.replay().await.unwrap_err();
                assert!(error.to_string().contains("the users can't be reached"), "{error}");
                assert_eq!(db::table("revenuecat_entitlements").count().await.unwrap(), 0);
                outages += 1;
            }

            SIGNED_UP.store(1, Ordering::SeqCst);
            let mut failing: Vec<String> = processed
                .iter()
                .filter(|id| fails[id.trim_start_matches("event-").parse::<usize>().unwrap()])
                .cloned()
                .collect();
            failing.sort();
            failures += failing.len();
            *FAILS_ON.lock().unwrap() = failing.clone();
            heard_replayed();
            let replayed = service
                .replay()
                .await
                .unwrap_or_else(|error| panic!("{error}\n{}", context()));
            assert_eq!(
                (
                    replayed.processed,
                    replayed.ignored,
                    replayed.incomplete,
                    replayed.unnotified,
                    replayed.notified
                ),
                (processed.len() as u64, ignored, incomplete, failing.len() as u64, 0),
                "{}",
                context()
            );
            assert_eq!(common::snapshot(&service).await, in_time, "{}", context());

            FAILS_ON.lock().unwrap().clear();
            heard_replayed();
            common::applied_minutes_ago(6).await;
            let again = service.replay().await.unwrap();
            assert_eq!(
                (again.processed, again.notified, again.unnotified),
                (0, failing.len() as u64, 0),
                "{}",
                context()
            );
            assert_eq!(heard_replayed(), failing, "{}", context());
            assert_eq!(common::snapshot(&service).await, in_time, "{}", context());
        }

        if cases() >= 20 {
            assert!(failures > 0 && outages > 0, "{failures} failures, {outages} outages");
        }
        SIGNED_UP.store(1, Ordering::SeqCst);
        clear().await;
    })
    .await;
}

/// The latest time a timestamp holds, in milliseconds.
const LATEST: i64 = 253_402_207_200_000;

/// A temporary grant lasts a day from the time it carries, and never more than a day and five
/// minutes from when it arrived, whatever time and expiry it carries.
#[laravel::test]
async fn a_temporary_grant_never_outlasts_a_day_from_its_arrival() {
    let app = common::create();
    let mut runner = TestRunner::new(Config::default());
    let day = TEMPORARY_GRANT_MS;
    let inputs = (
        proptest::prop_oneof![
            2 => (-30 * day..0).prop_map(Some),
            2 => (0..400 * day).prop_map(Some),
            1 => (0..day).prop_map(|before| Some(LATEST - before)),
            1 => proptest::strategy::Just(None),
        ],
        proptest::option::of(-2 * day..800 * day),
    );

    app.scope(async || {
        let service = app.resolve::<RevenueCat>().await;

        for case in 0..cases() {
            let (stamp, expires_in) = inputs.new_tree(&mut runner).unwrap().current();
            db::table("revenuecat_events").delete().await.unwrap();
            db::table("revenuecat_entitlements").delete().await.unwrap();
            let before = common::now_ms();
            // Offsets count from now, except the ones up against the latest time there is.
            let stamped = stamp.map(|stamp| if stamp > LATEST - day { stamp } else { before + stamp });
            let expires = expires_in.map(|expires_in| before + expires_in);
            let event = json!({
                "id": format!("grant-{case}"),
                "type": "TEMPORARY_ENTITLEMENT_GRANT",
                "app_user_id": "1",
                "product_id": "pro_monthly",
                "entitlement_ids": ["pro"],
                "store": "APP_STORE",
                "expiration_at_ms": expires,
                "event_timestamp_ms": stamped,
            });

            let handled = service
                .handle_webhook(Some(common::AUTHORIZATION), common::body(&event).as_bytes())
                .await
                .unwrap_or_else(|error| panic!("case {case}: {error}\n{event}"));
            let after = common::now_ms();

            assert_eq!(handled.as_str(), "processed", "case {case}: {event}");
            let stored = service.entitlements(&common::user("1")).await.unwrap();
            let until = stored[0].expires_at.unwrap().as_millisecond();
            assert!(until <= after + MAX_EARLY_MS + day, "case {case}: {until}\n{event}");
            if let Some(expires) = expires {
                assert!(until <= expires, "case {case}: {until}\n{event}");
            }
            if let Some(stamped) = stamped.filter(|&stamped| stamped <= before) {
                let limit = stamped + day;
                assert_eq!(
                    until,
                    expires.map_or(limit, |expires| expires.min(limit)),
                    "case {case}: {event}"
                );
            }
        }

        db::table("revenuecat_events").delete().await.unwrap();
        db::table("revenuecat_entitlements").delete().await.unwrap();
    })
    .await;
}

/// A subscriber stored by hand is stored whole or not at all, whatever times it carries, and the
/// user's entitlements can be read afterwards either way.
#[laravel::test]
async fn a_subscriber_is_stored_whole_or_refused_whatever_its_times() {
    let app = common::create();
    let mut runner = TestRunner::new(Config::default());
    let time = || {
        proptest::prop_oneof![
            2 => proptest::strategy::Just(None),
            3 => (0_i64..4_000_000_000_000).prop_map(Some),
            1 => proptest::prelude::any::<i64>().prop_map(Some),
            1 => (-2_i64..=2).prop_map(|off| Some(LATEST + off)),
            1 => (-2_i64..=2).prop_map(|off| Some(-377_705_023_201_000 + off)),
        ]
    };
    let inputs = (time(), time(), time(), time());

    app.scope(async || {
        let service = app.resolve::<RevenueCat>().await;
        let user = common::user("1");
        let (mut stored, mut refused) = (0, 0);

        for case in 0..cases() {
            let (purchased, expires, grace, requested) = inputs.new_tree(&mut runner).unwrap().current();
            db::table("revenuecat_entitlements").delete().await.unwrap();
            let mut entitlement = SubscriberEntitlement::new("pro");
            entitlement.product_id = Some("pro_monthly".to_owned());
            entitlement.store = Some(Store::AppStore);
            entitlement.environment = Some(Environment::Production);
            entitlement.purchased_at_ms = purchased;
            entitlement.expires_at_ms = expires;
            entitlement.grace_period_expires_at_ms = grace;
            let mut subscriber = Subscriber::default();
            subscriber.request_date_ms = requested;
            subscriber.entitlements.push(entitlement);

            let applied = service.apply_subscriber(&user, &AppUserId::new("1"), &subscriber).await;
            let read = service
                .entitlements(&user)
                .await
                .unwrap_or_else(|error| panic!("case {case}: {error}\n{subscriber:#?}"));

            let holds = |time: Option<i64>| {
                time.is_none_or(|millis| laravel::time::Timestamp::from_millisecond(millis).is_ok())
            };
            // A request date after now counts from five minutes from now, which always fits.
            let fits = holds(purchased)
                && holds(expires)
                && holds(grace)
                && requested.is_none_or(|at| holds(Some(at)) || at > 0);
            match applied {
                Ok(entitlements) => {
                    assert!(fits, "case {case}: {subscriber:#?}");
                    assert_eq!(entitlements, read, "case {case}");
                    assert_eq!(read.len(), 1, "case {case}");
                    stored += 1;
                }
                Err(error) => {
                    assert!(!fits, "case {case}: {error}\n{subscriber:#?}");
                    assert_eq!(read, Vec::new(), "case {case}");
                    refused += 1;
                }
            }
        }

        if cases() >= 20 {
            assert!(stored > 0 && refused > 0, "{stored} stored, {refused} refused");
        }
        db::table("revenuecat_entitlements").delete().await.unwrap();
    })
    .await;
}

/// Where only production purchases count, a refresh leaves alone every entitlement RevenueCat
/// lists without saying where it was bought, and turns off the rest that it doesn't list.
#[laravel::test]
async fn a_refresh_leaves_alone_what_revenuecat_lists_without_an_environment() {
    let app = common::configure()
        .with_envs([("REVENUECAT_ENVIRONMENTS", "PRODUCTION")])
        .create();
    let mut runner = TestRunner::new(Config::default());
    let inputs = (common::steps(), prop::collection::vec(prop::bool::ANY, 2));

    app.scope(async || {
        let service = app.resolve::<RevenueCat>().await;

        for case in 0..cases() {
            let ((facts, _), listed) = inputs.new_tree(&mut runner).unwrap().current();
            db::table("revenuecat_events").delete().await.unwrap();
            db::table("revenuecat_entitlements").delete().await.unwrap();
            let base = common::now_ms();
            for index in 0..facts.len() {
                common::deliver(&service, base, &facts, index).await.unwrap();
            }
            let before = common::snapshot(&service).await;

            let names = ["pro", "ads_free"];
            let mut subscriber = Subscriber::default();
            subscriber.request_date_ms = Some(common::now_ms());
            for (name, _) in names.iter().zip(&listed).filter(|(_, listed)| **listed) {
                subscriber.entitlements.push(SubscriberEntitlement::new(*name));
            }
            for user_id in common::USERS {
                service
                    .apply_subscriber(&common::user(user_id), &AppUserId::new(user_id), &subscriber)
                    .await
                    .unwrap();
            }

            let after = common::snapshot(&service).await;
            assert_eq!(before.len(), after.len(), "case {case}");
            for (was, is) in before.iter().zip(&after) {
                let kept = names
                    .iter()
                    .zip(&listed)
                    .any(|(name, listed)| *listed && was.entitlement() == *name);
                if kept {
                    assert_eq!(was, is, "case {case}: {facts:#?}");
                } else {
                    assert!(
                        !is.grants_access_at(common::now_ms()),
                        "case {case}: {is:?}\n{facts:#?}"
                    );
                }
            }
        }

        db::table("revenuecat_events").delete().await.unwrap();
        db::table("revenuecat_entitlements").delete().await.unwrap();
    })
    .await;
}

/// A Test Store subscription as RevenueCat answers for it (`tests/fixtures/recorded/`), bought
/// at any time and renewed any number of times, each answer refreshed in turn: the user keeps
/// one entitlement, from the Test Store, that ends at the newest expiry and grants access only
/// while that is ahead. Where sandbox purchases don't count, nothing is stored.
#[laravel::test]
async fn refreshes_through_test_store_renewals_follow_the_newest_answer() {
    for environments in ["PRODUCTION,SANDBOX", "PRODUCTION"] {
        let app = common::configure()
            .with_envs([("REVENUECAT_ENVIRONMENTS", environments)])
            .create();
        follow_test_store_renewals(app, environments.contains("SANDBOX")).await;
    }
}

async fn follow_test_store_renewals(app: laravel::testing::prelude::Application, sandbox_counts: bool) {
    let recorded: serde_json::Value = serde_json::from_slice(
        &std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/recorded/test-store-purchase.json"
        ))
        .unwrap(),
    )
    .unwrap();
    let minute = 60_000_i64;
    let mut runner = TestRunner::new(Config::default());
    let inputs = (
        -120 * minute..60 * minute,
        (60..3600_i64).prop_map(|seconds| seconds * 1000),
        1..6_usize,
        prop::bool::ANY,
    );

    app.scope(async || {
        let service = app.resolve::<RevenueCat>().await;
        let user = common::user("crate-test-user-1");
        let app_user_id = AppUserId::new("crate-test-user-1");
        let (mut granted, mut refused) = (0, 0);

        for case in 0..cases() {
            let (bought_in, period, answers, sandbox) = inputs.new_tree(&mut runner).unwrap().current();
            db::table("revenuecat_entitlements").delete().await.unwrap();
            let bought = (common::now_ms() + bought_in).div_euclid(1000) * 1000;

            for renewal in 0..answers {
                let starts = bought + period * i64::try_from(renewal).unwrap();
                let ends = starts + period;
                let mut answer = recorded.clone();
                answer["request_date_ms"] = json!(common::now_ms());
                answer["subscriber"]["entitlements"]["pro"]["purchase_date"] = json!(date(starts));
                answer["subscriber"]["entitlements"]["pro"]["expires_date"] = json!(date(ends));
                let subscription = &mut answer["subscriber"]["subscriptions"]["pro_monthly"];
                subscription["purchase_date"] = json!(date(starts));
                subscription["expires_date"] = json!(date(ends));
                subscription["is_sandbox"] = json!(sandbox);
                let subscriber = Subscriber::from_response(&answer).unwrap();

                let stored = service
                    .apply_subscriber(&user, &app_user_id, &subscriber)
                    .await
                    .unwrap();

                if sandbox && !sandbox_counts {
                    assert_eq!(stored, Vec::new(), "case {case}, answer {renewal}");
                    refused += usize::from(renewal + 1 == answers);
                    continue;
                }
                assert_eq!(stored.len(), 1, "case {case}, answer {renewal}");
                let pro = &stored[0];
                assert_eq!(pro.store, Some(Store::TestStore), "case {case}");
                let environment = if sandbox {
                    Environment::Sandbox
                } else {
                    Environment::Production
                };
                assert_eq!(pro.environment.as_ref(), Some(&environment), "case {case}");
                assert_eq!(
                    pro.expires_at.map(laravel::time::Timestamp::as_millisecond),
                    Some(ends),
                    "case {case}"
                );
                let grants = ends > common::now_ms() && (sandbox_counts || !sandbox);
                assert_eq!(service.grants_access(pro), grants, "case {case}, answer {renewal}");
                if renewal + 1 == answers {
                    if grants { granted += 1 } else { refused += 1 }
                }
            }
        }

        if cases() >= 20 {
            assert!(granted > 0 && refused > 0, "{granted} granted, {refused} refused");
        }
        db::table("revenuecat_entitlements").delete().await.unwrap();
    })
    .await;
}

/// A time in milliseconds as RevenueCat writes dates.
fn date(ms: i64) -> String {
    laravel::time::Timestamp::from_millisecond(ms).unwrap().to_string()
}

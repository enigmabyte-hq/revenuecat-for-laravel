//! The package inside a Laravel for Rust application: provider, migrations, webhook route,
//! service, event, HTTP client and command.
//!
//! Runs on SQLite unless `DATABASE_URL` names another database, as CI does for PostgreSQL, MySQL
//! and MariaDB.

mod common;

use common::{AUTHORIZATION, Access, applied_minutes_ago, body, configure, configure_with, create, now_ms, user};
use laravel::db;
use laravel::event;
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use revenuecat_for_laravel::{
    AppUserId, Environment, EventType, Handled, InvalidPayload, MAX_EARLY_MS, Replayed, RevenueCat, Store, Subscriber,
    SubscriberEntitlement, UserId, Users, UsersFuture, Verified, WebhookEvent, WebhookProcessed,
};
use serde_json::{Value, json};

const DAY: i64 = 86_400_000;
/// An expiry long after any test runs.
const FAR: i64 = 4_000_000_000_000;

fn purchase(id: &str, event_type: &str, user: &str, at: i64, expires: Option<i64>) -> Value {
    json!({
        "id": id,
        "type": event_type,
        "app_user_id": user,
        "original_app_user_id": "$RCAnonymousID:abc",
        "aliases": ["$RCAnonymousID:abc", user],
        "product_id": "pro_monthly",
        "entitlement_ids": ["pro"],
        "store": "APP_STORE",
        "environment": "PRODUCTION",
        "period_type": "NORMAL",
        "purchased_at_ms": at,
        "expiration_at_ms": expires,
        "event_timestamp_ms": at,
    })
}

async fn deliver(app: &Application, event: &Value) -> TestResponse {
    app.post("/api/revenuecat/webhook")
        .header("authorization", AUTHORIZATION)
        .header("content-type", "application/json")
        .body(body(event))
        .await
}

async fn has_pro(app: &Application, id: &str) -> bool {
    let revenuecat = app.resolve::<RevenueCat>().await;
    revenuecat.has_active(&user(id), Access::Pro).await.unwrap()
}

async fn count(table: &str) -> u64 {
    db::table(table).count().await.unwrap()
}

#[laravel::test(app = create)]
async fn a_purchase_unlocks_the_entitlement(app: Application) {
    let now = now_ms();
    let response = deliver(
        &app,
        &purchase("e1", "INITIAL_PURCHASE", "42", now, Some(now + 30 * DAY)),
    )
    .await;

    response.assert_ok().assert_json_path("status", "processed");
    assert!(has_pro(&app, "42").await);
    assert!(!has_pro(&app, "43").await);

    let revenuecat = app.resolve::<RevenueCat>().await;
    let stored = revenuecat.entitlements(&user("42")).await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].product_id.as_deref(), Some("pro_monthly"));
    assert_eq!(stored[0].store.as_ref().map(Store::as_str), Some("APP_STORE"));
    assert_eq!(stored[0].last_event_id.as_deref(), Some("e1"));
}

#[laravel::test(app = create)]
async fn a_wrong_or_missing_authorization_is_refused(app: Application) {
    let now = now_ms();
    let event = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR));

    app.post("/api/revenuecat/webhook")
        .header("authorization", "Bearer guess")
        .body(body(&event))
        .await
        .assert_status(401)
        .assert_json_path("status", "unauthorized");
    app.post("/api/revenuecat/webhook")
        .body(body(&event))
        .await
        .assert_status(401);

    assert_eq!(count("revenuecat_events").await, 0);
    assert!(!has_pro(&app, "42").await);
}

#[laravel::test]
async fn nothing_is_accepted_without_a_configured_authorization() {
    let app = configure()
        .with_envs([("REVENUECAT_WEBHOOK_AUTHORIZATION", "")])
        .create();

    app.scope(async || {
        app.post("/api/revenuecat/webhook")
            .header("authorization", "")
            .body(body(&purchase("e1", "INITIAL_PURCHASE", "42", now_ms(), Some(FAR))))
            .await
            .assert_status(401);
    })
    .await;
}

#[laravel::test(app = create)]
async fn a_body_that_is_not_an_event_is_refused(app: Application) {
    for bad in ["", "not json", "{}", r#"{"event": {"id": "x"}}"#] {
        app.post("/api/revenuecat/webhook")
            .header("authorization", AUTHORIZATION)
            .body(bad)
            .await
            .assert_status(400)
            .assert_json_path("status", "invalid");
    }

    assert_eq!(count("revenuecat_events").await, 0);
}

#[laravel::test(app = create)]
async fn a_repeated_delivery_is_applied_once(app: Application) {
    let now = now_ms();
    let event = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(now + 30 * DAY));

    deliver(&app, &event).await.assert_json_path("status", "processed");
    deliver(&app, &event)
        .await
        .assert_ok()
        .assert_json_path("status", "duplicate");

    assert_eq!(count("revenuecat_events").await, 1);
}

#[laravel::test(app = create)]
async fn an_older_event_arriving_late_changes_nothing(app: Application) {
    let now = now_ms();
    let renewal = purchase("e2", "RENEWAL", "42", now, Some(now + 30 * DAY));
    let old_expiry = purchase("e1", "EXPIRATION", "42", now - DAY, Some(now - DAY));

    deliver(&app, &renewal).await.assert_ok();
    deliver(&app, &old_expiry).await.assert_json_path("status", "processed");

    assert!(has_pro(&app, "42").await);
    let stored = app
        .resolve::<RevenueCat>()
        .await
        .entitlements(&user("42"))
        .await
        .unwrap();
    assert_eq!(stored[0].last_event_id.as_deref(), Some("e2"));
}

#[laravel::test(app = create)]
async fn a_cancellation_keeps_access_until_expiry_and_an_expiration_ends_it(app: Application) {
    let now = now_ms();

    deliver(
        &app,
        &purchase("e1", "INITIAL_PURCHASE", "42", now - 2, Some(now + DAY)),
    )
    .await;
    deliver(&app, &purchase("e2", "CANCELLATION", "42", now - 1, Some(now + DAY))).await;
    assert!(has_pro(&app, "42").await);

    deliver(&app, &purchase("e3", "EXPIRATION", "42", now, Some(now + DAY))).await;
    assert!(!has_pro(&app, "42").await);
}

#[laravel::test(app = create)]
async fn an_expired_purchase_grants_nothing(app: Application) {
    let now = now_ms();

    deliver(&app, &purchase("e1", "RENEWAL", "42", now, Some(now - 1))).await;

    assert!(!has_pro(&app, "42").await);
}

#[laravel::test(app = create)]
async fn a_customer_who_never_logged_in_is_recorded_but_not_applied(app: Application) {
    let mut event = purchase("e1", "INITIAL_PURCHASE", "$RCAnonymousID:abc", now_ms(), Some(FAR));
    event["aliases"] = json!(["$RCAnonymousID:abc"]);

    deliver(&app, &event)
        .await
        .assert_ok()
        .assert_json_path("status", "ignored");
    deliver(&app, &event).await.assert_json_path("status", "ignored");

    assert_eq!(count("revenuecat_events").await, 1);
    assert_eq!(count("revenuecat_entitlements").await, 0);
}

#[laravel::test(app = create)]
async fn events_that_are_not_about_entitlements_unlock_nothing(app: Application) {
    let now = now_ms();
    for (id, event_type) in [("e1", "TEST"), ("e2", "EXPERIMENT_ENROLLMENT"), ("e3", "TRANSFER")] {
        deliver(&app, &purchase(id, event_type, "42", now, None))
            .await
            .assert_json_path("status", "processed");
    }

    assert_eq!(count("revenuecat_entitlements").await, 0);
}

#[laravel::test(app = create)]
async fn every_entitlement_a_product_grants_is_recorded(app: Application) {
    let mut event = purchase("e1", "INITIAL_PURCHASE", "42", now_ms(), Some(FAR));
    event["entitlement_ids"] = json!(["pro", "ads_free"]);

    deliver(&app, &event).await.assert_ok();

    let revenuecat = app.resolve::<RevenueCat>().await;
    assert!(revenuecat.has_active(&user("42"), Access::Pro).await.unwrap());
    assert!(revenuecat.has_active(&user("42"), Access::AdsFree).await.unwrap());
}

#[laravel::test]
async fn an_event_naming_no_entitlement_uses_the_default() {
    let app = configure()
        .with_envs([("REVENUECAT_DEFAULT_ENTITLEMENT", "pro")])
        .create();

    app.scope(async || {
        let now = now_ms();
        let mut event = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(now + 30 * DAY));
        event["entitlement_ids"] = Value::Null;
        let mut consumable = purchase("e2", "NON_RENEWING_PURCHASE", "43", now, None);
        consumable["entitlement_ids"] = Value::Null;

        deliver(&app, &event).await.assert_ok();
        deliver(&app, &consumable).await.assert_ok();

        assert!(has_pro(&app, "42").await);
        assert!(!has_pro(&app, "43").await);
    })
    .await;
}

#[laravel::test(app = create)]
async fn listeners_hear_about_each_applied_event(app: Application) {
    let events = event::fake();
    let now = now_ms();
    let delivered = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR));

    deliver(&app, &delivered).await.assert_ok();
    deliver(&app, &delivered).await.assert_ok();

    events.assert_dispatched_times::<WebhookProcessed>(1);
    events.assert_dispatched_where::<WebhookProcessed>(|event| {
        event.user_id == "42" && event.event.id == "e1" && event.entitlements.len() == 1
    });
}

#[laravel::test(app = create)]
async fn the_service_reports_what_it_did(app: Application) {
    let revenuecat = app.resolve::<RevenueCat>().await;
    let event = body(&purchase("e1", "RENEWAL", "42", now_ms(), Some(FAR)));

    let handled = revenuecat
        .handle_webhook(Some(AUTHORIZATION), event.as_bytes())
        .await
        .unwrap();

    let Handled::Processed {
        user_id, entitlements, ..
    } = handled
    else {
        panic!("not processed: {handled:?}");
    };
    assert_eq!(user_id, "42");
    assert!(entitlements[0].is_current());
}

/// Maps app user ids of the form `app-<id>` to user `<id>`, and only for users 1 to 9.
struct Prefixed;

impl Users for Prefixed {
    fn find<'a>(&'a self, app_user_ids: &'a [AppUserId]) -> UsersFuture<'a, Option<UserId>> {
        Box::pin(async move {
            Ok(app_user_ids
                .iter()
                .filter_map(|id| id.as_str().strip_prefix("app-"))
                .find(|id| id.len() == 1 && id.chars().all(|c| ('1'..='9').contains(&c)))
                .map(UserId::new))
        })
    }

    fn app_user_id<'a>(&'a self, user_id: &'a UserId) -> UsersFuture<'a, AppUserId> {
        Box::pin(async move { Ok(AppUserId::new(format!("app-{user_id}"))) })
    }
}

fn with_prefixed_users() -> Application {
    configure_with(Prefixed).create()
}

#[laravel::test(app = with_prefixed_users)]
async fn your_own_users_decide_who_an_event_is_for(app: Application) {
    let now = now_ms();

    deliver(&app, &purchase("e1", "INITIAL_PURCHASE", "app-7", now, Some(FAR)))
        .await
        .assert_json_path("status", "processed");
    deliver(&app, &purchase("e2", "INITIAL_PURCHASE", "app-70", now, Some(FAR)))
        .await
        .assert_json_path("status", "ignored");

    assert!(has_pro(&app, "7").await);
    assert!(!has_pro(&app, "app-7").await);
}

fn subscriber_response(now: i64, entitlements: &Value) -> Value {
    json!({
        "request_date_ms": now,
        "subscriber": {
            "original_app_user_id": "app-7",
            "entitlements": entitlements,
            "subscriptions": {
                "pro_monthly": { "store": "app_store", "is_sandbox": false, "period_type": "normal" },
            },
        },
    })
}

#[laravel::test(app = with_prefixed_users)]
async fn a_refresh_asks_revenuecat_and_stores_the_answer(app: Application) {
    let now = now_ms();
    let http = client::fake().with(
        "api.revenuecat.com/v1/subscribers/*",
        subscriber_response(
            now,
            &json!({ "pro": { "product_identifier": "pro_monthly", "expires_date": "2999-01-01T00:00:00Z" } }),
        ),
    );
    let revenuecat = app.resolve::<RevenueCat>().await;

    let entitlements = revenuecat.refresh(&user("7")).await.unwrap();

    assert_eq!(entitlements.len(), 1);
    assert_eq!(entitlements[0].store.as_ref().map(Store::as_str), Some("APP_STORE"));
    assert!(has_pro(&app, "7").await);
    http.assert_sent(|request| {
        request.url() == "https://api.revenuecat.com/v1/subscribers/app-7"
            && request.has_header("authorization", "Bearer sk_test_key")
    });
}

#[laravel::test(app = with_prefixed_users)]
async fn a_refresh_turns_off_what_revenuecat_no_longer_lists(app: Application) {
    let now = now_ms();
    deliver(&app, &purchase("e1", "INITIAL_PURCHASE", "app-7", now - DAY, Some(FAR))).await;
    assert!(has_pro(&app, "7").await);
    let _http = client::fake().with("api.revenuecat.com/*", subscriber_response(now, &json!({})));

    let entitlements = app.resolve::<RevenueCat>().await.refresh(&user("7")).await.unwrap();

    assert_eq!(entitlements.len(), 1);
    assert!(!entitlements[0].active);
    assert_eq!(entitlements[0].last_event_type, None);
    assert!(!has_pro(&app, "7").await);
}

#[laravel::test]
async fn app_user_ids_are_sent_as_one_path_segment() {
    let app = configure().create();

    app.scope(async || {
        let http = client::fake().with("*", subscriber_response(now_ms(), &json!({})));

        app.resolve::<RevenueCat>()
            .await
            .refresh(&user("../admin?x=1"))
            .await
            .unwrap();

        http.assert_sent(|request| request.url() == "https://api.revenuecat.com/v1/subscribers/..%2Fadmin%3Fx%3D1");
    })
    .await;
}

#[laravel::test]
async fn a_refresh_needs_the_secret_key() {
    let app = configure().with_envs([("REVENUECAT_SECRET_KEY", "")]).create();

    app.scope(async || {
        let http = client::fake();

        let error = app.resolve::<RevenueCat>().await.refresh(&user("7")).await.unwrap_err();

        assert!(error.to_string().contains("REVENUECAT_SECRET_KEY"), "{error}");
        http.assert_sent_count(0);
    })
    .await;
}

#[laravel::test]
async fn a_failed_refresh_changes_nothing() {
    let app = configure().create();

    app.scope(async || {
        let _http = client::fake().with("*", 500);

        assert!(app.resolve::<RevenueCat>().await.refresh(&user("7")).await.is_err());
        assert_eq!(count("revenuecat_entitlements").await, 0);
    })
    .await;
}

#[laravel::test(app = with_prefixed_users)]
async fn the_refresh_command_refreshes_one_user(app: Application) {
    let _http = client::fake().with(
        "*",
        subscriber_response(
            now_ms(),
            &json!({ "pro": { "product_identifier": "pro_monthly", "expires_date": null } }),
        ),
    );

    app.command("revenuecat:refresh 7")
        .await
        .assert_successful()
        .assert_error_output_contains("Refreshed 1 entitlements for user 7, 1 active.");
}

#[laravel::test]
async fn the_webhook_can_move_or_be_turned_off() {
    let moved = configure()
        .with_envs([("REVENUECAT_WEBHOOK_PATH", "/billing/revenuecat")])
        .create();
    moved
        .post("/api/billing/revenuecat")
        .header("authorization", AUTHORIZATION)
        .body(body(&purchase("e1", "RENEWAL", "42", 1_765_000_000_000, Some(FAR))))
        .await
        .assert_ok();

    let off = configure().with_envs([("REVENUECAT_WEBHOOK_ROUTE", "false")]).create();
    off.post("/api/revenuecat/webhook")
        .header("authorization", AUTHORIZATION)
        .body("{}")
        .await
        .assert_not_found();
}

#[laravel::test(app = create)]
async fn a_body_in_an_unknown_format_is_kept_for_later(app: Application) {
    let event = purchase("e1", "INITIAL_PURCHASE", "42", now_ms(), Some(FAR));
    let future = json!({ "api_version": "2.0", "event": event }).to_string();

    app.post("/api/revenuecat/webhook")
        .header("authorization", AUTHORIZATION)
        .body(future)
        .await
        .assert_ok()
        .assert_json_path("status", "unsupported");

    assert_eq!(count("revenuecat_events").await, 1);
    assert_eq!(count("revenuecat_entitlements").await, 0);
    let replayed = app.resolve::<RevenueCat>().await.replay().await.unwrap();
    assert_eq!(replayed.unsupported, 1);
    assert_eq!(replayed.processed, 0);
}

static LATE_SIGNED_UP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Knows the customer `late` only once they have signed up.
struct SignsUpLate;

impl Users for SignsUpLate {
    fn find<'a>(&'a self, app_user_ids: &'a [AppUserId]) -> UsersFuture<'a, Option<UserId>> {
        let signed_up = LATE_SIGNED_UP.load(std::sync::atomic::Ordering::SeqCst);
        let found = signed_up && app_user_ids.iter().any(|id| id == "late");

        Box::pin(async move { Ok(found.then(|| user("late"))) })
    }

    fn app_user_id<'a>(&'a self, user_id: &'a UserId) -> UsersFuture<'a, AppUserId> {
        Box::pin(async move { Ok(AppUserId::new(user_id.as_str())) })
    }
}

fn with_late_sign_ups() -> Application {
    configure_with(SignsUpLate).create()
}

#[laravel::test(app = with_late_sign_ups)]
async fn replaying_applies_events_whose_customer_has_since_signed_up(app: Application) {
    let now = now_ms();
    deliver(&app, &purchase("e1", "INITIAL_PURCHASE", "late", now - 1, Some(FAR)))
        .await
        .assert_json_path("status", "ignored");
    deliver(&app, &purchase("e2", "RENEWAL", "late", now, Some(FAR)))
        .await
        .assert_json_path("status", "ignored");

    LATE_SIGNED_UP.store(true, std::sync::atomic::Ordering::SeqCst);
    app.command("revenuecat:replay")
        .await
        .assert_successful()
        .assert_error_output_contains("Applied 2 events.");

    assert!(has_pro(&app, "late").await);
    let stored = app
        .resolve::<RevenueCat>()
        .await
        .entitlements(&user("late"))
        .await
        .unwrap();
    assert_eq!(stored[0].last_event_id.as_deref(), Some("e2"));
    assert_eq!(
        app.resolve::<RevenueCat>().await.replay().await.unwrap(),
        Replayed::default()
    );
}

#[laravel::test(app = create)]
async fn is_current_compares_the_expiry_with_the_current_time(app: Application) {
    let now = now_ms();
    deliver(
        &app,
        &purchase("e1", "INITIAL_PURCHASE", "42", now - 2 * DAY, Some(now + DAY)),
    )
    .await;
    deliver(
        &app,
        &purchase("e2", "INITIAL_PURCHASE", "43", now - 2 * DAY, Some(now - DAY)),
    )
    .await;
    let revenuecat = app.resolve::<RevenueCat>().await;

    assert!(revenuecat.entitlements(&user("42")).await.unwrap()[0].is_current());
    assert!(!revenuecat.entitlements(&user("43")).await.unwrap()[0].is_current());

    deliver(&app, &purchase("e3", "EXPIRATION", "42", now - DAY, Some(now + DAY))).await;
    assert!(!revenuecat.entitlements(&user("42")).await.unwrap()[0].is_current());
}

#[laravel::test(app = create)]
async fn an_event_without_a_time_counts_as_produced_when_it_arrived(app: Application) {
    let mut event = purchase("e1", "INITIAL_PURCHASE", "42", now_ms(), Some(FAR));
    event.as_object_mut().unwrap().remove("event_timestamp_ms");

    let before = now_ms();
    deliver(&app, &event).await.assert_ok();
    let after = now_ms();

    let stored = app
        .resolve::<RevenueCat>()
        .await
        .entitlements(&user("42"))
        .await
        .unwrap();
    let at = stored[0].last_event_at.as_millisecond();
    assert!((before..=after).contains(&at), "{before} <= {at} <= {after}");
}

#[laravel::test(app = create)]
async fn replaying_counts_stored_bodies_it_cannot_read(app: Application) {
    db::table("revenuecat_events")
        .insert(db::values! {
            event_key: "0".repeat(64).as_str(),
            event_id: "broken",
            type: "UNKNOWN",
            payload: "not json",
            received_at: now_ms(),
        })
        .await
        .unwrap();
    let revenuecat = app.resolve::<RevenueCat>().await;

    let replayed = revenuecat.replay().await.unwrap();

    let mut expected = Replayed::default();
    expected.unreadable = 1;
    assert_eq!(replayed, expected);
}

#[laravel::test(app = with_prefixed_users)]
async fn a_refresh_leaves_alone_what_has_already_ended(app: Application) {
    let now = now_ms();
    // Ended early by an expiration, and ran out exactly when RevenueCat answered.
    deliver(
        &app,
        &purchase("e1", "INITIAL_PURCHASE", "app-7", now - 3 * DAY, Some(FAR)),
    )
    .await;
    deliver(&app, &purchase("e2", "EXPIRATION", "app-7", now - 2 * DAY, None)).await;
    let mut ran_out = purchase("e3", "RENEWAL", "app-7", now - DAY, Some(now));
    ran_out["product_id"] = json!("pro_yearly");
    deliver(&app, &ran_out).await;
    let _http = client::fake().with("api.revenuecat.com/*", subscriber_response(now, &json!({})));

    let entitlements = app.resolve::<RevenueCat>().await.refresh(&user("7")).await.unwrap();

    let types: Vec<&str> = entitlements
        .iter()
        .map(|e| e.last_event_type.as_ref().map_or("", EventType::as_str))
        .collect();
    assert_eq!(types, ["EXPIRATION", "RENEWAL"]);
}

fn lifetime(id: &str, event_type: &str, user: &str, at: i64) -> Value {
    let mut event = purchase(id, event_type, user, at, None);
    event["product_id"] = json!("pro_lifetime");
    event
}

#[laravel::test(app = create)]
async fn a_refunded_lifetime_purchase_loses_access_until_the_refund_is_reversed(app: Application) {
    let now = now_ms();
    deliver(&app, &lifetime("e1", "NON_RENEWING_PURCHASE", "42", now - 2 * DAY)).await;
    assert!(has_pro(&app, "42").await);

    let mut refund = lifetime("e2", "CANCELLATION", "42", now - DAY);
    refund["cancel_reason"] = json!("CUSTOMER_SUPPORT");
    deliver(&app, &refund).await.assert_json_path("status", "processed");
    assert!(!has_pro(&app, "42").await);

    deliver(&app, &lifetime("e3", "REFUND_REVERSED", "42", now)).await;
    assert!(has_pro(&app, "42").await);
}

fn production_only() -> Application {
    configure_with(Prefixed)
        .with_envs([("REVENUECAT_ENVIRONMENTS", "PRODUCTION")])
        .create()
}

#[laravel::test(app = production_only)]
async fn sandbox_purchases_grant_nothing_unless_accepted(app: Application) {
    let now = now_ms();
    let mut sandbox = purchase("e1", "INITIAL_PURCHASE", "app-4", now, Some(now + 30 * DAY));
    sandbox["environment"] = json!("SANDBOX");

    deliver(&app, &sandbox)
        .await
        .assert_ok()
        .assert_json_path("status", "other_environment");

    assert!(!has_pro(&app, "4").await);
    assert_eq!(count("revenuecat_entitlements").await, 0);
    assert_eq!(
        app.resolve::<RevenueCat>()
            .await
            .replay()
            .await
            .unwrap()
            .other_environment,
        1
    );
}

#[laravel::test]
async fn sandbox_purchases_grant_access_outside_production() {
    let app = create();

    app.scope(async || {
        let now = now_ms();
        let mut sandbox = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(now + 30 * DAY));
        sandbox["environment"] = json!("SANDBOX");

        deliver(&app, &sandbox).await.assert_json_path("status", "processed");

        assert!(has_pro(&app, "42").await);
    })
    .await;
}

#[laravel::test(app = production_only)]
async fn a_sandbox_row_stored_earlier_grants_nothing(app: Application) {
    let now = now_ms();
    deliver(
        &app,
        &purchase("e1", "INITIAL_PURCHASE", "app-4", now, Some(now + 30 * DAY)),
    )
    .await;
    db::table("revenuecat_entitlements")
        .update(db::values! { environment: "SANDBOX" })
        .await
        .unwrap();

    assert!(!has_pro(&app, "4").await);

    let revenuecat = app.resolve::<RevenueCat>().await;
    let stored = revenuecat.entitlements(&user("4")).await.unwrap();
    assert!(stored[0].is_current());
    assert!(!revenuecat.grants_access(&stored[0]));
}

#[laravel::test(app = production_only)]
async fn a_refresh_ignores_sandbox_purchases(app: Application) {
    let now = now_ms();
    let mut response = subscriber_response(
        now,
        &json!({ "pro": { "product_identifier": "pro_monthly", "expires_date": "2999-01-01T00:00:00Z" } }),
    );
    response["subscriber"]["subscriptions"] = json!({ "pro_monthly": { "is_sandbox": true, "store": "app_store" } });
    let _http = client::fake().with("api.revenuecat.com/*", response);

    let entitlements = app.resolve::<RevenueCat>().await.refresh(&user("7")).await.unwrap();

    assert_eq!(entitlements, []);
}

#[laravel::test(app = create)]
async fn a_transfer_ends_access_for_the_user_it_moved_purchases_from(app: Application) {
    let now = now_ms();
    deliver(&app, &lifetime("e1", "NON_RENEWING_PURCHASE", "42", now - DAY)).await;
    let mut other = lifetime("e2", "NON_RENEWING_PURCHASE", "42", now - DAY);
    other["app_user_id"] = json!("$RCAnonymousID:web");
    other["aliases"] = json!(["$RCAnonymousID:web", "42"]);
    other["product_id"] = json!("pro_web");
    deliver(&app, &other).await;

    let transfer = json!({
        "id": "e3",
        "type": "TRANSFER",
        "transferred_from": ["42", "$RCAnonymousID:abc"],
        "transferred_to": ["43"],
        "event_timestamp_ms": now,
    });
    deliver(&app, &transfer).await.assert_json_path("status", "processed");

    let stored = app
        .resolve::<RevenueCat>()
        .await
        .entitlements(&user("42"))
        .await
        .unwrap();
    let pro_lifetime = stored
        .iter()
        .find(|e| e.product_id.as_deref() == Some("pro_lifetime"))
        .unwrap();
    assert!(!pro_lifetime.is_current());
    assert_eq!(pro_lifetime.last_event_type, Some(EventType::Transfer));
    // Bought under another app user id, which the transfer doesn't name.
    assert!(has_pro(&app, "42").await);
}

#[laravel::test(app = create)]
async fn a_transfer_between_ids_of_the_same_user_ends_nothing(app: Application) {
    let now = now_ms();
    deliver(&app, &lifetime("e1", "NON_RENEWING_PURCHASE", "42", now - DAY)).await;

    let transfer = json!({
        "id": "e2",
        "type": "TRANSFER",
        "transferred_from": ["42"],
        "transferred_to": ["42"],
        "event_timestamp_ms": now,
    });
    deliver(&app, &transfer).await;

    assert!(has_pro(&app, "42").await);
}

#[laravel::test(app = create)]
async fn an_expiration_ends_an_unconfirmed_temporary_grant(app: Application) {
    let now = now_ms();
    let grant = json!({
        "id": "e1",
        "type": "TEMPORARY_ENTITLEMENT_GRANT",
        "app_user_id": "42",
        "entitlement_ids": ["pro"],
        "store": "APP_STORE",
        "event_timestamp_ms": now - 1_000,
    });
    deliver(&app, &grant).await;
    assert!(has_pro(&app, "42").await);

    deliver(&app, &purchase("e2", "EXPIRATION", "42", now, Some(now))).await;

    assert!(!has_pro(&app, "42").await);
}

#[laravel::test(app = create)]
async fn an_ending_event_wins_a_tie(app: Application) {
    let now = now_ms();
    deliver(&app, &purchase("e1", "EXPIRATION", "42", now, Some(now + 30 * DAY))).await;
    deliver(&app, &purchase("e2", "RENEWAL", "42", now, Some(now + 30 * DAY))).await;

    assert!(!has_pro(&app, "42").await);
}

#[laravel::test(app = create)]
async fn a_replayed_event_without_a_time_counts_from_its_first_delivery(app: Application) {
    use sha2::{Digest, Sha256};

    let now = now_ms();
    let mut late = purchase("e1", "EXPIRATION", "42", now, Some(now + 30 * DAY));
    late.as_object_mut().unwrap().remove("event_timestamp_ms");
    let key = Sha256::digest(b"e1")
        .iter()
        .fold(String::new(), |key, byte| key + &format!("{byte:02x}"));
    db::table("revenuecat_events")
        .insert(db::values! {
            event_key: key.as_str(),
            event_id: "e1",
            type: "EXPIRATION",
            payload: body(&late).as_str(),
            received_at: now - 2 * DAY,
        })
        .await
        .unwrap();
    let events = event::fake();

    deliver(&app, &purchase("e2", "RENEWAL", "42", now - DAY, Some(now + 30 * DAY))).await;
    let replayed = app.resolve::<RevenueCat>().await.replay().await.unwrap();

    assert_eq!(replayed.processed, 1);
    assert!(has_pro(&app, "42").await);
    events.assert_dispatched_where::<WebhookProcessed>(|event| event.event.id == "e1" && event.replayed);
    events.assert_dispatched_where::<WebhookProcessed>(|event| event.event.id == "e2" && !event.replayed);
}

#[laravel::test]
async fn a_short_webhook_authorization_stops_the_application_from_booting() {
    let error = outside_production(&[("REVENUECAT_WEBHOOK_AUTHORIZATION", "Bearer s3cret")])
        .create()
        .boot()
        .await
        .expect_err("booting should fail")
        .to_string();

    assert!(error.contains("at least 32 characters"), "{error}");
}

#[laravel::test(app = create)]
async fn pruning_deletes_only_events_applied_long_ago(app: Application) {
    let now = now_ms();
    deliver(
        &app,
        &purchase("old", "INITIAL_PURCHASE", "42", now - 100 * DAY, Some(FAR)),
    )
    .await;
    deliver(&app, &purchase("new", "RENEWAL", "42", now, Some(FAR))).await;
    deliver(
        &app,
        &purchase("unapplied", "RENEWAL", "$RCAnonymousID:x", now, Some(FAR)),
    )
    .await;
    db::table("revenuecat_events")
        .filter(db::col("event_id").eq("old"))
        .update(db::values! { processed_at: now - 91 * DAY })
        .await
        .unwrap();

    app.command("revenuecat:prune")
        .await
        .assert_successful()
        .assert_error_output_contains("Deleted 1 webhook events applied more than 90 days ago.");

    assert_eq!(count("revenuecat_events").await, 2);
}

#[laravel::test(app = create)]
async fn a_transfer_to_a_customer_who_is_not_a_user_ends_the_previous_owners_access(app: Application) {
    let events = event::fake();
    let now = now_ms();
    deliver(&app, &lifetime("e1", "NON_RENEWING_PURCHASE", "42", now - DAY)).await;

    let transfer = json!({
        "id": "e2",
        "type": "TRANSFER",
        "environment": "PRODUCTION",
        "transferred_from": ["42"],
        "transferred_to": ["$RCAnonymousID:new"],
        "event_timestamp_ms": now - 1,
    });
    deliver(&app, &transfer).await.assert_json_path("status", "processed");

    assert!(!has_pro(&app, "42").await);
    events.assert_dispatched_where::<WebhookProcessed>(|event| {
        event.event.id == "e2" && event.user_id == "42" && event.entitlements.len() == 1
    });
    deliver(&app, &transfer).await.assert_json_path("status", "duplicate");
}

#[laravel::test(app = create)]
async fn a_transfer_between_customers_who_are_not_users_is_left_unapplied(app: Application) {
    let transfer = json!({
        "id": "e1",
        "type": "TRANSFER",
        "transferred_from": ["$RCAnonymousID:old"],
        "transferred_to": ["$RCAnonymousID:new"],
        "event_timestamp_ms": now_ms() - 1,
    });

    deliver(&app, &transfer).await.assert_json_path("status", "ignored");
    deliver(&app, &transfer).await.assert_json_path("status", "ignored");
}

#[laravel::test(app = create)]
async fn a_subscription_event_without_an_expiry_is_kept_for_later(app: Application) {
    let now = now_ms();
    deliver(&app, &purchase("e1", "RENEWAL", "42", now - 1, None))
        .await
        .assert_ok()
        .assert_json_path("status", "incomplete");

    assert!(!has_pro(&app, "42").await);
    assert_eq!(count("revenuecat_events").await, 1);
    assert_eq!(count("revenuecat_entitlements").await, 0);
    let replayed = app.resolve::<RevenueCat>().await.replay().await.unwrap();
    let mut expected = Replayed::default();
    expected.incomplete = 1;
    assert_eq!(replayed, expected);
    app.command("revenuecat:replay")
        .await
        .assert_successful()
        .assert_error_output_contains("1 without an expiry");
}

#[laravel::test(app = create)]
async fn a_subscription_event_without_an_expiry_leaves_the_purchase_as_it_was(app: Application) {
    let now = now_ms();
    deliver(
        &app,
        &purchase("e1", "INITIAL_PURCHASE", "42", now - 2, Some(now + DAY)),
    )
    .await;
    deliver(&app, &purchase("e2", "RENEWAL", "42", now - 1, None)).await;

    let stored = app
        .resolve::<RevenueCat>()
        .await
        .entitlements(&user("42"))
        .await
        .unwrap();
    assert_eq!(stored[0].last_event_id.as_deref(), Some("e1"));
    assert_eq!(
        stored[0].expires_at.map(laravel::time::Timestamp::as_millisecond),
        Some(now + DAY)
    );
}

#[laravel::test(app = create)]
async fn a_subscription_cancelled_by_customer_support_loses_access_at_once(app: Application) {
    let now = now_ms();
    deliver(
        &app,
        &purchase("e1", "INITIAL_PURCHASE", "42", now - 2, Some(now + 30 * DAY)),
    )
    .await;
    let mut refund = purchase("e2", "CANCELLATION", "42", now - 1, Some(now + 30 * DAY));
    refund["cancel_reason"] = json!("CUSTOMER_SUPPORT");
    deliver(&app, &refund).await.assert_json_path("status", "processed");

    assert!(!has_pro(&app, "42").await);

    deliver(
        &app,
        &purchase("e3", "REFUND_REVERSED", "42", now, Some(now + 30 * DAY)),
    )
    .await;
    assert!(has_pro(&app, "42").await);
}

#[laravel::test]
async fn an_unknown_environment_name_stops_the_application_from_booting() {
    let error = outside_production(&[("REVENUECAT_ENVIRONMENTS", "PRODUCTION,STAGING")])
        .create()
        .boot()
        .await
        .expect_err("booting should fail")
        .to_string();

    assert!(error.contains("REVENUECAT_ENVIRONMENTS names `STAGING`"), "{error}");
}

#[laravel::test(app = production_only)]
async fn a_purchase_that_names_no_environment_grants_nothing_where_sandbox_does_not(app: Application) {
    let now = now_ms();
    let mut unnamed = purchase("e1", "INITIAL_PURCHASE", "app-4", now, Some(now + 30 * DAY));
    unnamed["environment"] = Value::Null;
    deliver(&app, &unnamed)
        .await
        .assert_json_path("status", "other_environment");
    let mut odd = purchase("e2", "INITIAL_PURCHASE", "app-4", now, Some(now + 30 * DAY));
    odd["environment"] = json!("STAGING");
    deliver(&app, &odd)
        .await
        .assert_json_path("status", "other_environment");

    assert!(!has_pro(&app, "4").await);
    assert_eq!(count("revenuecat_entitlements").await, 0);
}

#[laravel::test]
async fn a_purchase_that_names_no_environment_counts_where_sandbox_does() {
    let app = create();

    app.scope(async || {
        let now = now_ms();
        let mut unnamed = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(now + 30 * DAY));
        unnamed["environment"] = Value::Null;

        deliver(&app, &unnamed).await.assert_json_path("status", "processed");

        assert!(has_pro(&app, "42").await);
    })
    .await;
}

#[laravel::test(app = production_only)]
async fn an_ending_event_and_a_temporary_grant_apply_without_an_environment(app: Application) {
    let now = now_ms();
    deliver(
        &app,
        &purchase("e1", "INITIAL_PURCHASE", "app-4", now - 2, Some(now + 30 * DAY)),
    )
    .await;
    let mut expiration = purchase("e2", "EXPIRATION", "app-4", now - 1, Some(now - 1));
    expiration["environment"] = Value::Null;
    deliver(&app, &expiration).await.assert_json_path("status", "processed");
    assert!(!has_pro(&app, "4").await);

    let grant = json!({
        "id": "e3",
        "type": "TEMPORARY_ENTITLEMENT_GRANT",
        "app_user_id": "app-5",
        "entitlement_ids": ["pro"],
        "store": "APP_STORE",
        "event_timestamp_ms": now,
    });
    deliver(&app, &grant).await.assert_json_path("status", "processed");
    assert!(has_pro(&app, "5").await);
}

#[laravel::test(app = production_only)]
async fn a_refresh_ignores_purchases_whose_environment_is_not_known(app: Application) {
    let now = now_ms();
    let mut response = subscriber_response(
        now,
        &json!({ "pro": { "product_identifier": "pro_yearly", "expires_date": "2999-01-01T00:00:00Z" } }),
    );
    response["subscriber"]["subscriptions"] = json!({});
    let _http = client::fake().with("api.revenuecat.com/*", response);

    let entitlements = app.resolve::<RevenueCat>().await.refresh(&user("7")).await.unwrap();

    assert_eq!(entitlements, []);
}

#[laravel::test(app = create)]
async fn an_event_dated_after_it_arrived_counts_from_when_it_arrived(app: Application) {
    let now = now_ms();
    deliver(
        &app,
        &purchase("e1", "INITIAL_PURCHASE", "42", now + 400 * DAY, Some(now + 30 * DAY)),
    )
    .await;
    let stored = app
        .resolve::<RevenueCat>()
        .await
        .entitlements(&user("42"))
        .await
        .unwrap();
    let recorded = stored[0].last_event_at.as_millisecond();
    assert!(
        recorded >= now + 300_000 && recorded <= now_ms() + 300_000,
        "{recorded}"
    );

    // Five minutes on, an event dated when it arrives is the newer one.
    db::table("revenuecat_entitlements")
        .update(db::values! { last_event_at: recorded - 300_001 })
        .await
        .unwrap();
    let now = now_ms();
    deliver(&app, &purchase("e2", "EXPIRATION", "42", now, Some(now))).await;

    assert!(!has_pro(&app, "42").await);
}

#[laravel::test(app = create)]
async fn a_delivery_is_verified_before_it_is_processed(app: Application) {
    let revenuecat = app.resolve::<RevenueCat>().await;
    let now = now_ms();
    let event = body(&purchase("e1", "RENEWAL", "42", now, Some(now + DAY)));

    assert_eq!(
        revenuecat.verify(None, event.as_bytes()).unwrap_err(),
        Handled::Unauthorized
    );
    assert_eq!(
        revenuecat.verify(Some("Bearer wrong"), event.as_bytes()).unwrap_err(),
        Handled::Unauthorized
    );
    assert_eq!(
        revenuecat.verify(Some(AUTHORIZATION), b"nope").unwrap_err(),
        Handled::Invalid(InvalidPayload::NotJson)
    );
    assert_eq!(
        revenuecat.verify(Some("Bearer wrong"), b"nope").unwrap_err(),
        Handled::Unauthorized
    );

    let verified = revenuecat.verify(Some(AUTHORIZATION), event.as_bytes()).unwrap();
    assert_eq!(verified.event().id, "e1");
    assert_eq!(verified.event_type, "RENEWAL");
    let handled = revenuecat.process(&verified).await.unwrap();
    assert_eq!(handled.as_str(), "processed");
    assert!(has_pro(&app, "42").await);
}

#[laravel::test(app = create)]
async fn pruning_can_also_delete_events_left_unapplied_long_ago(app: Application) {
    let now = now_ms();
    deliver(&app, &purchase("applied", "RENEWAL", "42", now, Some(FAR))).await;
    deliver(&app, &purchase("old", "RENEWAL", "$RCAnonymousID:x", now, Some(FAR))).await;
    deliver(&app, &purchase("recent", "RENEWAL", "$RCAnonymousID:y", now, Some(FAR))).await;
    db::table("revenuecat_events")
        .filter(db::col("event_id").eq("old"))
        .update(db::values! { received_at: now - 31 * DAY })
        .await
        .unwrap();

    app.command("revenuecat:prune")
        .await
        .assert_successful()
        .assert_error_output_contains("Deleted 0 webhook events applied more than 90 days ago.");
    assert_eq!(count("revenuecat_events").await, 3);

    app.command("revenuecat:prune --unapplied-days 30")
        .await
        .assert_successful()
        .assert_error_output_contains("Deleted 1 webhook events left unapplied for more than 30 days.");

    assert_eq!(count("revenuecat_events").await, 2);
    assert_eq!(
        db::table("revenuecat_events")
            .filter(db::col("event_id").eq("old"))
            .count()
            .await
            .unwrap(),
        0
    );
}

#[laravel::test(app = create)]
async fn of_two_events_from_the_same_moment_that_grant_access_the_later_arrival_is_kept(app: Application) {
    let now = now_ms();
    deliver(&app, &purchase("e1", "RENEWAL", "42", now, Some(now + DAY))).await;
    deliver(&app, &purchase("e2", "RENEWAL", "42", now, Some(now + 2 * DAY))).await;

    let stored = app
        .resolve::<RevenueCat>()
        .await
        .entitlements(&user("42"))
        .await
        .unwrap();
    assert_eq!(stored[0].last_event_id.as_deref(), Some("e2"));
    assert_eq!(
        stored[0].expires_at.map(laravel::time::Timestamp::as_millisecond),
        Some(now + 2 * DAY)
    );

    deliver(&app, &purchase("e3", "EXPIRATION", "42", now, Some(now))).await;
    deliver(&app, &purchase("e4", "EXPIRATION", "42", now, Some(now - 1))).await;
    let stored = app
        .resolve::<RevenueCat>()
        .await
        .entitlements(&user("42"))
        .await
        .unwrap();
    assert_eq!(stored[0].last_event_id.as_deref(), Some("e4"));
}

#[laravel::test(app = create)]
async fn a_transfer_leaves_alone_what_had_already_ended(app: Application) {
    let now = now_ms();
    deliver(
        &app,
        &purchase("e1", "INITIAL_PURCHASE", "42", now - 3 * DAY, Some(FAR)),
    )
    .await;
    deliver(
        &app,
        &purchase("e2", "EXPIRATION", "42", now - 2 * DAY, Some(now - 2 * DAY)),
    )
    .await;

    let transfer = json!({
        "id": "e3",
        "type": "TRANSFER",
        "environment": "PRODUCTION",
        "transferred_from": ["42"],
        "transferred_to": ["43"],
        "event_timestamp_ms": now - DAY,
    });
    deliver(&app, &transfer).await.assert_json_path("status", "processed");

    let stored = app
        .resolve::<RevenueCat>()
        .await
        .entitlements(&user("42"))
        .await
        .unwrap();
    assert_eq!(stored[0].last_event_type, Some(EventType::Expiration));
    assert_eq!(stored[0].last_event_id.as_deref(), Some("e2"));
}

fn billing_issue(now: i64) -> Value {
    let mut issue = purchase("e1", "BILLING_ISSUE", "42", now - 1, Some(now - DAY));
    issue["grace_period_expiration_at_ms"] = json!(now + DAY);
    issue
}

fn in_grace_period(now: i64) -> Value {
    subscriber_response(
        now,
        &json!({ "pro": {
            "product_identifier": "pro_monthly",
            "expires_date": now - DAY,
            "grace_period_expires_date": now + DAY,
        } }),
    )
}

#[laravel::test(app = create)]
async fn a_billing_grace_period_keeps_access_past_the_expiry(app: Application) {
    let now = now_ms();
    deliver(&app, &billing_issue(now))
        .await
        .assert_json_path("status", "processed");

    assert!(has_pro(&app, "42").await);

    let _http = client::fake().with("api.revenuecat.com/*", in_grace_period(now));
    let refreshed = app.resolve::<RevenueCat>().await.refresh(&user("42")).await.unwrap();
    assert_eq!(
        refreshed[0].expires_at.map(laravel::time::Timestamp::as_millisecond),
        Some(now + DAY)
    );
    assert!(has_pro(&app, "42").await);
}

fn without_grace_periods() -> Application {
    configure().with_envs([("REVENUECAT_GRACE_PERIODS", "false")]).create()
}

#[laravel::test(app = without_grace_periods)]
async fn access_ends_at_the_expiry_where_grace_periods_do_not_count(app: Application) {
    let now = now_ms();
    deliver(&app, &billing_issue(now))
        .await
        .assert_json_path("status", "processed");

    assert!(!has_pro(&app, "42").await);
    let revenuecat = app.resolve::<RevenueCat>().await;
    let stored = revenuecat.entitlements(&user("42")).await.unwrap();
    assert_eq!(
        stored[0].expires_at.map(laravel::time::Timestamp::as_millisecond),
        Some(now - DAY)
    );

    let _http = client::fake().with("api.revenuecat.com/*", in_grace_period(now));
    let refreshed = revenuecat.refresh(&user("42")).await.unwrap();
    assert_eq!(
        refreshed[0].expires_at.map(laravel::time::Timestamp::as_millisecond),
        Some(now - DAY)
    );
    assert!(!has_pro(&app, "42").await);
}

#[laravel::test(app = create)]
async fn an_expiration_ends_only_a_temporary_grant_of_the_same_entitlement(app: Application) {
    let now = now_ms();
    let grant = json!({
        "id": "e1",
        "type": "TEMPORARY_ENTITLEMENT_GRANT",
        "app_user_id": "42",
        "entitlement_ids": ["ads_free"],
        "store": "APP_STORE",
        "event_timestamp_ms": now - 3_000,
    });
    deliver(&app, &grant).await;
    let mut other_product = lifetime("e2", "NON_RENEWING_PURCHASE", "42", now - 2_000);
    other_product["product_id"] = json!("pro_lifetime_web");
    deliver(&app, &other_product).await;

    deliver(
        &app,
        &purchase("e3", "EXPIRATION", "42", now - 1_000, Some(now - 1_000)),
    )
    .await;

    let revenuecat = app.resolve::<RevenueCat>().await;
    assert!(revenuecat.has_active(&user("42"), Access::AdsFree).await.unwrap());
    assert!(has_pro(&app, "42").await);
    let stored = revenuecat.entitlements(&user("42")).await.unwrap();
    let types: Vec<&str> = stored
        .iter()
        .map(|e| e.last_event_type.as_ref().map_or("", EventType::as_str))
        .collect();
    assert_eq!(
        types,
        ["TEMPORARY_ENTITLEMENT_GRANT", "NON_RENEWING_PURCHASE", "EXPIRATION"]
    );
}

#[laravel::test(app = create)]
async fn an_event_whose_values_do_not_fit_is_refused_and_nothing_is_stored(app: Application) {
    let now = now_ms();
    let long = "x".repeat(256);
    let mut cases = Vec::new();
    for field in ["id", "app_user_id", "product_id"] {
        let mut event = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR));
        event[field] = json!(long);
        cases.push(event);
    }
    let mut entitlement = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR));
    entitlement["entitlement_ids"] = json!(["pro", long]);
    cases.push(entitlement);
    for (field, most) in [("type", 64), ("store", 32), ("environment", 32), ("period_type", 32)] {
        let mut event = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR));
        event[field] = json!("X".repeat(most + 1));
        cases.push(event);
    }

    for event in &cases {
        deliver(&app, event)
            .await
            .assert_status(400)
            .assert_json_path("status", "invalid");
    }

    assert_eq!(count("revenuecat_events").await, 0);
    assert_eq!(count("revenuecat_entitlements").await, 0);
}

#[laravel::test(app = create)]
async fn an_event_whose_values_just_fit_is_stored(app: Application) {
    let now = now_ms();
    let user_id = "u".repeat(255);
    let mut event = purchase(&"e".repeat(255), "INITIAL_PURCHASE", &user_id, now, Some(FAR));
    event["product_id"] = json!("p".repeat(255));
    event["entitlement_ids"] = json!(["é".repeat(255)]);
    event["store"] = json!("S".repeat(32));
    event["period_type"] = json!("P".repeat(32));

    deliver(&app, &event).await.assert_json_path("status", "processed");

    let stored = app
        .resolve::<RevenueCat>()
        .await
        .entitlements(&user(&user_id))
        .await
        .unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].entitlement, "é".repeat(255));
    assert_eq!(stored[0].product_id.as_deref(), Some("p".repeat(255).as_str()));
    assert_eq!(stored[0].last_event_id.as_deref(), Some("e".repeat(255).as_str()));
}

#[laravel::test(app = with_prefixed_users)]
async fn a_refresh_whose_values_do_not_fit_fails_and_changes_nothing(app: Application) {
    let now = now_ms();
    deliver(&app, &purchase("e1", "INITIAL_PURCHASE", "app-7", now - DAY, Some(FAR))).await;
    let revenuecat = app.resolve::<RevenueCat>().await;
    let before = revenuecat.entitlements(&user("7")).await.unwrap();

    for (entitlement, product) in [
        ("e".repeat(256), "pro_monthly".to_owned()),
        ("pro".to_owned(), "p".repeat(256)),
    ] {
        let mut entitlements = serde_json::Map::new();
        entitlements.insert(
            entitlement,
            json!({ "product_identifier": product, "expires_date": "2999-01-01T00:00:00Z" }),
        );
        let _http = client::fake().with(
            "api.revenuecat.com/*",
            subscriber_response(now, &Value::Object(entitlements)),
        );

        let error = revenuecat.refresh(&user("7")).await.unwrap_err().to_string();

        assert!(error.contains("longer than 255 characters"), "{error}");
        assert_eq!(revenuecat.entitlements(&user("7")).await.unwrap(), before);
    }
}

/// Takes every customer for a user whose id is the app user id four times over.
struct Quadrupled;

impl Users for Quadrupled {
    fn find<'a>(&'a self, app_user_ids: &'a [AppUserId]) -> UsersFuture<'a, Option<UserId>> {
        Box::pin(async move { Ok(app_user_ids.first().map(|id| UserId::new(id.as_str().repeat(4)))) })
    }

    fn app_user_id<'a>(&'a self, user_id: &'a UserId) -> UsersFuture<'a, AppUserId> {
        Box::pin(async move { Ok(AppUserId::new(user_id.as_str())) })
    }
}

fn with_quadrupled_users() -> Application {
    configure_with(Quadrupled).create()
}

#[laravel::test(app = with_quadrupled_users)]
async fn an_event_for_a_user_id_that_does_not_fit_is_recorded_but_not_applied(app: Application) {
    let now = now_ms();
    deliver(
        &app,
        &purchase("e1", "INITIAL_PURCHASE", &"u".repeat(64), now, Some(FAR)),
    )
    .await
    .assert_ok()
    .assert_json_path("status", "ignored");
    assert_eq!(count("revenuecat_events").await, 1);
    assert_eq!(count("revenuecat_entitlements").await, 0);

    let fits = "u".repeat(63);
    deliver(&app, &purchase("e2", "INITIAL_PURCHASE", &fits, now, Some(FAR)))
        .await
        .assert_json_path("status", "processed");
    let revenuecat = app.resolve::<RevenueCat>().await;
    assert_eq!(revenuecat.entitlements(&user(&fits.repeat(4))).await.unwrap().len(), 1);

    // A transfer away from such a user is about no user either.
    let mut transfer = purchase("e3", "TRANSFER", "$RCAnonymousID:x", now, None);
    transfer["original_app_user_id"] = json!(null);
    transfer["aliases"] = json!([]);
    transfer["transferred_to"] = json!(["$RCAnonymousID:x"]);
    transfer["transferred_from"] = json!(["v".repeat(64)]);
    assert!(matches!(
        revenuecat
            .process(&Verified::trusted(
                WebhookEvent::from_body(body(&transfer).as_bytes()).unwrap()
            ))
            .await
            .unwrap(),
        Handled::Processed { .. } | Handled::Ignored { .. }
    ));

    let error = revenuecat
        .apply_subscriber(
            &user(&"u".repeat(256)),
            &AppUserId::new("a"),
            &revenuecat_for_laravel::Subscriber::from_response(&json!({ "subscriber": {} })).unwrap(),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("longer than 255 characters"), "{error}");
}

/// Takes every customer for a user whose id ends in a NUL character.
struct NulEnded;

impl Users for NulEnded {
    fn find<'a>(&'a self, app_user_ids: &'a [AppUserId]) -> UsersFuture<'a, Option<UserId>> {
        Box::pin(async move { Ok(app_user_ids.first().map(|id| UserId::new(format!("{id}\0")))) })
    }

    fn app_user_id<'a>(&'a self, user_id: &'a UserId) -> UsersFuture<'a, AppUserId> {
        Box::pin(async move { Ok(AppUserId::new(user_id.as_str())) })
    }
}

fn with_nul_ended_users() -> Application {
    configure_with(NulEnded).create()
}

#[laravel::test(app = with_nul_ended_users)]
async fn an_event_for_a_user_id_with_a_nul_character_is_recorded_but_not_applied(app: Application) {
    deliver(&app, &purchase("e1", "INITIAL_PURCHASE", "42", now_ms(), Some(FAR)))
        .await
        .assert_ok()
        .assert_json_path("status", "ignored");

    assert_eq!(count("revenuecat_events").await, 1);
    assert_eq!(count("revenuecat_entitlements").await, 0);
}

#[laravel::test(app = create)]
async fn an_event_with_a_nul_character_in_a_stored_value_is_refused_and_nothing_is_stored(app: Application) {
    let now = now_ms();
    let mut cases = Vec::new();
    for field in [
        "id",
        "type",
        "app_user_id",
        "product_id",
        "store",
        "environment",
        "period_type",
    ] {
        let mut event = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR));
        event[field] = json!("A\u{0}B");
        cases.push(body(&event));
    }
    let mut entitlement = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR));
    entitlement["entitlement_ids"] = json!(["pro", "ads\u{0}free"]);
    cases.push(body(&entitlement));
    cases.push(
        json!({ "api_version": "1.0\u{0}", "event": purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR)) })
            .to_string(),
    );

    for case in cases {
        app.post("/api/revenuecat/webhook")
            .header("authorization", AUTHORIZATION)
            .header("content-type", "application/json")
            .body(case)
            .await
            .assert_status(400)
            .assert_json_path("status", "invalid");
    }

    assert_eq!(count("revenuecat_events").await, 0);
    assert_eq!(count("revenuecat_entitlements").await, 0);

    // One in a value that is kept only in the recorded body is stored with it.
    let mut aliased = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR));
    aliased["aliases"] = json!(["42", "4\u{0}2"]);
    deliver(&app, &aliased).await.assert_json_path("status", "processed");
    assert_eq!(stored_payload("e1").await["event"]["aliases"], json!(["42", "4\u{0}2"]));
}

#[laravel::test(app = create)]
async fn an_event_naming_too_many_entitlements_or_previous_owners_is_refused(app: Application) {
    let now = now_ms();
    let ids = |count: usize| (0..count).map(|n| format!("id-{n}")).collect::<Vec<_>>();
    let mut purchased = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR));
    purchased["entitlement_ids"] = json!(ids(101));
    let mut transfer = purchase("e2", "TRANSFER", "42", now, None);
    transfer["transferred_from"] = json!(ids(101));

    for event in [&purchased, &transfer] {
        deliver(&app, event)
            .await
            .assert_status(400)
            .assert_json_path("status", "invalid");
    }
    assert_eq!(count("revenuecat_events").await, 0);

    purchased["entitlement_ids"] = json!(ids(100));
    deliver(&app, &purchased).await.assert_json_path("status", "processed");
    assert_eq!(count("revenuecat_entitlements").await, 100);
}

#[laravel::test(app = create)]
async fn a_temporary_grant_dated_long_after_it_arrived_lasts_a_day_from_when_it_arrived(app: Application) {
    let now = now_ms();
    let grant = purchase("e1", "TEMPORARY_ENTITLEMENT_GRANT", "42", now + 400 * DAY, None);

    deliver(&app, &grant).await.assert_json_path("status", "processed");

    let stored = app
        .resolve::<RevenueCat>()
        .await
        .entitlements(&user("42"))
        .await
        .unwrap();
    let expires_at = stored[0].expires_at.unwrap().as_millisecond();
    assert!(expires_at > now + DAY, "{expires_at}");
    assert!(expires_at <= now_ms() + MAX_EARLY_MS + DAY, "{expires_at}");
}

#[laravel::test(app = create)]
async fn a_subscriber_whose_times_cannot_be_stored_fails_and_changes_nothing(app: Application) {
    let now = now_ms();
    deliver(&app, &purchase("e1", "INITIAL_PURCHASE", "42", now - DAY, Some(FAR))).await;
    let revenuecat = app.resolve::<RevenueCat>().await;
    let before = revenuecat.entitlements(&user("42")).await.unwrap();

    let listed = |change: fn(&mut SubscriberEntitlement)| {
        let mut entitlement = SubscriberEntitlement::new("pro");
        entitlement.product_id = Some("pro_yearly".to_owned());
        entitlement.store = Some(Store::AppStore);
        entitlement.environment = Some(Environment::Production);
        change(&mut entitlement);
        let mut subscriber = Subscriber::default();
        subscriber.request_date_ms = Some(now);
        subscriber.entitlements.push(entitlement);
        subscriber
    };
    let mut undated = Subscriber::default();
    undated.request_date_ms = Some(i64::MIN);

    for subscriber in [
        listed(|entitlement| entitlement.purchased_at_ms = Some(i64::MIN)),
        listed(|entitlement| entitlement.expires_at_ms = Some(i64::MAX)),
        listed(|entitlement| entitlement.grace_period_expires_at_ms = Some(i64::MAX)),
        undated,
    ] {
        let error = revenuecat
            .apply_subscriber(&user("42"), &AppUserId::new("42"), &subscriber)
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("is not a time that can be stored"), "{error}");
        assert_eq!(revenuecat.entitlements(&user("42")).await.unwrap(), before);
    }
    assert!(has_pro(&app, "42").await);
}

#[laravel::test(app = production_only)]
async fn forgetting_a_user_finds_events_recorded_for_them_that_were_never_applied(app: Application) {
    let now = now_ms();
    // From an environment that isn't accepted, under an anonymous id, with the user's id among
    // the aliases.
    for (id, alias) in [("e1", "app-7"), ("e2", "app-8")] {
        let mut event = purchase(id, "INITIAL_PURCHASE", "$RCAnonymousID:abc", now, Some(FAR));
        event["environment"] = json!("SANDBOX");
        event["aliases"] = json!([alias]);
        deliver(&app, &event)
            .await
            .assert_json_path("status", "other_environment");
    }

    let forgotten = app.resolve::<RevenueCat>().await.forget(&user("7")).await.unwrap();

    assert_eq!((forgotten.entitlements, forgotten.events), (0, 1));
    assert_eq!(stored_payload("e2").await["event"]["aliases"], json!(["app-8"]));
    assert_eq!(count("revenuecat_events").await, 1);
}

#[laravel::test(app = production_only)]
async fn a_refresh_leaves_alone_an_entitlement_revenuecat_lists_without_its_environment(app: Application) {
    let now = now_ms();
    deliver(&app, &purchase("e1", "INITIAL_PURCHASE", "app-7", now - DAY, Some(FAR))).await;
    let mut ads_free = purchase("e2", "INITIAL_PURCHASE", "app-7", now - DAY, Some(FAR));
    ads_free["entitlement_ids"] = json!(["ads_free"]);
    ads_free["product_id"] = json!("ads_free_monthly");
    deliver(&app, &ads_free).await;
    // RevenueCat lists `pro`, with no purchase to say where it was bought, and no `ads_free`.
    let mut response = subscriber_response(
        now,
        &json!({ "pro": { "product_identifier": "pro_monthly", "expires_date": "2999-01-01T00:00:00Z" } }),
    );
    response["subscriber"]["subscriptions"] = json!({});
    let _http = client::fake().with("api.revenuecat.com/*", response);
    let revenuecat = app.resolve::<RevenueCat>().await;

    revenuecat.refresh(&user("7")).await.unwrap();

    assert!(revenuecat.has_active(&user("7"), Access::Pro).await.unwrap());
    assert!(!revenuecat.has_active(&user("7"), Access::AdsFree).await.unwrap());
    assert_eq!(count("revenuecat_entitlements").await, 2);
}

#[laravel::test]
async fn a_failed_refresh_does_not_name_the_customer() {
    let app = configure().create();

    app.scope(async || {
        let _http = client::fake().with("*", 500);

        let error = app
            .resolve::<RevenueCat>()
            .await
            .refresh(&user("someone@example.com"))
            .await
            .unwrap_err();

        let message = format!("{error} {error:?}");
        assert!(message.contains("api.revenuecat.com"), "{message}");
        assert!(!message.contains("someone"), "{message}");
    })
    .await;
}

#[laravel::test]
async fn a_default_entitlement_that_does_not_fit_stops_the_application_from_booting() {
    let error = outside_production(&[("REVENUECAT_DEFAULT_ENTITLEMENT", "d".repeat(256).as_str())])
        .create()
        .boot()
        .await
        .expect_err("booting should fail")
        .to_string();

    assert!(error.contains("REVENUECAT_DEFAULT_ENTITLEMENT"), "{error}");
}

/// Counts the events recorded at the moment it is asked who a customer is.
struct CountsRecordedEvents;

static RECORDED_WHEN_ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);

impl Users for CountsRecordedEvents {
    fn find<'a>(&'a self, app_user_ids: &'a [AppUserId]) -> UsersFuture<'a, Option<UserId>> {
        Box::pin(async move {
            let recorded = db::table("revenuecat_events").count().await?;
            RECORDED_WHEN_ASKED.store(recorded, std::sync::atomic::Ordering::SeqCst);

            Ok(app_user_ids.first().map(|id| UserId::new(id.as_str())))
        })
    }

    fn app_user_id<'a>(&'a self, user_id: &'a UserId) -> UsersFuture<'a, AppUserId> {
        Box::pin(async move { Ok(AppUserId::new(user_id.as_str())) })
    }
}

fn with_users_that_count_events() -> Application {
    configure_with(CountsRecordedEvents).create()
}

#[laravel::test(app = with_users_that_count_events)]
async fn your_users_are_asked_before_the_event_is_recorded(app: Application) {
    let now = now_ms();

    deliver(
        &app,
        &purchase("e1", "INITIAL_PURCHASE", "42", now, Some(now + 30 * DAY)),
    )
    .await
    .assert_ok()
    .assert_json_path("status", "processed");

    assert_eq!(RECORDED_WHEN_ASKED.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(count("revenuecat_events").await, 1);
    assert!(has_pro(&app, "42").await);
}

#[laravel::test(app = create)]
async fn a_store_and_a_period_this_release_does_not_know_keep_their_names(app: Application) {
    let now = now_ms();
    let mut event = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR));
    event["store"] = json!("corner_shop");
    event["period_type"] = json!("Leap_Year");

    deliver(&app, &event)
        .await
        .assert_ok()
        .assert_json_path("status", "processed");

    let stored = app
        .resolve::<RevenueCat>()
        .await
        .entitlements(&user("42"))
        .await
        .unwrap();
    assert_eq!(stored[0].store, Some(Store::Other("CORNER_SHOP".to_owned())));
    assert_eq!(stored[0].period_type.as_ref().unwrap(), "LEAP_YEAR");
    assert_eq!(
        stored[0].environment,
        Some(revenuecat_for_laravel::Environment::Production)
    );
    assert_eq!(stored[0].last_event_type, Some(EventType::InitialPurchase));
    assert!(has_pro(&app, "42").await);
}

#[laravel::test(app = with_prefixed_users)]
async fn the_refresh_command_counts_only_what_grants_access(app: Application) {
    let _http = client::fake().with(
        "*",
        subscriber_response(
            now_ms(),
            &json!({
                "pro": { "product_identifier": "pro_monthly", "expires_date": "2020-01-01T00:00:00Z" },
                "ads_free": { "product_identifier": "ads_free_yearly", "expires_date": null },
            }),
        ),
    );

    app.command("revenuecat:refresh 7")
        .await
        .assert_successful()
        .assert_error_output_contains("Refreshed 2 entitlements for user 7, 1 active.");
}

#[laravel::test(app = create)]
async fn forgetting_a_user_deletes_their_entitlements_and_events(app: Application) {
    let now = now_ms();
    deliver(&app, &purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR))).await;
    deliver(&app, &purchase("e2", "RENEWAL", "42", now + 1, None))
        .await
        .assert_json_path("status", "incomplete");
    deliver(&app, &purchase("e3", "INITIAL_PURCHASE", "43", now, Some(FAR))).await;
    deliver(&app, &purchase("e4", "INITIAL_PURCHASE", "420", now, Some(FAR))).await;
    let revenuecat = app.resolve::<RevenueCat>().await;

    let forgotten = revenuecat.forget(&user("42")).await.unwrap();

    assert_eq!((forgotten.entitlements, forgotten.events), (1, 2));
    assert!(!has_pro(&app, "42").await);
    assert_eq!(revenuecat.entitlements(&user("42")).await.unwrap(), Vec::new());
    assert!(has_pro(&app, "43").await);
    assert!(has_pro(&app, "420").await);
    assert_eq!(count("revenuecat_events").await, 2);
    assert_eq!(count("revenuecat_entitlements").await, 2);

    let again = revenuecat.forget(&user("42")).await.unwrap();
    assert_eq!((again.entitlements, again.events), (0, 0));
}

#[laravel::test(app = with_prefixed_users)]
async fn forgetting_a_user_finds_events_by_the_user_they_were_applied_for(app: Application) {
    let now = now_ms();
    // Delivered under an anonymous id, with the user's own id among the aliases.
    let mut event = purchase("e1", "INITIAL_PURCHASE", "$RCAnonymousID:abc", now, Some(FAR));
    event["aliases"] = json!(["app-7"]);
    deliver(&app, &event).await.assert_json_path("status", "processed");
    deliver(&app, &purchase("e2", "INITIAL_PURCHASE", "app-8", now, Some(FAR))).await;
    // Recorded for the user's app user id, never applied.
    deliver(&app, &purchase("e3", "RENEWAL", "app-7", now + 1, None)).await;
    let revenuecat = app.resolve::<RevenueCat>().await;

    let forgotten = revenuecat.forget(&user("7")).await.unwrap();

    assert_eq!((forgotten.entitlements, forgotten.events), (1, 2));
    assert!(has_pro(&app, "8").await);
    assert_eq!(count("revenuecat_events").await, 1);
}

#[laravel::test(app = create)]
async fn forgetting_a_user_leaves_one_whose_id_differs_only_in_case(app: Application) {
    let now = now_ms();
    deliver(&app, &purchase("e1", "INITIAL_PURCHASE", "abc", now, Some(FAR))).await;
    deliver(&app, &purchase("e2", "INITIAL_PURCHASE", "ABC", now, Some(FAR))).await;

    let forgotten = app.resolve::<RevenueCat>().await.forget(&user("abc")).await.unwrap();

    assert_eq!((forgotten.entitlements, forgotten.events), (1, 1));
    assert!(!has_pro(&app, "abc").await);
    assert!(has_pro(&app, "ABC").await);
}

static LISTENER_FAILS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static HEARD: std::sync::Mutex<Vec<(String, String, bool, usize)>> = std::sync::Mutex::new(Vec::new());

/// An application whose listener fails while `LISTENER_FAILS` is set, and otherwise notes what it
/// heard: the event's id, the user, whether it was replayed, and how many entitlements came along.
fn with_a_listener_that_can_fail() -> Application {
    LISTENER_FAILS.store(false, std::sync::atomic::Ordering::SeqCst);
    HEARD.lock().unwrap().clear();

    configure()
        .with_events(|events, _config| {
            events.listen(async |event: event::Event<WebhookProcessed>| -> laravel::Result<()> {
                if LISTENER_FAILS.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(laravel::abort_with(500, "the listener failed"));
                }
                HEARD.lock().unwrap().push((
                    event.event.id.clone(),
                    event.user_id.to_string(),
                    event.replayed,
                    event.entitlements.len(),
                ));
                Ok(())
            });
        })
        .create()
}

#[laravel::test(app = with_a_listener_that_can_fail)]
async fn a_replay_notifies_listeners_that_failed_when_the_event_was_applied(app: Application) {
    let now = now_ms();
    let revenuecat = app.resolve::<RevenueCat>().await;
    deliver(&app, &purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR)))
        .await
        .assert_ok();
    LISTENER_FAILS.store(true, std::sync::atomic::Ordering::SeqCst);
    deliver(&app, &purchase("e2", "RENEWAL", "42", now + 1, Some(FAR + 1)))
        .await
        .assert_status(500);

    // The event is applied all the same, and RevenueCat's retry is a duplicate.
    assert!(has_pro(&app, "42").await);
    deliver(&app, &purchase("e2", "RENEWAL", "42", now + 1, Some(FAR + 1)))
        .await
        .assert_ok()
        .assert_json_path("status", "duplicate");

    // Its listeners may still be running, so a replay leaves it alone for five minutes.
    let early = revenuecat.replay().await.unwrap();
    assert_eq!((early.notified, early.unnotified), (0, 0));
    applied_minutes_ago(4).await;
    let early = revenuecat.replay().await.unwrap();
    assert_eq!((early.notified, early.unnotified), (0, 0));
    assert_eq!(HEARD.lock().unwrap().len(), 1);

    applied_minutes_ago(6).await;
    let failing = revenuecat.replay().await.unwrap();
    assert_eq!((failing.notified, failing.unnotified, failing.processed), (0, 1, 0));
    assert_eq!(HEARD.lock().unwrap().len(), 1);

    LISTENER_FAILS.store(false, std::sync::atomic::Ordering::SeqCst);
    let replayed = revenuecat.replay().await.unwrap();
    assert_eq!((replayed.notified, replayed.unnotified), (1, 0));
    assert_eq!(
        *HEARD.lock().unwrap(),
        [
            ("e1".to_owned(), "42".to_owned(), false, 1),
            ("e2".to_owned(), "42".to_owned(), true, 1)
        ]
    );

    let again = revenuecat.replay().await.unwrap();
    assert_eq!((again.notified, again.unnotified), (0, 0));
    assert_eq!(HEARD.lock().unwrap().len(), 2);

    // The same product starts to give a second entitlement, and this event names only that one.
    let mut event = purchase("e3", "RENEWAL", "42", now + 2, Some(FAR + 2));
    event["entitlement_ids"] = json!(["ads_free"]);
    LISTENER_FAILS.store(true, std::sync::atomic::Ordering::SeqCst);
    deliver(&app, &event).await.assert_status(500);
    LISTENER_FAILS.store(false, std::sync::atomic::Ordering::SeqCst);

    applied_minutes_ago(6).await;
    assert_eq!(revenuecat.replay().await.unwrap().notified, 1);
    assert_eq!(
        HEARD.lock().unwrap().last(),
        Some(&("e3".to_owned(), "42".to_owned(), true, 1))
    );
}

async fn stored_payload(event_id: &str) -> Value {
    #[derive(db::FromRow)]
    struct Stored {
        payload: String,
    }

    let stored: Stored = db::table("revenuecat_events")
        .select(["payload"])
        .filter(db::col("event_id").eq(event_id))
        .first()
        .await
        .unwrap()
        .unwrap();

    serde_json::from_str(&stored.payload).unwrap()
}

fn with_attributes(mut event: Value) -> Value {
    event["subscriber_attributes"] = json!({ "$email": { "value": "someone@example.com", "updated_at_ms": 1 } });
    event
}

#[laravel::test(app = create)]
async fn subscriber_attributes_are_not_stored_with_the_event(app: Application) {
    let events = event::fake();
    let event = with_attributes(purchase("e1", "INITIAL_PURCHASE", "42", now_ms(), Some(FAR)));

    deliver(&app, &event).await.assert_ok();

    let stored = stored_payload("e1").await;
    assert_eq!(stored["event"].get("subscriber_attributes"), None);
    assert_eq!(stored["event"]["product_id"], "pro_monthly");
    assert_eq!(stored["api_version"], "1.0");
    // Listeners still get them with the delivery.
    events.assert_dispatched_where::<WebhookProcessed>(|processed| {
        processed.event.raw["subscriber_attributes"]["$email"]["value"] == "someone@example.com"
    });
}

#[laravel::test]
async fn subscriber_attributes_are_stored_where_they_are_kept() {
    let app = configure()
        .with_envs([("REVENUECAT_KEEP_SUBSCRIBER_ATTRIBUTES", "true")])
        .create();

    app.scope(async || {
        let event = with_attributes(purchase("e1", "INITIAL_PURCHASE", "42", now_ms(), Some(FAR)));
        deliver(&app, &event).await.assert_ok();

        let stored = stored_payload("e1").await;
        assert_eq!(
            stored["event"]["subscriber_attributes"]["$email"]["value"],
            "someone@example.com"
        );
    })
    .await;
}

static LATE_WITHOUT_AN_ID_SIGNED_UP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Knows a customer by their app user id, once they have signed up.
struct SignsUpLater;

impl Users for SignsUpLater {
    fn find<'a>(&'a self, app_user_ids: &'a [AppUserId]) -> UsersFuture<'a, Option<UserId>> {
        let signed_up = LATE_WITHOUT_AN_ID_SIGNED_UP.load(std::sync::atomic::Ordering::SeqCst);
        let found = app_user_ids
            .iter()
            .find(|id| signed_up && !id.is_anonymous())
            .map(|id| user(id.as_str()));

        Box::pin(async move { Ok(found) })
    }

    fn app_user_id<'a>(&'a self, user_id: &'a UserId) -> UsersFuture<'a, AppUserId> {
        Box::pin(async move { Ok(AppUserId::new(user_id.as_str())) })
    }
}

fn with_a_sign_up_still_to_come() -> Application {
    configure_with(SignsUpLater).create()
}

#[laravel::test(app = with_a_sign_up_still_to_come)]
async fn an_event_without_an_id_is_replayed_as_the_same_event(app: Application) {
    let mut event = with_attributes(purchase("", "INITIAL_PURCHASE", "late", now_ms(), Some(FAR)));
    event.as_object_mut().unwrap().remove("id");
    deliver(&app, &event).await.assert_json_path("status", "ignored");

    LATE_WITHOUT_AN_ID_SIGNED_UP.store(true, std::sync::atomic::Ordering::SeqCst);
    let replayed = app.resolve::<RevenueCat>().await.replay().await.unwrap();

    assert_eq!(replayed.processed, 1);
    assert_eq!(count("revenuecat_events").await, 1);
    assert!(has_pro(&app, "late").await);
    // A repeat of the delivery is still the same event.
    deliver(&app, &event).await.assert_json_path("status", "duplicate");
    assert_eq!(count("revenuecat_events").await, 1);
}

#[laravel::test(app = create)]
async fn pruning_deletes_events_left_unapplied_for_ninety_days_unless_told_to_keep_them(app: Application) {
    let now = now_ms();
    deliver(&app, &purchase("old", "RENEWAL", "$RCAnonymousID:x", now, Some(FAR))).await;
    deliver(&app, &purchase("recent", "RENEWAL", "$RCAnonymousID:y", now, Some(FAR))).await;
    db::table("revenuecat_events")
        .filter(db::col("event_id").eq("old"))
        .update(db::values! { received_at: now - 91 * DAY })
        .await
        .unwrap();

    app.command("revenuecat:prune --keep-unapplied")
        .await
        .assert_successful()
        .assert_error_output_contains("Deleted 0 webhook events applied more than 90 days ago.");
    assert_eq!(count("revenuecat_events").await, 2);

    app.command("revenuecat:prune")
        .await
        .assert_successful()
        .assert_error_output_contains("Deleted 1 webhook events left unapplied for more than 90 days.");
    assert_eq!(count("revenuecat_events").await, 1);
}

#[laravel::test(app = create)]
async fn pruning_is_scheduled_daily(app: Application) {
    app.command("schedule:list -v")
        .await
        .assert_successful()
        .assert_output_contains("revenuecat:prune");
}

#[laravel::test]
async fn pruning_is_not_scheduled_where_it_is_turned_off() {
    let app = configure().with_envs([("REVENUECAT_PRUNE", "false")]).create();

    app.scope(async || {
        app.command("schedule:list -v")
            .await
            .assert_successful()
            .assert_output_missing("revenuecat:prune");
    })
    .await;
}

#[laravel::test(app = create)]
async fn a_replay_notifies_no_one_of_an_applied_event_it_has_no_user_for(app: Application) {
    let events = event::fake();
    deliver(&app, &purchase("e1", "INITIAL_PURCHASE", "42", now_ms(), Some(FAR))).await;
    events.assert_dispatched_times::<WebhookProcessed>(1);
    db::table("revenuecat_events")
        .update(db::values! { notified_at: None::<i64>, user_id: None::<String> })
        .await
        .unwrap();
    applied_minutes_ago(6).await;
    let revenuecat = app.resolve::<RevenueCat>().await;

    let replayed = revenuecat.replay().await.unwrap();

    assert_eq!((replayed.notified, replayed.unnotified), (0, 0));
    events.assert_dispatched_times::<WebhookProcessed>(1);
    assert_eq!(
        db::table("revenuecat_events")
            .filter(db::col("notified_at").is_null())
            .count()
            .await
            .unwrap(),
        0
    );
}

/// An application in production, which `refresh_database` refuses, so it has no tables: enough
/// to boot it.
fn in_production(envs: &[(&str, &str)]) -> laravel::foundation::ApplicationBuilder {
    in_memory("production", envs)
}

/// An application a test only boots. It has an in-memory database, because an application dropped
/// on a test database keeps that database's write lock until its connections close.
fn outside_production(envs: &[(&str, &str)]) -> laravel::foundation::ApplicationBuilder {
    in_memory("testing", envs)
}

fn in_memory(app_env: &str, envs: &[(&str, &str)]) -> laravel::foundation::ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_ENV", app_env),
            ("DATABASE_URL", "sqlite::memory:"),
            ("REVENUECAT_WEBHOOK_AUTHORIZATION", AUTHORIZATION),
        ])
        .with_envs(envs.iter().copied())
        .with_providers(|providers| {
            providers.add(revenuecat_for_laravel::RevenueCatServiceProvider::new(
                revenuecat_for_laravel::AppUserIdIsUserId,
            ));
        })
}

#[laravel::test]
async fn a_production_application_boots_with_its_settings_in_order() {
    in_production(&[]).create().boot().await.expect("booting should work");
    in_production(&[
        ("REVENUECAT_WEBHOOK_AUTHORIZATION", ""),
        ("REVENUECAT_WEBHOOK_ROUTE", "false"),
    ])
    .create()
    .boot()
    .await
    .expect("booting should work without a webhook");
}

#[laravel::test]
async fn a_production_application_serving_the_webhook_needs_its_authorization() {
    let error = in_production(&[("REVENUECAT_WEBHOOK_AUTHORIZATION", "")])
        .create()
        .boot()
        .await
        .expect_err("booting should fail")
        .to_string();

    assert!(error.contains("REVENUECAT_WEBHOOK_AUTHORIZATION is not set"), "{error}");

    // Elsewhere it boots, and refuses every delivery.
    outside_production(&[("REVENUECAT_WEBHOOK_AUTHORIZATION", "")])
        .create()
        .boot()
        .await
        .expect("booting should work outside production");
}

#[laravel::test]
async fn the_api_url_must_be_https_in_production() {
    let error = in_production(&[("REVENUECAT_API_URL", "http://proxy.internal")])
        .create()
        .boot()
        .await
        .expect_err("booting should fail")
        .to_string();
    assert!(error.contains("REVENUECAT_API_URL"), "{error}");

    outside_production(&[("REVENUECAT_API_URL", "http://localhost:8080")])
        .create()
        .boot()
        .await
        .expect("booting should work outside production");

    let error = outside_production(&[("REVENUECAT_API_URL", "file:///etc/passwd")])
        .create()
        .boot()
        .await
        .expect_err("booting should fail")
        .to_string();
    assert!(error.contains("REVENUECAT_API_URL"), "{error}");
}

#[laravel::test]
async fn either_header_is_accepted_while_the_previous_one_is_set() {
    const PREVIOUS: &str = "Bearer the-header-before-the-rotation";
    let app = configure()
        .with_envs([("REVENUECAT_WEBHOOK_AUTHORIZATION_PREVIOUS", PREVIOUS)])
        .create();

    app.scope(async || {
        let now = now_ms();
        deliver(&app, &purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR)))
            .await
            .assert_ok();
        app.post("/api/revenuecat/webhook")
            .header("authorization", PREVIOUS)
            .body(body(&purchase("e2", "INITIAL_PURCHASE", "43", now, Some(FAR))))
            .await
            .assert_ok()
            .assert_json_path("status", "processed");
        app.post("/api/revenuecat/webhook")
            .header("authorization", "Bearer some-other-header-of-the-same-size")
            .body(body(&purchase("e3", "INITIAL_PURCHASE", "44", now, Some(FAR))))
            .await
            .assert_status(401);

        assert!(has_pro(&app, "42").await);
        assert!(has_pro(&app, "43").await);
        assert!(!has_pro(&app, "44").await);
    })
    .await;
}

#[laravel::test]
async fn the_handler_can_be_served_from_a_route_of_your_own() {
    let app = configure()
        .with_envs([("REVENUECAT_WEBHOOK_ROUTE", "false")])
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.post("/billing/hooks/revenuecat", revenuecat_for_laravel::handlers::webhook);
            });
        })
        .create();

    app.scope(async || {
        app.post("/api/billing/hooks/revenuecat")
            .header("authorization", AUTHORIZATION)
            .body(body(&purchase("e1", "INITIAL_PURCHASE", "42", now_ms(), Some(FAR))))
            .await
            .assert_ok()
            .assert_json_path("status", "processed");
        app.post("/api/billing/hooks/revenuecat")
            .body("{}")
            .await
            .assert_status(401);
        app.post("/api/revenuecat/webhook").await.assert_not_found();
        assert!(has_pro(&app, "42").await);
    })
    .await;
}

#[laravel::test(app = with_prefixed_users)]
async fn forgetting_a_user_finds_unapplied_events_under_the_ids_their_entitlements_carry(app: Application) {
    let now = now_ms();
    // Bought under an anonymous id, with the user's own id among the aliases.
    let mut bought = purchase("e1", "INITIAL_PURCHASE", "$RCAnonymousID:abc", now, Some(FAR));
    bought["aliases"] = json!(["app-7"]);
    deliver(&app, &bought).await.assert_json_path("status", "processed");
    // Later events name an anonymous id alone, so no user is found for them.
    for (id, anonymous) in [("e2", "$RCAnonymousID:abc"), ("e3", "$RCAnonymousID:xyz")] {
        let mut event = purchase(id, "RENEWAL", anonymous, now + 1, Some(FAR));
        event["original_app_user_id"] = json!(anonymous);
        event["aliases"] = json!([anonymous]);
        deliver(&app, &event).await.assert_json_path("status", "ignored");
    }

    let forgotten = app.resolve::<RevenueCat>().await.forget(&user("7")).await.unwrap();

    assert_eq!((forgotten.entitlements, forgotten.events), (1, 2));
    assert_eq!(count("revenuecat_events").await, 1);
    assert_eq!(
        stored_payload("e3").await["event"]["app_user_id"],
        json!("$RCAnonymousID:xyz")
    );
}

/// 0 while the customer `arriving` isn't a user, 1 once they are, 2 while looking anyone up fails.
static ARRIVING: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static ARRIVING_LISTENER_FAILS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Arriving;

impl Users for Arriving {
    fn find<'a>(&'a self, app_user_ids: &'a [AppUserId]) -> UsersFuture<'a, Option<UserId>> {
        let state = ARRIVING.load(std::sync::atomic::Ordering::SeqCst);
        let found = state == 1 && app_user_ids.iter().any(|id| id == "arriving");

        Box::pin(async move {
            if state == 2 {
                return Err(laravel::abort_with(503, "the users can't be reached"));
            }
            Ok(found.then(|| user("arriving")))
        })
    }

    fn app_user_id<'a>(&'a self, user_id: &'a UserId) -> UsersFuture<'a, AppUserId> {
        Box::pin(async move { Ok(AppUserId::new(user_id.as_str())) })
    }
}

fn with_an_arriving_user_and_a_listener_that_can_fail() -> Application {
    configure_with(Arriving)
        .with_events(|events, _config| {
            events.listen(async |_: event::Event<WebhookProcessed>| -> laravel::Result<()> {
                if ARRIVING_LISTENER_FAILS.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(laravel::abort_with(500, "the listener failed"));
                }
                Ok(())
            });
        })
        .create()
}

#[laravel::test(app = with_an_arriving_user_and_a_listener_that_can_fail)]
async fn a_replay_counts_a_listener_that_fails_and_stops_when_an_event_cannot_be_applied(app: Application) {
    use std::sync::atomic::Ordering::SeqCst;
    let now = now_ms();
    let revenuecat = app.resolve::<RevenueCat>().await;
    deliver(
        &app,
        &purchase("e1", "INITIAL_PURCHASE", "arriving", now - 1, Some(FAR)),
    )
    .await
    .assert_json_path("status", "ignored");
    deliver(&app, &purchase("e2", "RENEWAL", "arriving", now, Some(FAR + 1)))
        .await
        .assert_json_path("status", "ignored");

    // An event that can't be applied stops the replay with its error, and stays for the next.
    ARRIVING.store(2, SeqCst);
    let error = revenuecat.replay().await.unwrap_err();
    assert!(error.to_string().contains("the users can't be reached"), "{error}");
    ARRIVING.store(1, SeqCst);
    assert_eq!(count("revenuecat_entitlements").await, 0);

    // A listener that fails doesn't: the events are applied, and counted as not notified.
    ARRIVING_LISTENER_FAILS.store(true, SeqCst);
    let replayed = revenuecat.replay().await.unwrap();
    ARRIVING_LISTENER_FAILS.store(false, SeqCst);
    let mut expected = Replayed::default();
    expected.processed = 2;
    expected.unnotified = 2;
    assert_eq!(replayed, expected);
    assert!(has_pro(&app, "arriving").await);

    applied_minutes_ago(6).await;
    let again = revenuecat.replay().await.unwrap();
    assert_eq!((again.processed, again.notified, again.unnotified), (0, 2, 0));
}

#[laravel::test(app = create)]
async fn a_replay_tells_listeners_of_an_event_naming_no_entitlement_about_all_of_its_purchase(app: Application) {
    let events = event::fake();
    let now = now_ms();
    let mut other_product = purchase("e1", "INITIAL_PURCHASE", "42", now, Some(FAR));
    other_product["product_id"] = json!("ads_free_monthly");
    other_product["entitlement_ids"] = json!(["ads_free"]);
    let mut other_store = purchase("e2", "INITIAL_PURCHASE", "42", now, Some(FAR));
    other_store["store"] = json!("PLAY_STORE");
    let mut both = purchase("e3", "INITIAL_PURCHASE", "42", now, Some(FAR));
    both["entitlement_ids"] = json!(["pro", "ads_free"]);
    // A renewal of the last purchase that names no entitlement changes none.
    let mut renewal = purchase("e4", "RENEWAL", "42", now + 1, Some(FAR + 1));
    renewal["entitlement_ids"] = json!([]);
    for event in [&other_product, &other_store, &both, &renewal] {
        deliver(&app, event).await.assert_json_path("status", "processed");
    }
    db::table("revenuecat_events")
        .filter(db::col("event_id").eq("e4"))
        .update(db::values! { notified_at: None::<i64> })
        .await
        .unwrap();
    applied_minutes_ago(6).await;

    let replayed = app.resolve::<RevenueCat>().await.replay().await.unwrap();

    assert_eq!((replayed.notified, replayed.unnotified), (1, 0));
    let heard = events.dispatched::<WebhookProcessed>();
    let last = heard.last().unwrap();
    assert!(last.replayed);
    assert_eq!(last.event.id, "e4");
    let about: Vec<_> = last
        .entitlements
        .iter()
        .map(|entitlement| {
            (
                entitlement.entitlement.as_str(),
                entitlement.product_id.as_deref(),
                entitlement.store.as_ref().map(Store::as_str),
                entitlement.last_event_id.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        about,
        [
            ("ads_free", Some("pro_monthly"), Some("APP_STORE"), Some("e3")),
            ("pro", Some("pro_monthly"), Some("APP_STORE"), Some("e3")),
        ]
    );
}

#[laravel::test(app = create)]
async fn a_replay_tells_listeners_of_an_event_about_what_it_was_the_last_to_change(app: Application) {
    let events = event::fake();
    let now = now_ms();
    // A temporary grant, which the expiration of another product's purchase ends.
    let mut grant = purchase("e1", "TEMPORARY_ENTITLEMENT_GRANT", "42", now - 2, Some(now + DAY / 2));
    grant["product_id"] = json!("granted");
    deliver(&app, &grant).await.assert_json_path("status", "processed");
    deliver(&app, &purchase("e2", "EXPIRATION", "42", now - 1, Some(now - 1)))
        .await
        .assert_json_path("status", "processed");
    db::table("revenuecat_events")
        .filter(db::col("event_id").eq("e2"))
        .update(db::values! { notified_at: None::<i64> })
        .await
        .unwrap();
    applied_minutes_ago(6).await;

    let replayed = app.resolve::<RevenueCat>().await.replay().await.unwrap();

    assert_eq!((replayed.notified, replayed.unnotified), (1, 0));
    let heard = events.dispatched::<WebhookProcessed>();
    let last = heard.last().unwrap();
    assert_eq!(last.event.id, "e2");
    let mut products: Vec<Option<&str>> = last
        .entitlements
        .iter()
        .map(|entitlement| entitlement.product_id.as_deref())
        .collect();
    products.sort();
    assert_eq!(products, [Some("granted"), Some("pro_monthly")]);
    assert!(
        last.entitlements
            .iter()
            .all(|entitlement| entitlement.last_event_id.as_deref() == Some("e2"))
    );
}

/// RevenueCat's answer listing `pro` from a yearly product, bought in production or, with
/// `placed` false, without a purchase to say where.
fn yearly_response(now: i64, placed: bool) -> Value {
    let mut response = subscriber_response(
        now,
        &json!({ "pro": { "product_identifier": "pro_yearly", "expires_date": "2999-01-01T00:00:00Z" } }),
    );
    response["subscriber"]["subscriptions"] = if placed {
        json!({ "pro_yearly": { "store": "app_store", "is_sandbox": false, "period_type": "normal" } })
    } else {
        json!({})
    };
    response
}

/// Whether each of the user's `pro` rows is active, by product.
async fn pro_by_product(revenuecat: &RevenueCat, id: &str) -> Vec<(Option<String>, bool)> {
    let mut rows: Vec<(Option<String>, bool)> = revenuecat
        .entitlements(&user(id))
        .await
        .unwrap()
        .into_iter()
        .filter(|entitlement| entitlement.entitlement == "pro")
        .map(|entitlement| (entitlement.product_id, entitlement.active))
        .collect();
    rows.sort();
    rows
}

#[laravel::test(app = production_only)]
async fn a_refresh_turns_off_a_purchase_revenuecat_lists_another_of_in_its_place(app: Application) {
    let now = now_ms();
    deliver(&app, &purchase("e1", "INITIAL_PURCHASE", "app-7", now - DAY, Some(FAR))).await;
    let _http = client::fake().with("api.revenuecat.com/*", yearly_response(now, true));
    let revenuecat = app.resolve::<RevenueCat>().await;

    revenuecat.refresh(&user("7")).await.unwrap();

    assert_eq!(
        pro_by_product(&revenuecat, "7").await,
        [
            (Some("pro_monthly".to_owned()), false),
            (Some("pro_yearly".to_owned()), true)
        ]
    );
}

#[laravel::test(app = with_prefixed_users)]
async fn a_refresh_stores_what_revenuecat_lists_without_an_environment_where_sandbox_counts(app: Application) {
    let now = now_ms();
    deliver(&app, &purchase("e1", "INITIAL_PURCHASE", "app-7", now - DAY, Some(FAR))).await;
    let _http = client::fake().with("api.revenuecat.com/*", yearly_response(now, false));
    let revenuecat = app.resolve::<RevenueCat>().await;

    revenuecat.refresh(&user("7")).await.unwrap();

    assert_eq!(
        pro_by_product(&revenuecat, "7").await,
        [
            (Some("pro_monthly".to_owned()), false),
            (Some("pro_yearly".to_owned()), true)
        ]
    );
}

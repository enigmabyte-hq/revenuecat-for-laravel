//! The test application, webhook bodies, and a reference model of the entitlements table with a
//! runner that plays the same random steps against the model and the real service and fails on
//! the first step where they disagree.
//!
//! The model is written for clarity, not speed, and shares no logic with the crate: it restates
//! the rules from the README in the plainest way it can.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use proptest::prelude::*;
use revenuecat_for_laravel::{
    AppUserId, AppUserIdIsUserId, Entitlement, EntitlementId, Environment, Handled, PeriodType, RevenueCat,
    RevenueCatServiceProvider, Store, Subscriber, SubscriberEntitlement, UserId, Users, Verified, WebhookEvent,
};
use serde_json::{Value, json};

pub const AUTHORIZATION: &str = "Bearer test-webhook-authorization";

/// The application under test. It uses SQLite unless `DATABASE_URL` names another database, which
/// is how CI runs the same tests on PostgreSQL, MySQL and MariaDB.
///
/// Each test gets a SQLite file of its own, named after the test's thread, so tests don't wait on
/// each other's write lock.
pub fn configure() -> ApplicationBuilder {
    configure_with(AppUserIdIsUserId)
}

/// The application under test, with these users.
pub fn configure_with(users: impl Users) -> ApplicationBuilder {
    let thread = std::thread::current();
    let test: String = thread
        .name()
        .unwrap_or("main")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let sqlite = format!(
        "sqlite://{}/target/tests-{test}.sqlite?mode=rwc",
        env!("CARGO_MANIFEST_DIR")
    );
    let database = std::env::var("DATABASE_URL").unwrap_or(sqlite);

    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("DATABASE_URL", database.as_str()),
            ("REVENUECAT_WEBHOOK_AUTHORIZATION", AUTHORIZATION),
            ("REVENUECAT_SECRET_KEY", "sk_test_key"),
        ])
        .with_providers(move |providers| {
            providers.add(RevenueCatServiceProvider::new(users));
        })
        .refresh_database()
}

pub fn create() -> Application {
    configure().create()
}

/// A webhook body around one event.
pub fn body(event: &Value) -> String {
    json!({ "api_version": "1.0", "event": event }).to_string()
}

/// Milliseconds since the Unix epoch, now.
pub fn now_ms() -> i64 {
    laravel::now().timestamp().as_millisecond()
}

/// Make every applied event one that was applied this long ago.
pub async fn applied_minutes_ago(minutes: i64) {
    laravel::db::table("revenuecat_events")
        .filter(laravel::db::col("processed_at").is_not_null())
        .update(laravel::db::values! { processed_at: now_ms() - minutes * 60_000 })
        .await
        .unwrap();
}

const DAY: i64 = 86_400_000;
pub const USERS: [&str; 2] = ["1", "user-b"];
const PRODUCTS: [(&str, &str); 3] = [
    ("APP_STORE", "pro_monthly"),
    ("PLAY_STORE", "pro_monthly"),
    ("STRIPE", "lifetime"),
];
revenuecat_for_laravel::entitlements! {
    /// The entitlements the tests' app defines in RevenueCat.
    pub enum Access {
        Pro = "pro",
        AdsFree = "ads_free",
    }
}

/// One of the tests' users.
pub fn user(id: &str) -> UserId {
    UserId::new(id)
}
const TYPES: [&str; 12] = [
    "INITIAL_PURCHASE",
    "RENEWAL",
    "CANCELLATION",
    "UNCANCELLATION",
    "EXPIRATION",
    "BILLING_ISSUE",
    "SUBSCRIPTION_PAUSED",
    "TEST",
    "NON_RENEWING_PURCHASE",
    "REFUND_REVERSED",
    "TRANSFER",
    "TEMPORARY_ENTITLEMENT_GRANT",
];
/// The first this many of `TYPES` change only the row of their own purchase, so the order they
/// arrive in can't matter. A transfer and an expiration after a temporary grant end other rows as
/// they stand on arrival.
const ROW_TYPES: usize = 10;
/// Subscription events, which need an expiry.
const SUBSCRIPTION_TYPES: [&str; 6] = [
    "INITIAL_PURCHASE",
    "RENEWAL",
    "UNCANCELLATION",
    "BILLING_ISSUE",
    "SUBSCRIPTION_PAUSED",
    "PRODUCT_CHANGE",
];

/// One generated event or refresh. Each carries its own time, distinct from every other one in a
/// case, so which one is newer is never a tie.
#[derive(Clone, Debug)]
pub struct Fact {
    /// Index into `USERS`, or `None` for a customer who never logged in.
    user: Option<usize>,
    product: usize,
    entitlements: Vec<usize>,
    event_type: usize,
    /// Days from now the purchase expires: negative in the past, `None` never.
    expires_in_days: Option<i64>,
    at_offset: i64,
    /// Days from now a billing grace period ends, if the purchase is in one.
    grace_in_days: Option<i64>,
    /// For a cancellation, whether customer support made it.
    by_support: bool,
    /// For a transfer, the index into `USERS` of the user it moved purchases away from.
    from: Option<usize>,
    /// Index into the anonymous ids the event is delivered under, with the user's own id among
    /// its aliases, or `None` for one delivered under the user's id.
    anonymous: Option<usize>,
}

/// How many anonymous ids events share, so that several events and users meet under one.
const ANONYMOUS_IDS: usize = 2;
/// Where a refresh says a purchase was bought.
const PLACES: [Option<&str>; 3] = [Some("PRODUCTION"), None, Some("SANDBOX")];

#[derive(Clone, Debug)]
pub enum Step {
    /// Deliver the event made from the fact with this index.
    Deliver(usize),
    /// Ask for one user's entitlements from RevenueCat, which lists these facts' purchases, each
    /// with an index into `PLACES`.
    Refresh {
        user: usize,
        listed: Vec<(usize, usize)>,
        at_offset: i64,
    },
    /// Delete everything stored for one user, as when their account is deleted.
    Forget(usize),
}

fn fact(types: usize) -> impl Strategy<Value = Fact> {
    fact_under(types, Just(None))
}

/// A fact whose event is delivered under the id `anonymous` picks.
fn fact_under(types: usize, anonymous: impl Strategy<Value = Option<usize>>) -> impl Strategy<Value = Fact> {
    (
        prop_oneof![6 => (0..USERS.len()).prop_map(Some), 1 => Just(None)],
        0..PRODUCTS.len(),
        prop::collection::btree_set(0..Access::ALL.len(), 0..=2),
        0..types,
        prop_oneof![1 => Just(None), 2 => (-30_i64..=-2).prop_map(Some), 4 => (2_i64..=60).prop_map(Some)],
        0_i64..1_000,
        prop::bool::weighted(0.3),
        prop_oneof![1 => Just(None), 3 => (0..USERS.len()).prop_map(Some)],
        prop_oneof![3 => Just(None), 1 => (-40_i64..=-1).prop_map(Some), 2 => (1_i64..=70).prop_map(Some)],
        anonymous,
    )
        .prop_map(
            |(
                user,
                product,
                entitlements,
                event_type,
                expires_in_days,
                at_offset,
                by_support,
                from,
                grace_in_days,
                anonymous,
            )| {
                Fact {
                    user,
                    product,
                    entitlements: entitlements.into_iter().collect(),
                    event_type,
                    expires_in_days,
                    grace_in_days,
                    at_offset,
                    by_support,
                    from,
                    anonymous,
                }
            },
        )
}

/// Facts, and steps that deliver them (some more than once, in any order), refresh users and
/// forget them. Every event is delivered under its user's id, and every purchase a refresh lists
/// was bought in production.
pub fn steps() -> impl Strategy<Value = (Vec<Fact>, Vec<Step>)> {
    steps_of(fact(TYPES.len()), Just(0))
}

/// The same, where some events are delivered under an anonymous id that other events and users
/// share, and a refresh lists purchases from the sandbox and ones it doesn't place.
pub fn steps_from_anywhere() -> impl Strategy<Value = (Vec<Fact>, Vec<Step>)> {
    let anonymous = prop_oneof![3 => Just(None), 2 => (0..ANONYMOUS_IDS).prop_map(Some)];
    let place = prop_oneof![3 => Just(0_usize), 2 => Just(1_usize), 1 => Just(2_usize)];

    steps_of(fact_under(TYPES.len(), anonymous), place)
}

fn steps_of(
    fact: impl Strategy<Value = Fact>,
    place: impl Strategy<Value = usize> + Clone,
) -> impl Strategy<Value = (Vec<Fact>, Vec<Step>)> {
    prop::collection::vec(fact, 1..12).prop_flat_map(move |facts| {
        let count = facts.len();
        let step = prop_oneof![
            6 => (0..count).prop_map(Step::Deliver),
            1 => (0..USERS.len(), prop::collection::vec((0..count, place.clone()), 0..4), 0_i64..1_000)
                .prop_map(|(user, listed, at_offset)| Step::Refresh { user, listed, at_offset }),
            1 => (0..USERS.len()).prop_map(Step::Forget),
        ];

        (Just(facts), prop::collection::vec(step, 1..30))
    })
}

/// When a fact (or refresh) happened: distinct for each index, in a random order, and always
/// before it is delivered.
fn moment(base: i64, offset: i64, index: usize) -> i64 {
    base - 1_100_000 + offset * 1_000 + i64::try_from(index).unwrap()
}

/// The app user id a fact's event is delivered under: the user's own, an anonymous one that
/// other events share, or for a customer who never logged in an anonymous one of their own.
fn app_user_id(index: usize, fact: &Fact) -> String {
    match (fact.anonymous, fact.user) {
        (Some(anonymous), _) => format!("$RCAnonymousID:shared-{anonymous}"),
        (None, Some(user)) => USERS[user].to_owned(),
        (None, None) => format!("$RCAnonymousID:{index}"),
    }
}

fn event_json(base: i64, index: usize, fact: &Fact) -> Value {
    let (store, product) = PRODUCTS[fact.product];
    let app_user_id = app_user_id(index, fact);
    let mut known_as = vec![app_user_id.clone()];
    known_as.extend(fact.user.map(|user| USERS[user].to_owned()));

    json!({
        "id": format!("event-{index}"),
        "type": TYPES[fact.event_type],
        "app_user_id": app_user_id,
        "aliases": known_as,
        "transferred_to": known_as,
        "transferred_from": fact.from.map(|from| USERS[from]).into_iter().collect::<Vec<_>>(),
        "cancel_reason": if fact.by_support { "CUSTOMER_SUPPORT" } else { "UNSUBSCRIBE" },
        "product_id": product,
        "entitlement_ids": fact.entitlements.iter().map(|&e| Access::ALL[e].identifier()).collect::<Vec<_>>(),
        "store": store,
        "environment": "PRODUCTION",
        "period_type": "NORMAL",
        "purchased_at_ms": base - 40 * DAY,
        "expiration_at_ms": fact.expires_in_days.map(|days| base + days * DAY),
        "grace_period_expiration_at_ms": fact.grace_in_days.map(|days| base + days * DAY),
        "event_timestamp_ms": moment(base, fact.at_offset, index),
    })
}

/// A stored entitlement, as the model and the database both describe it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Stored {
    user_id: String,
    entitlement: String,
    store: Option<String>,
    product_id: Option<String>,
    environment: Option<String>,
    period_type: Option<String>,
    app_user_id: Option<String>,
    purchased_at: Option<i64>,
    expires_at: Option<i64>,
    active: bool,
    last_event_type: String,
    last_event_id: Option<String>,
    last_event_at: i64,
}

impl From<&Entitlement> for Stored {
    fn from(entitlement: &Entitlement) -> Self {
        Self {
            user_id: entitlement.user_id.as_str().to_owned(),
            entitlement: entitlement.entitlement.clone(),
            store: entitlement.store.as_ref().map(ToString::to_string),
            product_id: entitlement.product_id.clone(),
            environment: entitlement.environment.as_ref().map(ToString::to_string),
            period_type: entitlement.period_type.as_ref().map(ToString::to_string),
            app_user_id: entitlement.app_user_id.clone().map(AppUserId::into_string),
            purchased_at: entitlement.purchased_at.map(Timestamp::as_millisecond),
            expires_at: entitlement.expires_at.map(Timestamp::as_millisecond),
            active: entitlement.active,
            last_event_type: entitlement
                .last_event_type
                .as_ref()
                .map_or_else(|| "SUBSCRIBER_REFRESH".to_owned(), ToString::to_string),
            last_event_id: entitlement.last_event_id.clone(),
            last_event_at: entitlement.last_event_at.as_millisecond(),
        }
    }
}

type Key = (String, String, String, String);

fn key(stored: &Stored) -> Key {
    (
        stored.user_id.clone(),
        stored.store.clone().unwrap_or_default(),
        stored.product_id.clone().unwrap_or_default(),
        stored.entitlement.clone(),
    )
}

/// What the model expects of one step.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Outcome {
    Duplicate,
    Ignored,
    Incomplete,
    Processed,
    Refreshed,
    /// How many entitlements and recorded events were deleted.
    Forgot(u64, u64),
}

#[derive(Debug)]
struct Model {
    rows: BTreeMap<Key, Stored>,
    processed: BTreeSet<String>,
    /// Whether a billing grace period keeps access past the expiry.
    grace_periods: bool,
    /// Whether sandbox purchases count, and with them purchases that don't say where they were
    /// bought.
    sandbox_counts: bool,
}

/// One purchase a refresh lists: product, entitlement, the days from now its expiry and its
/// grace period end, and an index into `PLACES`.
type Listed = (usize, usize, Option<i64>, Option<i64>, usize);

impl Model {
    fn new(grace_periods: bool, sandbox_counts: bool) -> Self {
        Self {
            rows: BTreeMap::new(),
            processed: BTreeSet::new(),
            grace_periods,
            sandbox_counts,
        }
    }

    /// When a purchase stops granting access: its expiry, or the end of a later grace period
    /// where those count.
    fn expires_at(&self, base: i64, expires_in_days: Option<i64>, grace_in_days: Option<i64>) -> Option<i64> {
        let days = match (expires_in_days?, grace_in_days) {
            (expires, Some(grace)) if self.grace_periods => expires.max(grace),
            (expires, _) => expires,
        };

        Some(base + days * DAY)
    }

    /// Store a row unless the one held is newer. Equal times can't happen: every fact has its own.
    fn store(&mut self, row: Stored) {
        match self.rows.get_mut(&key(&row)) {
            Some(held) if held.last_event_at > row.last_event_at => {}
            Some(held) => {
                held.app_user_id = row.app_user_id;
                held.environment = row.environment;
                held.period_type = row.period_type;
                held.purchased_at = row.purchased_at;
                held.expires_at = row.expires_at;
                held.active = row.active;
                held.last_event_type = row.last_event_type;
                held.last_event_id = row.last_event_id;
                held.last_event_at = row.last_event_at;
            }
            None => {
                self.rows.insert(key(&row), row);
            }
        }
    }

    fn deliver(&mut self, base: i64, index: usize, fact: &Fact) -> Outcome {
        let id = format!("event-{index}");
        if self.processed.contains(&id) {
            return Outcome::Duplicate;
        }
        let event_type = TYPES[fact.event_type];
        let at = moment(base, fact.at_offset, index);
        let expires_at = self.expires_at(base, fact.expires_in_days, fact.grace_in_days);
        if SUBSCRIPTION_TYPES.contains(&event_type) && expires_at.is_none() {
            return Outcome::Incomplete;
        }

        // A transfer is also about the user it moved purchases away from.
        let from = fact
            .from
            .filter(|&from| event_type == "TRANSFER" && Some(from) != fact.user);
        if fact.user.is_none() && from.is_none() {
            return Outcome::Ignored;
        }
        self.processed.insert(id.clone());

        // A transfer takes what its previous owner held under the id it names.
        if let Some(from) = from {
            self.end(&id, event_type, at, |row| {
                row.user_id == USERS[from] && row.app_user_id.as_deref() == Some(USERS[from])
            });
        }
        let Some(user) = fact.user else {
            return Outcome::Processed;
        };
        if matches!(event_type, "TEST" | "TRANSFER") {
            return Outcome::Processed;
        }

        // Access ends at once on an expiration, and on a cancellation that customer support made
        // or of a purchase that never expires. A temporary grant lasts a day at most.
        let active = match event_type {
            "EXPIRATION" => false,
            "CANCELLATION" => expires_at.is_some() && !fact.by_support,
            _ => true,
        };
        let expires_at = match event_type {
            "TEMPORARY_ENTITLEMENT_GRANT" => Some(expires_at.map_or(at + DAY, |expires_at| expires_at.min(at + DAY))),
            _ => expires_at,
        };

        let (store, product) = PRODUCTS[fact.product];
        for &entitlement in &fact.entitlements {
            let row = Stored {
                user_id: USERS[user].to_owned(),
                entitlement: Access::ALL[entitlement].identifier().to_owned(),
                store: Some(store.to_owned()),
                product_id: Some(product.to_owned()),
                environment: Some("PRODUCTION".to_owned()),
                period_type: Some("NORMAL".to_owned()),
                app_user_id: Some(app_user_id(index, fact)),
                purchased_at: Some(base - 40 * DAY),
                expires_at,
                active,
                last_event_type: event_type.to_owned(),
                last_event_id: Some(id.clone()),
                last_event_at: at,
            };
            let own = key(&row);
            self.store(row);
            if event_type == "EXPIRATION" {
                // The store never confirmed a temporary grant of the same entitlement.
                self.end(&id, event_type, at, |row| {
                    row.user_id == USERS[user]
                        && row.entitlement == Access::ALL[entitlement].identifier()
                        && row.last_event_type == "TEMPORARY_ENTITLEMENT_GRANT"
                        && key(row) != own
                });
            }
        }

        Outcome::Processed
    }

    /// Turn off the active rows `which` picks that hold nothing newer than `at`.
    fn end(&mut self, id: &str, event_type: &str, at: i64, which: impl Fn(&Stored) -> bool) {
        for row in self.rows.values_mut() {
            if row.active && row.last_event_at <= at && which(row) {
                row.active = false;
                row.last_event_type = event_type.to_owned();
                row.last_event_id = Some(id.to_owned());
                row.last_event_at = at;
            }
        }
    }

    fn refresh(&mut self, base: i64, user: usize, listed: &[Listed], at: i64) -> Outcome {
        let user_id = USERS[user];
        let mut expected = BTreeSet::new();
        // Entitlements listed without a place where such a purchase doesn't count: nothing is
        // known of them, so they are neither stored nor taken for gone.
        let mut unplaced = BTreeSet::new();

        for &(product, entitlement, expires_in_days, grace_in_days, place) in listed {
            let (store, product) = PRODUCTS[product];
            match PLACES[place] {
                None if !self.sandbox_counts => {
                    unplaced.insert(Access::ALL[entitlement].identifier());
                    continue;
                }
                Some("SANDBOX") if !self.sandbox_counts => continue,
                _ => {}
            }
            let row = Stored {
                user_id: user_id.to_owned(),
                entitlement: Access::ALL[entitlement].identifier().to_owned(),
                store: Some(store.to_owned()),
                product_id: Some(product.to_owned()),
                environment: PLACES[place].map(str::to_owned),
                period_type: Some("NORMAL".to_owned()),
                app_user_id: Some(user_id.to_owned()),
                purchased_at: Some(base - 40 * DAY),
                expires_at: self.expires_at(base, expires_in_days, grace_in_days),
                active: true,
                last_event_type: "SUBSCRIBER_REFRESH".to_owned(),
                last_event_id: None,
                last_event_at: at,
            };
            expected.insert(key(&row));
            self.store(row);
        }

        for (key, row) in &mut self.rows {
            let still_running = row.expires_at.is_none_or(|expires_at| expires_at > at);
            // RevenueCat was asked about the user's own id, and says nothing of purchases
            // last heard of under another.
            if row.user_id == user_id
                && row.active
                && !expected.contains(key)
                && !unplaced.contains(row.entitlement.as_str())
                && row.app_user_id.as_deref() == Some(user_id)
                && row.last_event_at <= at
                && still_running
            {
                row.active = false;
                row.last_event_type = "SUBSCRIBER_REFRESH".to_owned();
                row.last_event_id = None;
                row.last_event_at = at;
            }
        }

        Outcome::Refreshed
    }

    /// Delete a user's rows, the events applied for them, and the unapplied events delivered
    /// for them or, with no user found, under an id one of their rows carries. An event applied
    /// for someone else stays, whoever it names.
    fn forget(&mut self, facts: &[Fact], delivered: &mut BTreeSet<String>, user: usize) -> Outcome {
        let before = self.rows.len();
        let known_as: BTreeSet<String> = self
            .rows
            .values()
            .filter(|row| row.user_id == USERS[user])
            .filter_map(|row| row.app_user_id.clone())
            .collect();
        self.rows.retain(|_, row| row.user_id != USERS[user]);
        let rows = before - self.rows.len();

        let mut events = 0;
        for (index, fact) in facts.iter().enumerate() {
            let id = format!("event-{index}");
            if !delivered.contains(&id) {
                continue;
            }
            let theirs = if self.processed.contains(&id) {
                fact.user.or(fact.from) == Some(user)
            } else if fact.user.is_some() {
                fact.user == Some(user)
            } else {
                known_as.contains(&app_user_id(index, fact))
            };
            if theirs {
                delivered.remove(&id);
                self.processed.remove(&id);
                events += 1;
            }
        }

        Outcome::Forgot(rows as u64, events)
    }

    fn rows_of(&self, user_id: &str) -> Vec<Stored> {
        let mut rows: Vec<Stored> = self
            .rows
            .values()
            .filter(|row| row.user_id == user_id)
            .cloned()
            .collect();
        rows.sort();
        rows
    }
}

/// The purchases a refresh lists: one per listed fact's product and entitlements, as RevenueCat
/// would report them.
fn listed(facts: &[Fact], indexes: &[(usize, usize)]) -> Vec<Listed> {
    let mut listed: Vec<Listed> = Vec::new();
    for &(index, place) in indexes {
        let fact = &facts[index];
        for &entitlement in &fact.entitlements {
            // RevenueCat lists each entitlement once; the newest listed purchase is the one it shows.
            listed.retain(|&(_, listed_entitlement, _, _, _)| listed_entitlement != entitlement);
            listed.push((
                fact.product,
                entitlement,
                fact.expires_in_days,
                fact.grace_in_days,
                place,
            ));
        }
    }
    listed
}

fn subscriber(base: i64, user: usize, listed: &[Listed], at: i64) -> Subscriber {
    let mut subscriber = Subscriber::default();
    subscriber.app_user_id = Some(USERS[user].to_owned());
    subscriber.entitlements = listed
        .iter()
        .map(|&(product, entitlement, expires_in_days, grace_in_days, place)| {
            let mut listed = SubscriberEntitlement::new(Access::ALL[entitlement].identifier());
            listed.product_id = Some(PRODUCTS[product].1.to_owned());
            listed.store = Some(Store::from_name(PRODUCTS[product].0));
            listed.environment = PLACES[place].map(Environment::from_name);
            listed.period_type = Some(PeriodType::Normal);
            listed.purchased_at_ms = Some(base - 40 * DAY);
            listed.expires_at_ms = expires_in_days.map(|days| base + days * DAY);
            listed.grace_period_expires_at_ms = grace_in_days.map(|days| base + days * DAY);
            listed
        })
        .collect();
    subscriber.request_date_ms = Some(at);
    subscriber
}

/// Facts, each with the environment its event names: none, one that isn't accepted, or one that
/// doesn't exist.
pub fn facts_from_other_environments() -> impl Strategy<Value = Vec<(Fact, Option<&'static str>)>> {
    prop::collection::vec(
        (
            fact(TYPES.len()),
            prop::sample::select(vec![None, Some("SANDBOX"), Some("sandbox"), Some("STAGING")]),
        ),
        1..12,
    )
}

/// Whether the event made from a fact is about one of the users: for them, or a transfer away
/// from them.
pub fn is_about_a_user(fact: &Fact) -> bool {
    fact.user.is_some() || (TYPES[fact.event_type] == "TRANSFER" && fact.from.is_some())
}

/// Forget every user, and return how many recorded events were deleted.
pub async fn forget_everyone(service: &RevenueCat) -> u64 {
    let mut events = 0;
    for user_id in USERS {
        events += service.forget(&user(user_id)).await.unwrap().events;
    }
    events
}

/// Deliver the event made from one fact, as coming from `environment`.
pub async fn deliver_from(
    service: &RevenueCat,
    base: i64,
    index: usize,
    fact: &Fact,
    environment: Option<&str>,
) -> laravel::Result<Handled> {
    let Value::Object(mut event) = event_json(base, index, fact) else {
        unreachable!()
    };
    event.insert("environment".to_owned(), json!(environment));
    let event = WebhookEvent::from_event(&event).map_err(|error| laravel::abort_with(500, error.to_string()))?;
    service.process(&Verified::trusted(event)).await
}

/// The users' rows that grant access now.
pub async fn granting(service: &RevenueCat) -> Vec<Stored> {
    let mut rows = Vec::new();
    for user_id in USERS {
        rows.extend(
            service
                .active_entitlements(&user(user_id))
                .await
                .unwrap()
                .iter()
                .map(Stored::from),
        );
    }
    rows
}

impl Stored {
    pub fn entitlement(&self) -> &str {
        &self.entitlement
    }

    /// Whether the row has neither ended nor expired at `moment`.
    pub fn grants_access_at(&self, moment: i64) -> bool {
        self.active && self.expires_at.is_none_or(|expires_at| expires_at > moment)
    }

    pub fn last_event_type(&self) -> &str {
        &self.last_event_type
    }

    pub fn environment(&self) -> Option<&str> {
        self.environment.as_deref()
    }

    pub fn expires_at(&self) -> Option<i64> {
        self.expires_at
    }
}

/// The values of an event that are stored in columns of their own, with the most characters each
/// column holds.
#[derive(Clone, Debug)]
pub struct Sized {
    pub id: String,
    pub user: String,
    pub product: String,
    pub entitlement: String,
    pub store: String,
    pub period_type: String,
}

/// Text of about `most` characters: one short, exactly as many, or one too many, in characters of
/// one, two or three bytes.
fn text_near(most: usize) -> impl Strategy<Value = String> {
    (
        prop_oneof![3 => Just(most - 1), 4 => Just(most), 1 => Just(most + 1)],
        prop::sample::select(vec!['X', 'É', '漢']),
    )
        .prop_map(|(length, character)| std::iter::repeat_n(character, length).collect())
}

/// Events whose stored values are each at, just under or just over what their column holds. One
/// in five has a NUL character in one of them.
pub fn sized() -> impl Strategy<Value = Sized> {
    (
        text_near(255),
        text_near(255),
        text_near(255),
        text_near(255),
        text_near(32),
        text_near(32),
        prop_oneof![4 => Just(None), 1 => (0_usize..6).prop_map(Some)],
    )
        .prop_map(|(id, user, product, entitlement, store, period_type, nul)| {
            let mut values = [id, user, product, entitlement, store, period_type];
            if let Some(value) = nul.and_then(|index| values.get_mut(index)) {
                // In place of its first character, so the value is as long as it was.
                *value = std::iter::once('\0').chain(value.chars().skip(1)).collect();
            }
            let [id, user, product, entitlement, store, period_type] = values;

            Sized {
                id,
                user,
                product,
                entitlement,
                store,
                period_type,
            }
        })
}

impl Sized {
    /// Whether every value fits its column and holds no NUL character.
    pub fn fits(&self) -> bool {
        let values = [
            &self.id,
            &self.user,
            &self.product,
            &self.entitlement,
            &self.store,
            &self.period_type,
        ];

        [&self.id, &self.user, &self.product, &self.entitlement]
            .iter()
            .all(|value| value.chars().count() <= 255)
            && [&self.store, &self.period_type]
                .iter()
                .all(|value| value.chars().count() <= 32)
            && values.iter().all(|value| !value.contains('\0'))
    }

    /// The webhook body of a purchase with these values.
    pub fn body(&self, base: i64) -> String {
        body(&json!({
            "id": self.id,
            "type": "INITIAL_PURCHASE",
            "app_user_id": self.user,
            "product_id": self.product,
            "entitlement_ids": [self.entitlement],
            "store": self.store,
            "environment": "PRODUCTION",
            "period_type": self.period_type,
            "purchased_at_ms": base - DAY,
            "expiration_at_ms": base + DAY,
            "event_timestamp_ms": base - 1_000,
        }))
    }

    /// Whether this is the one entitlement stored for its user, value for value.
    pub fn is_stored_as(&self, stored: &[Entitlement]) -> bool {
        let [row] = stored else { return false };

        row.user_id == self.user.as_str()
            && row.entitlement == self.entitlement
            && row.product_id.as_deref() == Some(self.product.as_str())
            && row.store.as_ref().map(Store::as_str) == Some(self.store.as_str())
            && row.period_type.as_ref().map(PeriodType::as_str) == Some(self.period_type.as_str())
            && row.last_event_id.as_deref() == Some(self.id.as_str())
            && row.app_user_id.as_ref().is_some_and(|id| id == self.user.as_str())
    }
}

/// The rows a listener is told of when it hears again of the event made from the fact with this
/// index, applied earlier for this user, given every row stored now: the ones the event was the
/// last to change, and the ones of its purchase that it names, or all of them when it names none.
pub fn told_of_again(facts: &[Fact], index: usize, user_id: &str, rows: &[Stored]) -> Vec<Stored> {
    let fact = &facts[index];
    let id = format!("event-{index}");
    let (store, product) = PRODUCTS[fact.product];
    let about_entitlements = !matches!(TYPES[fact.event_type], "TEST" | "TRANSFER");

    let mut told: Vec<Stored> = rows
        .iter()
        .filter(|row| row.user_id == user_id)
        .filter(|row| {
            let of_its_purchase = row.store.as_deref() == Some(store) && row.product_id.as_deref() == Some(product);
            let named = fact.entitlements.is_empty()
                || fact
                    .entitlements
                    .iter()
                    .any(|&entitlement| Access::ALL[entitlement].identifier() == row.entitlement);

            row.last_event_id.as_deref() == Some(id.as_str()) || (about_entitlements && of_its_purchase && named)
        })
        .cloned()
        .collect();
    told.sort();
    told
}

/// Deliver the event made from one fact.
pub async fn deliver(service: &RevenueCat, base: i64, facts: &[Fact], index: usize) -> laravel::Result<Handled> {
    let Value::Object(event) = event_json(base, index, &facts[index]) else {
        unreachable!()
    };
    let event = WebhookEvent::from_event(&event).map_err(|error| laravel::abort_with(500, error.to_string()))?;
    service.process(&Verified::trusted(event)).await
}

/// Every stored entitlement of every user, sorted.
pub async fn snapshot(service: &RevenueCat) -> Vec<Stored> {
    let mut rows = Vec::new();
    for user_id in USERS {
        rows.extend(
            service
                .entitlements(&user(user_id))
                .await
                .unwrap()
                .iter()
                .map(Stored::from),
        );
    }
    rows.sort();
    rows
}

/// Oracles that hold after any step, whatever the steps were, without asking the model: no two
/// rows for the same purchase and entitlement, no row for a customer who never logged in,
/// `has_active` and `active_entitlements` agreeing with the stored rows, and one event row per
/// event delivered, with exactly the applied ones marked processed.
async fn check_invariants(service: &RevenueCat, delivered: &BTreeSet<String>, applied: usize) -> Result<(), String> {
    let rows = snapshot(service).await;
    let keys: BTreeSet<Key> = rows.iter().map(key).collect();
    if keys.len() != rows.len() {
        return Err(format!("two rows share a purchase and entitlement: {rows:#?}"));
    }
    if let Some(row) = rows.iter().find(|row| !USERS.contains(&row.user_id.as_str())) {
        return Err(format!("a row for someone who isn't a user: {row:?}"));
    }
    // Only a one-time purchase, or RevenueCat's own list, gives access with no end.
    let lasting = ["NON_RENEWING_PURCHASE", "REFUND_REVERSED", "SUBSCRIBER_REFRESH"];
    if let Some(row) = rows
        .iter()
        .find(|row| row.active && row.expires_at.is_none() && !lasting.contains(&row.last_event_type.as_str()))
    {
        return Err(format!("access with no end from an event that can't give it: {row:?}"));
    }

    let now = laravel::now().timestamp().as_millisecond();
    for user_id in USERS {
        let active = service
            .active_entitlements(&user(user_id))
            .await
            .map_err(|error| error.to_string())?;
        let typed: Vec<Access> = service
            .active(&user(user_id))
            .await
            .map_err(|error| error.to_string())?;
        let mut from_rows_all = Vec::new();
        for &entitlement in Access::ALL {
            let from_rows = rows.iter().any(|row| {
                row.user_id == user_id
                    && row.entitlement == entitlement.identifier()
                    && row.active
                    && row.expires_at.is_none_or(|expires_at| expires_at > now)
            });
            if from_rows {
                from_rows_all.push(entitlement);
            }
            let from_active = active
                .iter()
                .any(|row| row.is(entitlement) && row.id() == Some(entitlement));
            let has = service
                .has_active(&user(user_id), entitlement)
                .await
                .map_err(|error| error.to_string())?;
            if from_rows != from_active || from_rows != has {
                return Err(format!(
                    "user {user_id} {entitlement:?}: rows say {from_rows}, active_entitlements {from_active}, has_active {has}"
                ));
            }
        }
        if typed != from_rows_all {
            return Err(format!(
                "user {user_id}: rows say {from_rows_all:?}, active says {typed:?}"
            ));
        }
    }

    let events = laravel::db::table("revenuecat_events")
        .count()
        .await
        .map_err(|error| error.to_string())?;
    let processed = laravel::db::table("revenuecat_events")
        .filter(laravel::db::col("processed_at").is_not_null())
        .count()
        .await
        .map_err(|error| error.to_string())?;
    if events != delivered.len() as u64 || processed != applied as u64 {
        return Err(format!(
            "{events} event rows ({processed} processed) for {} delivered ({applied} applied)",
            delivered.len()
        ));
    }

    Ok(())
}

/// Whether any fact is in a grace period that ends after its expiry.
pub fn has_a_later_grace_period(facts: &[Fact]) -> bool {
    facts.iter().any(|fact| {
        fact.expires_in_days
            .zip(fact.grace_in_days)
            .is_some_and(|(expires, grace)| grace > expires)
    })
}

/// Whether the service holds the model's rows for every user, and says each has the
/// entitlements the model says they have now.
async fn agree(service: &RevenueCat, model: &Model, base: i64) -> Result<(), String> {
    for user_id in USERS {
        let stored = service
            .entitlements(&user(user_id))
            .await
            .map_err(|error| error.to_string())?;
        let mut rows: Vec<Stored> = stored.iter().map(Stored::from).collect();
        rows.sort();
        let expected_rows = model.rows_of(user_id);
        if rows != expected_rows {
            return Err(format!(
                "user {user_id}:\nmodel   {expected_rows:#?}\nservice {rows:#?}"
            ));
        }

        for &entitlement in Access::ALL {
            let modelled = expected_rows.iter().any(|row| {
                row.entitlement == entitlement.identifier()
                    && row.active
                    && row.expires_at.is_none_or(|expires_at| expires_at > base)
            });
            let has = service
                .has_active(&user(user_id), entitlement)
                .await
                .map_err(|error| error.to_string())?;
            if modelled != has {
                return Err(format!(
                    "user {user_id} {entitlement:?}: model {modelled}, service {has}"
                ));
            }
        }
    }

    Ok(())
}

/// Play the steps against the model and the service, and compare after every step: the outcome,
/// every stored row of both users, and whether each user has each entitlement now.
///
/// Returns how many rows and recorded events the steps had forgotten.
pub async fn play(service: &RevenueCat, facts: &[Fact], steps: &[Step]) -> Result<u64, String> {
    let base = now_ms();
    let mut forgot = 0;
    let sandbox_counts = service
        .config()
        .environments
        .as_deref()
        .is_none_or(|environments| environments.to_ascii_uppercase().contains("SANDBOX"));
    let mut model = Model::new(service.config().grace_periods, sandbox_counts);
    let mut delivered = BTreeSet::new();

    for (number, step) in steps.iter().enumerate() {
        let (expected, actual) = match step {
            Step::Deliver(index) => {
                delivered.insert(format!("event-{index}"));
                let handled = deliver(service, base, facts, *index)
                    .await
                    .map_err(|error| format!("step {number}: {error}"))?;
                let actual = match handled {
                    Handled::Duplicate { .. } => Outcome::Duplicate,
                    Handled::Ignored { .. } => Outcome::Ignored,
                    Handled::Incomplete { .. } => Outcome::Incomplete,
                    Handled::Processed { .. } => Outcome::Processed,
                    other => return Err(format!("step {number}: unexpected {other:?}")),
                };
                (model.deliver(base, *index, &facts[*index]), actual)
            }
            Step::Refresh {
                user,
                listed: indexes,
                at_offset,
            } => {
                let listed = listed(facts, indexes);
                let at = moment(base, *at_offset, facts.len() + number);
                service
                    .apply_subscriber(
                        &self::user(USERS[*user]),
                        &AppUserId::new(USERS[*user]),
                        &subscriber(base, *user, &listed, at),
                    )
                    .await
                    .map_err(|error| format!("step {number}: {error}"))?;
                (model.refresh(base, *user, &listed, at), Outcome::Refreshed)
            }
            Step::Forget(user) => {
                let forgotten = service
                    .forget(&self::user(USERS[*user]))
                    .await
                    .map_err(|error| format!("step {number}: {error}"))?;
                let expected = model.forget(facts, &mut delivered, *user);
                if let Outcome::Forgot(rows, events) = expected {
                    forgot += rows + events;
                }
                (expected, Outcome::Forgot(forgotten.entitlements, forgotten.events))
            }
        };

        if expected != actual {
            return Err(format!(
                "step {number} ({step:?}): model {expected:?}, service {actual:?}"
            ));
        }

        agree(service, &model, base)
            .await
            .map_err(|error| format!("step {number} ({step:?}): {error}"))?;
        check_invariants(service, &delivered, model.processed.len())
            .await
            .map_err(|error| format!("step {number} ({step:?}): {error}"))?;
    }

    // Replaying every delivered event changes nothing: applied ones are duplicates, and the rest
    // are left as they were.
    let before = snapshot(service).await;
    for index in 0..facts.len() {
        if !delivered.contains(&format!("event-{index}")) {
            continue;
        }
        let handled = deliver(service, base, facts, index)
            .await
            .map_err(|error| error.to_string())?;
        let applied = model.processed.contains(&format!("event-{index}"));
        match handled {
            Handled::Duplicate { .. } if applied => {}
            Handled::Ignored { .. } | Handled::Incomplete { .. } if !applied => {}
            other => return Err(format!("replaying event-{index} gave {other:?}")),
        }
    }
    if snapshot(service).await != before {
        return Err("replaying the delivered events changed the stored entitlements".to_owned());
    }

    Ok(forgot)
}

/// Facts, an order to deliver all of them in, and some repeats, for the order oracle.
pub fn shuffled_deliveries() -> impl Strategy<Value = (Vec<Fact>, Vec<usize>)> {
    prop::collection::vec(fact(ROW_TYPES), 1..12).prop_flat_map(|facts| {
        let count = facts.len();
        let order = Just((0..count).collect::<Vec<_>>()).prop_shuffle();
        let repeats = prop::collection::vec(0..count, 0..6);
        (Just(facts), (order, repeats)).prop_map(|(facts, (mut order, repeats))| {
            for (position, repeat) in repeats.into_iter().enumerate() {
                order.insert((position * 3) % (order.len() + 1), repeat);
            }
            (facts, order)
        })
    })
}

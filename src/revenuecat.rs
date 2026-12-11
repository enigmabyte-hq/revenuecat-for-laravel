//! Applying webhooks and subscriber refreshes, and reading entitlements back.

use std::fmt;
use std::sync::Arc;

use laravel::db::{self, Driver, col, values};
use laravel::event::Event;
use laravel::http::client;
use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::config::{Accepted, RevenueCatConfig};
use crate::event::{Access, EventType, InvalidPayload, WebhookEvent};
use crate::ids::{AppUserId, EntitlementId, UserId};
use crate::lengths;
use crate::names::{Environment, PeriodType, Store};
use crate::subscriber::Subscriber;
use crate::users::Users;

const EVENTS: &str = "revenuecat_events";
const ENTITLEMENTS: &str = "revenuecat_entitlements";

/// The `last_event_type` stored by a refresh from RevenueCat's REST API.
const SUBSCRIBER_REFRESH: &str = "SUBSCRIBER_REFRESH";

/// How far after its arrival an event or a refresh may be dated. One dated later counts from
/// this long after it arrived.
pub const MAX_EARLY_MS: i64 = 300_000;

/// One entitlement one purchase grants one of your users.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Entitlement {
    /// Your user id.
    pub user_id: UserId,
    /// The entitlement's identifier in RevenueCat.
    pub entitlement: String,
    /// The product that grants it.
    pub product_id: Option<String>,
    /// The store it was purchased in.
    pub store: Option<Store>,
    /// The store environment it was purchased in.
    pub environment: Option<Environment>,
    /// The kind of billing period it is in.
    pub period_type: Option<PeriodType>,
    /// The app user id the newest information came for.
    pub app_user_id: Option<AppUserId>,
    /// When it was purchased.
    pub purchased_at: Option<Timestamp>,
    /// When it stops granting access, or `None` if it never does.
    pub expires_at: Option<Timestamp>,
    /// `false` once an event ended it early (an `EXPIRATION`, say) or a refresh found it gone.
    /// Use [`is_current`](Self::is_current), which also checks the expiry date.
    pub active: bool,
    /// The type of the newest event applied, `None` after a refresh.
    pub last_event_type: Option<EventType>,
    /// The id of the newest event applied, `None` after a refresh.
    pub last_event_id: Option<String>,
    /// When RevenueCat produced the newest information applied.
    pub last_event_at: Timestamp,
}

impl Entitlement {
    /// An entitlement of one of your users that grants access and never expires, with nothing
    /// else known about it. Set the public fields you need. This is for testing your own code,
    /// such as a [`WebhookProcessed`] listener; the service reads its entitlements from the
    /// database.
    ///
    /// ```
    /// use revenuecat_for_laravel::{Entitlement, UserId};
    ///
    /// revenuecat_for_laravel::entitlements! {
    ///     enum Access {
    ///         Pro = "pro",
    ///     }
    /// }
    ///
    /// let mut pro = Entitlement::new(UserId::new("42"), Access::Pro);
    /// pro.product_id = Some("pro_monthly".to_owned());
    ///
    /// assert!(pro.is(Access::Pro));
    /// assert!(pro.active);
    /// assert_eq!(pro.expires_at, None);
    /// ```
    #[must_use]
    pub fn new<E: EntitlementId>(user_id: UserId, entitlement: E) -> Self {
        Self {
            user_id,
            entitlement: entitlement.identifier().to_owned(),
            product_id: None,
            store: None,
            environment: None,
            period_type: None,
            app_user_id: None,
            purchased_at: None,
            expires_at: None,
            active: true,
            last_event_type: None,
            last_event_id: None,
            last_event_at: Timestamp::UNIX_EPOCH,
        }
    }

    /// Whether it is this one of your entitlements.
    #[must_use]
    pub fn is<E: EntitlementId>(&self, entitlement: E) -> bool {
        self.entitlement == entitlement.identifier()
    }

    /// Which of your entitlements it is, or `None` for one your enum doesn't declare.
    #[must_use]
    pub fn id<E: EntitlementId>(&self) -> Option<E> {
        E::from_identifier(&self.entitlement)
    }

    /// Whether it has neither ended nor expired now. Whether it grants access also depends on
    /// `REVENUECAT_ENVIRONMENTS`: ask [`RevenueCat::grants_access`] or
    /// [`RevenueCat::has_active`].
    #[must_use]
    pub fn is_current(&self) -> bool {
        self.is_current_at(laravel::now().timestamp())
    }

    /// Whether it has neither ended nor expired at `moment`, as far as what has been applied so
    /// far tells.
    #[must_use]
    pub fn is_current_at(&self, moment: Timestamp) -> bool {
        self.active && self.expires_at.is_none_or(|expires_at| expires_at > moment)
    }
}

/// What became of a webhook delivery.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Handled {
    /// The `Authorization` header was missing or wrong, or none is configured. Answered with 401.
    Unauthorized,
    /// The body wasn't a webhook event. Answered with 400.
    Invalid(InvalidPayload),
    /// The event was applied before. Answered with 200, so RevenueCat stops retrying.
    Duplicate {
        /// RevenueCat's event id.
        event_id: String,
    },
    /// The body is in a webhook format this release doesn't understand. The event is recorded,
    /// left unapplied for `revenuecat:replay`, and answered with 200.
    Unsupported {
        /// RevenueCat's event id.
        event_id: String,
        /// The body's `api_version`.
        api_version: Option<String>,
    },
    /// None of the event's app user ids is one of your users. The event is recorded, left
    /// unapplied, and answered with 200.
    Ignored {
        /// RevenueCat's event id.
        event_id: String,
    },
    /// The event comes from a store environment that `REVENUECAT_ENVIRONMENTS` doesn't list, such
    /// as a sandbox purchase on a production server. The event is recorded, left unapplied for
    /// `revenuecat:replay`, and answered with 200.
    OtherEnvironment {
        /// RevenueCat's event id.
        event_id: String,
        /// The event's environment.
        environment: Option<Environment>,
    },
    /// A subscription event that doesn't say when its access ends. The event is recorded, left
    /// unapplied, and answered with 200.
    Incomplete {
        /// RevenueCat's event id.
        event_id: String,
    },
    /// The event was applied. Answered with 200.
    Processed {
        /// RevenueCat's event id.
        event_id: String,
        /// Your user id.
        user_id: UserId,
        /// The entitlements the event touched, as stored afterwards. An event older than what is
        /// already stored leaves them as they were.
        entitlements: Vec<Entitlement>,
    },
}

impl Handled {
    /// The HTTP status to answer RevenueCat with.
    #[must_use]
    pub fn status(&self) -> u16 {
        match self {
            Self::Unauthorized => 401,
            Self::Invalid(_) => 400,
            Self::Duplicate { .. }
            | Self::Unsupported { .. }
            | Self::Ignored { .. }
            | Self::OtherEnvironment { .. }
            | Self::Incomplete { .. }
            | Self::Processed { .. } => 200,
        }
    }

    /// A one-word description, for the response body and your logs.
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::Invalid(_) => "invalid",
            Self::Duplicate { .. } => "duplicate",
            Self::Unsupported { .. } => "unsupported",
            Self::Ignored { .. } => "ignored",
            Self::OtherEnvironment { .. } => "other_environment",
            Self::Incomplete { .. } => "incomplete",
            Self::Processed { .. } => "processed",
        }
    }
}

/// Dispatched once for each webhook event applied, after its transaction commits. Listen for it
/// to send a receipt or unlock something.
///
/// The event is marked applied before your listeners run, so RevenueCat's retry of a delivery
/// whose listener failed is a duplicate and runs no listener again. Push work that can fail onto
/// your queue as a job, which retries it.
#[non_exhaustive]
#[derive(Clone, Debug, Event)]
pub struct WebhookProcessed {
    /// The event.
    pub event: WebhookEvent,
    /// Your user id. For a `TRANSFER` to a customer who isn't one of your users, the first user
    /// it moved purchases away from.
    pub user_id: UserId,
    /// The entitlements the event touched, as stored afterwards. For a `TRANSFER`, the previous
    /// owners' entitlements it ended.
    pub entitlements: Vec<Entitlement>,
    /// Whether `revenuecat:replay` applied the event, perhaps long after it happened, rather than a
    /// delivery from RevenueCat. Skip receipts and welcome messages for these.
    pub replayed: bool,
}

impl WebhookProcessed {
    /// The event the service dispatches after applying `event` for `user_id`, not replayed. This
    /// is for testing your own listeners without a webhook delivery:
    ///
    /// ```
    /// use revenuecat_for_laravel::{Entitlement, UserId, WebhookEvent, WebhookProcessed};
    ///
    /// revenuecat_for_laravel::entitlements! {
    ///     enum Access {
    ///         Pro = "pro",
    ///     }
    /// }
    ///
    /// let user = UserId::new("42");
    /// let event = WebhookEvent::from_body(br#"{"event": {"type": "INITIAL_PURCHASE"}}"#).unwrap();
    /// let processed = WebhookProcessed::new(event, user.clone(), vec![Entitlement::new(user, Access::Pro)]);
    ///
    /// assert_eq!(processed.event.event_type, "INITIAL_PURCHASE");
    /// assert_eq!(processed.user_id, "42");
    /// assert!(!processed.replayed);
    /// ```
    #[must_use]
    pub fn new(event: WebhookEvent, user_id: UserId, entitlements: Vec<Entitlement>) -> Self {
        Self {
            event,
            user_id,
            entitlements,
            replayed: false,
        }
    }
}

/// A webhook event that may be applied: one whose delivery passed the `Authorization` check in
/// [`RevenueCat::verify`], or one you vouch for with [`trusted`](Self::trusted).
/// [`RevenueCat::process`] takes nothing else, so a body can't reach it unchecked:
///
/// ```compile_fail
/// # async fn apply(revenuecat: revenuecat_for_laravel::RevenueCat, body: &[u8]) {
/// let event = revenuecat_for_laravel::WebhookEvent::from_body(body).unwrap();
/// revenuecat.process(&event).await;
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verified(WebhookEvent);

impl Verified {
    /// Vouch for an event that didn't come through [`RevenueCat::verify`]: one you checked
    /// yourself, took off your own queue, or built in a test.
    #[must_use]
    pub fn trusted(event: WebhookEvent) -> Self {
        Self(event)
    }

    /// The event.
    #[must_use]
    pub fn event(&self) -> &WebhookEvent {
        &self.0
    }

    /// The event, owned.
    #[must_use]
    pub fn into_event(self) -> WebhookEvent {
        self.0
    }
}

impl std::ops::Deref for Verified {
    type Target = WebhookEvent;

    fn deref(&self) -> &WebhookEvent {
        &self.0
    }
}

/// The package's service. Inject it with `Inject<RevenueCat>`.
#[derive(Clone)]
pub struct RevenueCat {
    config: RevenueCatConfig,
    accepted: Accepted,
    users: Arc<dyn Users>,
}

impl fmt::Debug for RevenueCat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RevenueCat")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// What [`RevenueCat::replay`] did, by outcome.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Replayed {
    /// Events applied now.
    pub processed: u64,
    /// Events whose customer still isn't one of your users.
    pub ignored: u64,
    /// Events from a store environment `REVENUECAT_ENVIRONMENTS` doesn't list.
    pub other_environment: u64,
    /// Events still in a format this release doesn't understand.
    pub unsupported: u64,
    /// Subscription events that don't say when their access ends.
    pub incomplete: u64,
    /// Events another process applied while the replay ran.
    pub duplicate: u64,
    /// Stored bodies that couldn't be read as events.
    pub unreadable: u64,
    /// Events applied earlier whose listeners hadn't finished, and have now.
    pub notified: u64,
    /// Events whose listeners failed during this replay. Their errors are reported, and a replay
    /// five minutes or more after the event was applied tries them again.
    pub unnotified: u64,
}

impl Replayed {
    fn count(&mut self, handled: &Handled) {
        let counter = match handled {
            Handled::Processed { .. } => &mut self.processed,
            Handled::Ignored { .. } => &mut self.ignored,
            Handled::OtherEnvironment { .. } => &mut self.other_environment,
            Handled::Unsupported { .. } => &mut self.unsupported,
            Handled::Incomplete { .. } => &mut self.incomplete,
            Handled::Duplicate { .. } => &mut self.duplicate,
            Handled::Unauthorized | Handled::Invalid(_) => &mut self.unreadable,
        };
        *counter = counter.saturating_add(1);
    }
}

/// What [`RevenueCat::forget`] deleted.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Forgotten {
    /// Entitlements deleted.
    pub entitlements: u64,
    /// Recorded webhook events deleted.
    pub events: u64,
}

/// How long after an event was applied a replay leaves its listeners alone, so it doesn't notify
/// them again while they are still running.
const NOTIFY_AGAIN_AFTER_MS: i64 = 300_000;

const REPLAY_BATCH: u64 = 500;
/// How many rows one statement names when deleting by key.
const DELETE_BATCH: usize = 500;

#[derive(db::FromRow)]
struct OwnedEvent {
    id: i64,
    user_id: Option<String>,
    app_user_id: Option<String>,
}

#[derive(db::FromRow)]
struct Unapplied {
    id: i64,
    payload: String,
}

#[derive(db::FromRow)]
struct Unnotified {
    id: i64,
    payload: String,
    user_id: Option<String>,
}

#[derive(db::FromRow)]
struct EventRow {
    received_at: i64,
    processed_at: Option<i64>,
}

#[derive(db::FromRow)]
struct Held {
    last_event_at: i64,
    active: bool,
}

#[derive(db::FromRow)]
struct Row {
    entitlement_key: String,
    user_id: String,
    entitlement: String,
    app_user_id: Option<String>,
    product_id: Option<String>,
    store: Option<String>,
    environment: Option<String>,
    period_type: Option<String>,
    purchased_at: Option<i64>,
    expires_at: Option<i64>,
    active: bool,
    last_event_type: String,
    last_event_id: Option<String>,
    last_event_at: i64,
}

impl Row {
    fn into_entitlement(self) -> laravel::Result<Entitlement> {
        let time = |millis: i64| {
            Timestamp::from_millisecond(millis)
                .map_err(|_| laravel::abort_with(500, format!("{ENTITLEMENTS} holds an unusable time")))
        };

        Ok(Entitlement {
            user_id: UserId::new(self.user_id),
            entitlement: self.entitlement,
            product_id: self.product_id,
            store: self.store.map(|name| Store::from_name(&name)),
            environment: self.environment.map(|name| Environment::from_name(&name)),
            period_type: self.period_type.map(|name| PeriodType::from_name(&name)),
            app_user_id: self.app_user_id.map(AppUserId::new),
            purchased_at: self.purchased_at.map(time).transpose()?,
            expires_at: self.expires_at.map(time).transpose()?,
            active: self.active,
            last_event_type: (self.last_event_type != SUBSCRIBER_REFRESH)
                .then(|| EventType::from_name(&self.last_event_type)),
            last_event_id: self.last_event_id,
            last_event_at: time(self.last_event_at)?,
        })
    }
}

/// What one piece of information says about one entitlement, before it is stored.
struct Change<'a> {
    user_id: &'a str,
    entitlement: &'a str,
    app_user_id: Option<&'a str>,
    product_id: Option<&'a str>,
    store: Option<&'a str>,
    environment: Option<&'a str>,
    period_type: Option<&'a str>,
    purchased_at: Option<i64>,
    access: Access,
    event_type: &'a str,
    event_id: Option<&'a str>,
    at: i64,
}

impl Change<'_> {
    /// Rows are one per user, purchase (store and product) and entitlement, so renewals, ends and
    /// refreshes of the same purchase land on the same row. The key is hashed so it fits the
    /// column and a case-insensitive collation can't merge two rows.
    fn key(&self) -> String {
        entitlement_key(self.user_id, self.store, self.product_id, self.entitlement)
    }

    /// Store the change, unless the row already holds newer information. Runs inside the
    /// caller's transaction.
    async fn store(&self, driver: Driver) -> laravel::Result<String> {
        let key = self.key();
        let row = db::table(ENTITLEMENTS).filter(col("entitlement_key").eq(key.as_str()));

        claim(driver, &row, async || {
            db::table(ENTITLEMENTS)
                .insert_or_ignore(values! {
                    entitlement_key: key.as_str(),
                    user_id: self.user_id,
                    entitlement: self.entitlement,
                    app_user_id: self.app_user_id,
                    product_id: self.product_id,
                    store: self.store,
                    environment: self.environment,
                    period_type: self.period_type,
                    purchased_at: self.purchased_at,
                    expires_at: self.access.expires_at(),
                    active: self.access.is_active(),
                    last_event_type: self.event_type,
                    last_event_id: self.event_id,
                    last_event_at: self.at,
                })
                .await
        })
        .await?;
        let held: Option<Held> = row
            .clone()
            .select(["last_event_at", "active"])
            .lock_for_update()
            .first()
            .await?;
        // Of two pieces of information from the same millisecond, the one that ends access wins,
        // whichever arrives first.
        let newer = held.is_some_and(|held| {
            held.last_event_at < self.at || (held.last_event_at == self.at && (held.active || !self.access.is_active()))
        });
        if newer {
            row.update(values! {
                app_user_id: self.app_user_id,
                environment: self.environment,
                period_type: self.period_type,
                purchased_at: self.purchased_at,
                expires_at: self.access.expires_at(),
                active: self.access.is_active(),
                last_event_type: self.event_type,
                last_event_id: self.event_id,
                last_event_at: self.at,
            })
            .await?;
        }

        Ok(key)
    }
}

impl RevenueCat {
    /// A service with these settings and users. The provider builds one for you; this is for
    /// applications that wire things up themselves. Fails on the settings that stop an
    /// application with the provider from booting: a short webhook authorization, an environment
    /// that doesn't exist, an API URL that isn't a web address, or a default entitlement too long
    /// to store.
    pub fn new(config: RevenueCatConfig, users: impl Users) -> laravel::Result<Self> {
        match config.problem() {
            Some(problem) => Err(laravel::abort_with(500, format!("revenuecat-for-laravel: {problem}"))),
            None => Ok(Self::with_shared_users(config, Arc::new(users))),
        }
    }

    pub(crate) fn with_shared_users(config: RevenueCatConfig, users: Arc<dyn Users>) -> Self {
        let accepted = Accepted::by(&config);

        Self {
            config,
            accepted,
            users,
        }
    }

    /// The settings in use.
    #[must_use]
    pub fn config(&self) -> &RevenueCatConfig {
        &self.config
    }

    /// Whether an `Authorization` header matches `REVENUECAT_WEBHOOK_AUTHORIZATION`, or
    /// `REVENUECAT_WEBHOOK_AUTHORIZATION_PREVIOUS` while that is set. Always `false` when neither
    /// is set. Compared in constant time.
    #[must_use]
    pub fn authorized(&self, header: Option<&str>) -> bool {
        let Some(given) = header.map(str::trim) else {
            return false;
        };
        let given = Sha256::digest(given.as_bytes());

        // Every configured value is compared, whichever matches.
        self.config
            .webhook_authorizations()
            .fold(subtle::Choice::from(0), |matched, expected| {
                matched | Sha256::digest(expected.as_bytes()).ct_eq(&given)
            })
            .into()
    }

    /// Check one webhook delivery's `Authorization` header and read its body. The error is what
    /// to answer RevenueCat with: [`Handled::Unauthorized`] or [`Handled::Invalid`].
    pub fn verify(&self, authorization: Option<&str>, body: &[u8]) -> Result<Verified, Handled> {
        if !self.authorized(authorization) {
            return Err(Handled::Unauthorized);
        }

        WebhookEvent::from_body(body).map(Verified).map_err(Handled::Invalid)
    }

    /// Check, read and apply one webhook delivery: what the package's route does.
    pub async fn handle_webhook(&self, authorization: Option<&str>, body: &[u8]) -> laravel::Result<Handled> {
        match self.verify(authorization, body) {
            Ok(event) => self.process(&event).await,
            Err(refused) => Ok(refused),
        }
    }

    /// Apply one webhook event, once. A repeated delivery of an applied event is a
    /// [`Handled::Duplicate`]; an event older than what an entitlement already holds is recorded
    /// but leaves that entitlement as it is, so deliveries can arrive in any order.
    pub async fn process(&self, event: &Verified) -> laravel::Result<Handled> {
        self.apply(event.event(), false).await
    }

    async fn apply(&self, event: &WebhookEvent, replayed: bool) -> laravel::Result<Handled> {
        let event_key = crate::hex(&Sha256::digest(event.id.as_bytes()));
        let received_at = now_ms();
        let payload = self.stored_body(event).to_string();
        let default_entitlement = self.config.default_entitlement();
        // Your users are asked before the transaction opens, so a lookup never runs while the
        // event's row is locked, and runs once however often the transaction is tried.
        let (user_id, previous_owners) = self.users_of(event).await?;

        db::transaction_with_attempts(self.config.transaction_attempts, async |tx| {
            let driver = tx.driver();
            let row = db::table(EVENTS).filter(col("event_key").eq(event_key.as_str()));
            claim(driver, &row, async || {
                db::table(EVENTS)
                    .insert_or_ignore(values! {
                        event_key: event_key.as_str(),
                        event_id: event.id.as_str(),
                        type: event.event_type.as_str(),
                        app_user_id: event.app_user_id.as_deref(),
                        environment: event.environment.as_ref().map(Environment::as_str),
                        api_version: event.api_version.as_deref(),
                        payload: payload.as_str(),
                        received_at: received_at,
                        processed_at: None::<i64>,
                    })
                    .await
            })
            .await?;
            let recorded: Option<EventRow> = row
                .clone()
                .select(["received_at", "processed_at"])
                .lock_for_update()
                .first()
                .await?;
            if recorded
                .as_ref()
                .is_some_and(|recorded| recorded.processed_at.is_some())
            {
                return Ok(Handled::Duplicate {
                    event_id: event.id.clone(),
                });
            }

            // An event without a time of its own counts from its first delivery, and none counts
            // from long after it.
            let arrived = recorded.as_ref().map_or(received_at, |recorded| recorded.received_at);
            let at = dated(event.event_timestamp_ms, arrived);
            let access = match self.access(event, at) {
                Ok(access) => access,
                Err(left) => return unapplied(&row, user_id.as_ref(), left).await,
            };

            let Some(user_id) = user_id.clone() else {
                return Ok(Handled::Ignored {
                    event_id: event.id.clone(),
                });
            };

            let mut keys = Vec::new();
            let named = access.map_or_else(Vec::new, |access| {
                event
                    .entitlements_given(access, default_entitlement)
                    .into_iter()
                    .map(|entitlement| (entitlement, access))
                    .collect()
            });
            for (entitlement, access) in &named {
                let access = *access;
                let change = Change {
                    user_id: user_id.as_str(),
                    entitlement,
                    app_user_id: event.app_user_id.as_deref(),
                    product_id: event.product_id.as_deref(),
                    store: event.store.as_ref().map(Store::as_str),
                    environment: event.environment.as_ref().map(Environment::as_str),
                    period_type: event.period_type.as_ref().map(PeriodType::as_str),
                    purchased_at: event.purchased_at_ms,
                    access,
                    event_type: event.event_type.as_str(),
                    event_id: Some(&event.id),
                    at,
                };
                let key = change.store(driver).await?;
                if event.event_type == EventType::Expiration {
                    keys.extend(end_temporary_grant(user_id.as_str(), entitlement, &key, event, at).await?);
                }
                keys.push(key);
            }
            keys.extend(end_transferred(&previous_owners, event, at).await?);

            row.update(values! { processed_at: now_ms(), user_id: user_id.as_str() })
                .await?;
            let entitlements = rows_by_key(&keys).await?;

            let processed = WebhookProcessed {
                event: event.clone(),
                user_id: user_id.clone(),
                entitlements: entitlements.clone(),
                replayed,
            };
            announce(processed, event_key.clone()).await?;

            Ok(Handled::Processed {
                event_id: event.id.clone(),
                user_id,
                entitlements,
            })
        })
        .await
    }

    /// The body to record for an event: the one it came in, without its subscriber attributes
    /// unless those are kept, and with the id the event goes by, so a replay reads the same one.
    fn stored_body(&self, event: &WebhookEvent) -> Value {
        let mut body = event.body();
        if let Some(Value::Object(recorded)) = body.get_mut("event") {
            if !self.config.keep_subscriber_attributes {
                recorded.remove("subscriber_attributes");
            }
            recorded.insert("id".to_owned(), Value::from(event.id.as_str()));
        }

        body
    }

    /// The access an event gives its purchase (`None` when it isn't about entitlements), or why
    /// it is recorded but not applied, whoever it is for: a format this release doesn't
    /// understand, an environment `REVENUECAT_ENVIRONMENTS` doesn't list, or a subscription
    /// without an expiry.
    fn access(&self, event: &WebhookEvent, at: i64) -> Result<Option<Access>, Handled> {
        if !event.is_supported() {
            return Err(Handled::Unsupported {
                event_id: event.id.clone(),
                api_version: event.api_version.clone(),
            });
        }
        let other_environment = || Handled::OtherEnvironment {
            event_id: event.id.clone(),
            environment: event.environment.clone(),
        };
        if !self.accepted.environment(event.environment.as_ref()) {
            return Err(other_environment());
        }
        let access = event
            .access(at, self.config.grace_periods)
            .map_err(|_| Handled::Incomplete {
                event_id: event.id.clone(),
            })?;
        // RevenueCat's temporary grants name no environment.
        let grants = access.is_some_and(Access::is_active) && event.event_type != EventType::TemporaryEntitlementGrant;
        if grants && event.environment.is_none() && !self.accepted.unnamed() {
            return Err(other_environment());
        }

        Ok(access)
    }

    /// The user an event is about, if any, and the users a `TRANSFER` moved purchases away from.
    /// A transfer to a customer who isn't a user is still about the first of those.
    async fn users_of(&self, event: &WebhookEvent) -> laravel::Result<(Option<UserId>, Vec<UserId>)> {
        let to = storable_user(self.users.find(&event.app_user_ids()).await?);
        let previous_owners = self.previous_owners(to.as_ref(), event).await?;
        let user_id = to.or_else(|| previous_owners.first().cloned());

        Ok((user_id, previous_owners))
    }

    /// The users a `TRANSFER` moved purchases away from, other than the one it moved them to.
    /// No other event has any.
    async fn previous_owners(&self, to: Option<&UserId>, event: &WebhookEvent) -> laravel::Result<Vec<UserId>> {
        let mut owners: Vec<UserId> = Vec::new();
        if event.event_type != EventType::Transfer {
            return Ok(owners);
        }
        for id in &event.transferred_from {
            if let Some(from) = storable_user(self.users.find(&[AppUserId::new(id.as_str())]).await?)
                && Some(&from) != to
                && !owners.contains(&from)
            {
                owners.push(from);
            }
        }

        Ok(owners)
    }

    /// Ask RevenueCat's REST API for a user's entitlements and store what it says, turning off
    /// any this user had under the same app user ids that RevenueCat no longer lists. Needs
    /// `REVENUECAT_SECRET_KEY`. Returns all the user's entitlements afterwards.
    pub async fn refresh(&self, user_id: &UserId) -> laravel::Result<Vec<Entitlement>> {
        let app_user_id = self.users.app_user_id(user_id).await?;
        let subscriber = self.subscriber(&app_user_id).await?;

        self.apply_subscriber(user_id, &app_user_id, &subscriber).await
    }

    /// Ask RevenueCat's REST API what it knows about a customer.
    async fn subscriber(&self, app_user_id: &AppUserId) -> laravel::Result<Subscriber> {
        let secret_key = self
            .config
            .secret_key()
            .ok_or_else(|| laravel::abort_with(500, "revenuecat-for-laravel: REVENUECAT_SECRET_KEY is not set."))?;
        let url = format!(
            "{}/v1/subscribers/{{app_user_id}}",
            self.config.api_url.trim_end_matches('/')
        );

        let response: Value = client::get(url)
            .url_parameters([("app_user_id", app_user_id.as_str())])
            .token(secret_key)
            .header("accept", "application/json")
            // The path names the customer, so errors and traces give the host alone.
            .redact_url()
            .ensure_successful()
            .await?
            .json()?;
        Subscriber::from_response(&response)
            .ok_or_else(|| laravel::abort_with(502, "RevenueCat answered without a subscriber."))
    }

    /// Delete everything stored for one of your users, for when their account is deleted: their
    /// entitlements, and the recorded events that were applied for them or that name one of
    /// their app user ids (the one [`Users::app_user_id`] gives, and those their entitlements
    /// were last heard of under). RevenueCat's own records are not touched. An event applied for
    /// another user that names this one, such as a `TRANSFER` away from them, is kept until it
    /// is pruned.
    ///
    /// A later event for the same customer is applied as usual, so stop finding the user in your
    /// [`Users`] first. [`AppUserIdIsUserId`](crate::AppUserIdIsUserId) finds every customer who
    /// logged in: an application that deletes accounts needs [`Users`] of its own that find only
    /// the users it still has.
    pub async fn forget(&self, user: &UserId) -> laravel::Result<Forgotten> {
        let user_id = user.as_str();
        let app_user_id = self.users.app_user_id(user).await?;

        db::transaction_with_attempts(self.config.transaction_attempts, async |_| {
            // SQLite can't turn a read lock into a write lock once another writer is waiting, so
            // take the write lock first.
            db::table(ENTITLEMENTS)
                .filter(col("user_id").eq(user_id))
                .update(values! { active: col("active") })
                .await?;
            let rows: Vec<Row> = db::table(ENTITLEMENTS)
                .filter(col("user_id").eq(user_id))
                .lock_for_update()
                .get()
                .await?;

            // Text comparison in the database may ignore case; ids must match exactly.
            let mut known = vec![app_user_id.as_str().to_owned()];
            let mut keys = Vec::new();
            for row in rows.into_iter().filter(|row| row.user_id == user_id) {
                known.extend(row.app_user_id.filter(|id| !known.contains(id)));
                keys.push(row.entitlement_key);
            }

            let events: Vec<OwnedEvent> = db::table(EVENTS)
                .select(["id", "user_id", "app_user_id"])
                .filter(col("user_id").eq(user_id) | col("app_user_id").is_in(&known))
                .get()
                .await?;
            let ids: Vec<i64> = events
                .into_iter()
                .filter(|event| match &event.user_id {
                    Some(applied_for) => applied_for == user_id,
                    None => event.app_user_id.as_ref().is_some_and(|id| known.contains(id)),
                })
                .map(|event| event.id)
                .collect();

            let mut forgotten = Forgotten::default();
            for keys in keys.chunks(DELETE_BATCH) {
                let deleted = db::table(ENTITLEMENTS)
                    .filter(col("entitlement_key").is_in(keys))
                    .delete()
                    .await?;
                forgotten.entitlements = forgotten.entitlements.saturating_add(deleted);
            }
            for ids in ids.chunks(DELETE_BATCH) {
                let deleted = db::table(EVENTS).filter(col("id").is_in(ids)).delete().await?;
                forgotten.events = forgotten.events.saturating_add(deleted);
            }

            Ok(forgotten)
        })
        .await
    }

    /// Apply every recorded event that hasn't been applied yet, oldest first: events for
    /// customers who weren't your users when they arrived, events in a format an earlier release
    /// didn't understand, events from an environment you have since accepted, and events whose
    /// delivery failed part way. Listeners hear about them with
    /// [`WebhookProcessed::replayed`] set.
    pub async fn replay(&self) -> laravel::Result<Replayed> {
        let mut replayed = Replayed::default();
        // First the events applied before this replay whose listeners haven't finished, so an
        // event applied below isn't tried twice in one run.
        self.notify_again(&mut replayed).await?;
        let mut after = 0_i64;

        loop {
            let batch: Vec<Unapplied> = db::table(EVENTS)
                .select(["id", "payload"])
                .filter(col("processed_at").is_null())
                .filter(col("id").gt(after))
                .order_by(col("id"))
                .limit(REPLAY_BATCH)
                .get()
                .await?;
            let Some(last) = batch.last() else { break };
            after = last.id;

            for unapplied in batch {
                let Ok(event) = WebhookEvent::from_body(unapplied.payload.as_bytes()) else {
                    replayed.unreadable = replayed.unreadable.saturating_add(1);
                    continue;
                };
                match self.apply(&event, true).await {
                    Ok(handled) => replayed.count(&handled),
                    // The event is applied and a listener failed: the next replay notifies again.
                    Err(error) if error.downcast_ref::<db::AfterCommitError>().is_some() => {
                        laravel::report(error);
                        replayed.processed = replayed.processed.saturating_add(1);
                        replayed.unnotified = replayed.unnotified.saturating_add(1);
                    }
                    Err(error) => return Err(error),
                }
            }
        }

        Ok(replayed)
    }

    /// Dispatch [`WebhookProcessed`] for each applied event whose listeners haven't finished: one
    /// of them failed, or the application stopped first. A listener that finished before the
    /// failure hears the event again. An event applied in the last five minutes is left for a
    /// later replay, since its listeners may still be running.
    async fn notify_again(&self, replayed: &mut Replayed) -> laravel::Result<()> {
        let settled_before = now_ms().saturating_sub(NOTIFY_AGAIN_AFTER_MS);
        let mut after = 0_i64;

        loop {
            let batch: Vec<Unnotified> = db::table(EVENTS)
                .select(["id", "payload", "user_id"])
                .filter(col("processed_at").lt(settled_before) & col("notified_at").is_null())
                .filter(col("id").gt(after))
                .order_by(col("id"))
                .limit(REPLAY_BATCH)
                .get()
                .await?;
            let Some(last) = batch.last() else { break };
            after = last.id;

            for unnotified in batch {
                let row = db::table(EVENTS).filter(col("id").eq(unnotified.id));
                let (Ok(event), Some(user_id)) = (
                    WebhookEvent::from_body(unnotified.payload.as_bytes()),
                    unnotified.user_id.map(UserId::new),
                ) else {
                    // Nothing to tell listeners about.
                    row.update(values! { notified_at: now_ms() }).await?;
                    continue;
                };
                let entitlements = self.entitlements_of(&user_id, &event).await?;
                let dispatched = WebhookProcessed {
                    event,
                    user_id,
                    entitlements,
                    replayed: true,
                }
                .dispatch()
                .await;

                match dispatched {
                    Ok(()) => {
                        row.update(values! { notified_at: now_ms() }).await?;
                        replayed.notified = replayed.notified.saturating_add(1);
                    }
                    Err(error) => {
                        laravel::report(error);
                        replayed.unnotified = replayed.unnotified.saturating_add(1);
                    }
                }
            }
        }

        Ok(())
    }

    /// A user's entitlements an event applied earlier is about, as stored now: the ones it names
    /// of its purchase (all of the purchase's when it names none), and any it was the last to
    /// change.
    async fn entitlements_of(&self, user: &UserId, event: &WebhookEvent) -> laravel::Result<Vec<Entitlement>> {
        let mut entitlements = self.entitlements(user).await?;
        entitlements.retain(|entitlement| {
            let named = event.entitlement_ids.is_empty() || event.entitlement_ids.contains(&entitlement.entitlement);

            entitlement.last_event_id.as_deref() == Some(event.id.as_str())
                || (event.changes_entitlements()
                    && named
                    && entitlement.product_id == event.product_id
                    && entitlement.store == event.store)
        });

        Ok(entitlements)
    }

    /// Delete recorded events that arrived more than `days` days ago and still aren't applied:
    /// ones for customers who never became users, from an environment you don't accept, or in a
    /// format no release understood. Returns how many. `revenuecat:replay` can't apply them
    /// afterwards.
    pub async fn prune_unapplied(&self, days: u32) -> laravel::Result<u64> {
        db::table(EVENTS)
            .filter(col("processed_at").is_null() & col("received_at").lt(days_ago(days)))
            .delete()
            .await
    }

    /// Delete recorded events applied more than `days` days ago, and return how many. Their
    /// bodies hold customers' subscriber attributes, which you may not want to keep. Events not
    /// applied yet are kept for `revenuecat:replay`; [`prune_unapplied`](Self::prune_unapplied)
    /// deletes those.
    pub async fn prune(&self, days: u32) -> laravel::Result<u64> {
        let before = days_ago(days);

        db::table(EVENTS)
            .filter(col("processed_at").is_not_null() & col("processed_at").lt(before))
            .delete()
            .await
    }

    /// Store a [`Subscriber`] you fetched yourself for one of your users, as
    /// [`refresh`](Self::refresh) does. `app_user_id` is the id you asked RevenueCat about.
    pub async fn apply_subscriber(
        &self,
        user: &UserId,
        app_user_id: &AppUserId,
        subscriber: &Subscriber,
    ) -> laravel::Result<Vec<Entitlement>> {
        let user_id = user.as_str();
        let asked = now_ms();
        let at = dated(subscriber.request_date_ms, asked);
        let canonical = subscriber.app_user_id.as_deref().unwrap_or(app_user_id.as_str());
        let mut known = subscriber.app_user_ids();
        known.push(app_user_id.clone());
        storable_subscriber(user_id, canonical, subscriber, at)?;
        let unplaced = self.unplaced(subscriber);

        db::transaction_with_attempts(self.config.transaction_attempts, async |tx| {
            let driver = tx.driver();
            // SQLite can't turn a read lock into a write lock once another writer is waiting, so
            // take the write lock first.
            db::table(ENTITLEMENTS)
                .filter(col("user_id").eq(user_id))
                .update(values! { active: col("active") })
                .await?;

            let mut expected = Vec::new();
            for entitlement in subscriber
                .entitlements
                .iter()
                .filter(|entitlement| match &entitlement.environment {
                    Some(environment) => self.accepted.environment(Some(environment)),
                    None => self.accepted.unnamed(),
                })
            {
                let change = Change {
                    user_id,
                    entitlement: &entitlement.entitlement,
                    app_user_id: Some(canonical),
                    product_id: entitlement.product_id.as_deref(),
                    store: entitlement.store.as_ref().map(Store::as_str),
                    environment: entitlement.environment.as_ref().map(Environment::as_str),
                    period_type: entitlement.period_type.as_ref().map(PeriodType::as_str),
                    purchased_at: entitlement.purchased_at_ms,
                    access: entitlement
                        .expires_at_ms_with(self.config.grace_periods)
                        .map_or(Access::Forever, Access::Until),
                    event_type: SUBSCRIBER_REFRESH,
                    event_id: None,
                    at,
                };
                expected.push(change.store(driver).await?);
            }

            let rows: Vec<Row> = db::table(ENTITLEMENTS)
                .filter(col("user_id").eq(user_id) & col("active").eq(true))
                .lock_for_update()
                .get()
                .await?;
            let gone: Vec<String> = rows
                .into_iter()
                .filter(|row| {
                    row.user_id == user_id
                        && !expected.contains(&row.entitlement_key)
                        && !unplaced.contains(&row.entitlement.as_str())
                        && row.last_event_at <= at
                        && row.expires_at.is_none_or(|expires_at| expires_at > at)
                        && row
                            .app_user_id
                            .as_deref()
                            .is_none_or(|id| known.iter().any(|known| known == id))
                })
                .map(|row| row.entitlement_key)
                .collect();

            if !gone.is_empty() {
                db::table(ENTITLEMENTS)
                    .filter(col("entitlement_key").is_in(&gone))
                    .update(values! {
                        active: false,
                        last_event_type: SUBSCRIBER_REFRESH,
                        last_event_id: None::<String>,
                        last_event_at: at,
                    })
                    .await?;
            }

            Ok(())
        })
        .await?;

        self.entitlements(user).await
    }

    /// The entitlements RevenueCat lists without saying which environment they were bought in,
    /// where such a purchase doesn't count: they are neither stored nor taken for gone.
    fn unplaced<'a>(&self, subscriber: &'a Subscriber) -> Vec<&'a str> {
        subscriber
            .entitlements
            .iter()
            .filter(|entitlement| entitlement.environment.is_none() && !self.accepted.unnamed())
            .map(|entitlement| entitlement.entitlement.as_str())
            .collect()
    }

    /// Every entitlement stored for a user, active or not, by entitlement.
    pub async fn entitlements(&self, user: &UserId) -> laravel::Result<Vec<Entitlement>> {
        let user_id = user.as_str();
        let rows: Vec<Row> = db::table(ENTITLEMENTS)
            .filter(col("user_id").eq(user_id))
            .order_by(col("entitlement"))
            .order_by(col("id"))
            .get()
            .await?;

        rows.into_iter()
            // Text comparison in the database may ignore case; user ids must match exactly.
            .filter(|row| row.user_id == user_id)
            .map(Row::into_entitlement)
            .collect()
    }

    /// The user's entitlements that grant access now, from a store environment
    /// `REVENUECAT_ENVIRONMENTS` lists.
    pub async fn active_entitlements(&self, user: &UserId) -> laravel::Result<Vec<Entitlement>> {
        let now = laravel::now().timestamp();
        let mut entitlements = self.entitlements(user).await?;
        entitlements.retain(|entitlement| self.grants_access_at(entitlement, now));

        Ok(entitlements)
    }

    /// Whether an entitlement grants access now: it has neither ended nor expired, and comes
    /// from a store environment `REVENUECAT_ENVIRONMENTS` lists.
    #[must_use]
    pub fn grants_access(&self, entitlement: &Entitlement) -> bool {
        self.grants_access_at(entitlement, laravel::now().timestamp())
    }

    fn grants_access_at(&self, entitlement: &Entitlement, moment: Timestamp) -> bool {
        entitlement.is_current_at(moment) && self.accepted.environment(entitlement.environment.as_ref())
    }

    /// Whether the user has this entitlement now, from any purchase. Declare your entitlements
    /// with [`entitlements!`](crate::entitlements).
    pub async fn has_active<E: EntitlementId>(&self, user: &UserId, entitlement: E) -> laravel::Result<bool> {
        Ok(self
            .active_entitlements(user)
            .await?
            .iter()
            .any(|active| active.is(entitlement)))
    }

    /// Which of your entitlements the user has now, from any purchase, each once, in declaration
    /// order.
    pub async fn active<E: EntitlementId>(&self, user: &UserId) -> laravel::Result<Vec<E>> {
        let active = self.active_entitlements(user).await?;

        Ok(E::ALL
            .iter()
            .copied()
            .filter(|&entitlement| active.iter().any(|row| row.is(entitlement)))
            .collect())
    }
}

/// Dispatch the event for a webhook event applied in the current transaction, and note that its
/// listeners finished. Listeners wait for the commit and the note waits behind them, so the event
/// counts as notified only once they have all finished.
async fn announce(processed: WebhookProcessed, event_key: String) -> laravel::Result<()> {
    processed.dispatch().await?;

    db::after_commit(move || async move {
        db::table(EVENTS)
            .filter(col("event_key").eq(event_key.as_str()))
            .update(values! { notified_at: now_ms() })
            .await
            .map(|_| ())
    })
    .await
}

/// Turn off a user's active entitlements that `which` picks, unless they hold information newer
/// than `at`, recording `event` as what ended them. Returns their keys.
async fn end(
    user_id: &str,
    which: impl Fn(&Row) -> bool,
    event: &WebhookEvent,
    at: i64,
) -> laravel::Result<Vec<String>> {
    let rows: Vec<Row> = db::table(ENTITLEMENTS)
        .filter(col("user_id").eq(user_id) & col("active").eq(true))
        .lock_for_update()
        .get()
        .await?;
    let ended: Vec<String> = rows
        .into_iter()
        .filter(|row| row.user_id == user_id && row.last_event_at <= at && which(row))
        .map(|row| row.entitlement_key)
        .collect();

    if !ended.is_empty() {
        db::table(ENTITLEMENTS)
            .filter(col("entitlement_key").is_in(&ended))
            .update(values! {
                active: false,
                last_event_type: event.event_type.as_str(),
                last_event_id: event.id.as_str(),
                last_event_at: at,
            })
            .await?;
    }

    Ok(ended)
}

/// End what a `TRANSFER` took from the users it moved purchases away from: their entitlements
/// last heard of under one of the app user ids it names.
async fn end_transferred(previous_owners: &[UserId], event: &WebhookEvent, at: i64) -> laravel::Result<Vec<String>> {
    let mut keys = Vec::new();
    for from in previous_owners {
        keys.extend(
            end(
                from.as_str(),
                |row| {
                    row.app_user_id
                        .as_deref()
                        .is_some_and(|id| event.transferred_from.iter().any(|from| from == id))
                },
                event,
                at,
            )
            .await?,
        );
    }

    Ok(keys)
}

/// End a user's temporary grant of an entitlement that the store never confirmed, when its
/// `EXPIRATION` arrives. The expiration may name a product the grant didn't, so it can land on
/// another row (`stored`).
async fn end_temporary_grant(
    user_id: &str,
    entitlement: &str,
    stored: &str,
    event: &WebhookEvent,
    at: i64,
) -> laravel::Result<Vec<String>> {
    end(
        user_id,
        |row| {
            row.entitlement == entitlement
                && row.entitlement_key != stored
                && row.last_event_type == EventType::TemporaryEntitlementGrant.as_str()
        },
        event,
        at,
    )
    .await
}

/// Lock the row `row` matches for the rest of the transaction, running `insert` first when it is
/// missing.
///
/// On MySQL and MariaDB a locking statement on a missing key also locks the gap around it, and
/// racing inserts into that gap deadlock, so look with a plain read first. An `insert_or_ignore`
/// that met a row another transaction just inserted can still deadlock there; the retry then finds
/// the row. SQLite can't turn a read lock into a write lock while another writer waits, so there
/// the transaction writes before it reads.
async fn claim(
    driver: Driver,
    row: &db::Builder,
    insert: impl AsyncFnOnce() -> laravel::Result<u64>,
) -> laravel::Result<()> {
    match driver {
        Driver::Sqlite => {
            row.clone().update(values! { id: col("id") }).await?;
        }
        Driver::MySql | Driver::MariaDb | Driver::Postgres => {}
    }
    if !row.exists().await? {
        insert().await?;
    }
    row.clone().update(values! { id: col("id") }).await?;
    Ok(())
}

async fn rows_by_key(keys: &[String]) -> laravel::Result<Vec<Entitlement>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }

    let rows: Vec<Row> = db::table(ENTITLEMENTS)
        .filter(col("entitlement_key").is_in(keys))
        .order_by(col("entitlement"))
        .get()
        .await?;

    rows.into_iter().map(Row::into_entitlement).collect()
}

fn entitlement_key(user_id: &str, store: Option<&str>, product_id: Option<&str>, entitlement: &str) -> String {
    let mut hasher = Sha256::new();
    for part in [
        user_id,
        store.unwrap_or("UNKNOWN"),
        product_id.unwrap_or(""),
        entitlement,
    ] {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }

    crate::hex(&hasher.finalize())
}

/// When something happened: the time it carries, or else when it arrived, and no more than
/// [`MAX_EARLY_MS`] after it arrived.
fn dated(carried: Option<i64>, arrived: i64) -> i64 {
    carried.unwrap_or(arrived).min(arrived.saturating_add(MAX_EARLY_MS))
}

/// Fails when one of these values holds a NUL character or has more characters than its column
/// holds, before anything is written.
fn storable<'a>(values: impl IntoIterator<Item = (&'static str, Option<&'a str>, usize)>) -> laravel::Result<()> {
    let values: Vec<_> = values.into_iter().collect();
    if let Some(name) = lengths::first_with_nul(values.iter().map(|&(name, value, _)| (name, value))) {
        return Err(laravel::abort_with(
            500,
            format!("revenuecat-for-laravel: the {name} holds a NUL character."),
        ));
    }

    match lengths::first_too_long(values) {
        Some((name, most)) => Err(laravel::abort_with(
            500,
            format!("revenuecat-for-laravel: the {name} is longer than {most} characters."),
        )),
        None => Ok(()),
    }
}

/// Fails when a subscriber dated `at` has a value or a time that can't be stored for this user,
/// before anything is written.
fn storable_subscriber(user_id: &str, app_user_id: &str, subscriber: &Subscriber, at: i64) -> laravel::Result<()> {
    storable([
        ("user id", Some(user_id), lengths::ID),
        ("app user id", Some(app_user_id), lengths::ID),
    ])?;
    for entitlement in &subscriber.entitlements {
        storable([
            ("entitlement", Some(entitlement.entitlement.as_str()), lengths::ID),
            ("product", entitlement.product_id.as_deref(), lengths::ID),
            ("store", entitlement.store.as_ref().map(Store::as_str), lengths::LABEL),
            (
                "environment",
                entitlement.environment.as_ref().map(Environment::as_str),
                lengths::LABEL,
            ),
            (
                "period type",
                entitlement.period_type.as_ref().map(PeriodType::as_str),
                lengths::LABEL,
            ),
        ])?;
        storable_times([
            ("purchase date", entitlement.purchased_at_ms),
            ("expiry", entitlement.expires_at_ms),
            ("grace period's end", entitlement.grace_period_expires_at_ms),
        ])?;
    }

    storable_times([("request date", Some(at))])
}

/// Leave an event recorded but unapplied, noting the user it is for, so forgetting the user
/// finds it.
async fn unapplied(event: &db::Builder, user_id: Option<&UserId>, left: Handled) -> laravel::Result<Handled> {
    if let Some(user_id) = user_id {
        event.clone().update(values! { user_id: user_id.as_str() }).await?;
    }

    Ok(left)
}

/// Fails when one of these times is one no timestamp holds, which couldn't be read back from the
/// database, before anything is written.
fn storable_times(times: impl IntoIterator<Item = (&'static str, Option<i64>)>) -> laravel::Result<()> {
    let unusable = times
        .into_iter()
        .find(|(_, time)| time.is_some_and(|millis| Timestamp::from_millisecond(millis).is_err()));

    match unusable {
        Some((name, _)) => Err(laravel::abort_with(
            500,
            format!("revenuecat-for-laravel: the {name} is not a time that can be stored."),
        )),
        None => Ok(()),
    }
}

/// The user your [`Users`] found, unless their id can't be stored. Such a customer is taken for
/// no user of yours, so the event is recorded for a later replay, and the id is reported.
fn storable_user(found: Option<UserId>) -> Option<UserId> {
    let user_id = found?;
    match storable([("user id", Some(user_id.as_str()), lengths::ID)]) {
        Ok(()) => Some(user_id),
        Err(error) => {
            laravel::report(error);
            None
        }
    }
}

fn days_ago(days: u32) -> i64 {
    days_before(now_ms(), days)
}

fn days_before(moment: i64, days: u32) -> i64 {
    moment.saturating_sub(i64::from(days).saturating_mul(86_400_000))
}

fn now_ms() -> i64 {
    laravel::now().timestamp().as_millisecond()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::users::AppUserIdIsUserId;

    fn service(authorization: Option<&str>) -> RevenueCat {
        RevenueCat::with_shared_users(
            RevenueCatConfig {
                webhook_authorization: authorization.map(str::to_owned),
                ..RevenueCatConfig::default()
            },
            Arc::new(AppUserIdIsUserId),
        )
    }

    #[test]
    fn the_header_must_match_exactly() {
        let service = service(Some(SECRET));

        assert!(service.authorized(Some(SECRET)));
        assert!(service.authorized(Some(&format!(" {SECRET} "))));
        assert!(!service.authorized(Some(&SECRET[..SECRET.len() - 1])));
        assert!(!service.authorized(Some(&SECRET.to_lowercase())));
        assert!(!service.authorized(None));
    }

    #[test]
    fn the_previous_header_is_authorized_while_it_is_set() {
        const PREVIOUS: &str = "Bearer fedcba9876543210FEDCBA9876543210";
        let rotating = RevenueCat::new(
            RevenueCatConfig {
                webhook_authorization: Some(SECRET.to_owned()),
                webhook_authorization_previous: Some(PREVIOUS.to_owned()),
                ..RevenueCatConfig::default()
            },
            AppUserIdIsUserId,
        )
        .unwrap();

        assert!(rotating.authorized(Some(SECRET)));
        assert!(rotating.authorized(Some(PREVIOUS)));
        assert!(!rotating.authorized(Some(&format!("{SECRET}{PREVIOUS}"))));
        assert!(!rotating.authorized(Some("")));
        assert!(!service(Some(SECRET)).authorized(Some(PREVIOUS)));

        let short = RevenueCatConfig {
            webhook_authorization: Some(SECRET.to_owned()),
            webhook_authorization_previous: Some("Bearer s3cret".to_owned()),
            ..RevenueCatConfig::default()
        };
        let error = RevenueCat::new(short.clone(), AppUserIdIsUserId).unwrap_err();
        assert!(
            error.to_string().contains("REVENUECAT_WEBHOOK_AUTHORIZATION_PREVIOUS"),
            "{error}"
        );
        let short = RevenueCat::with_shared_users(short, Arc::new(AppUserIdIsUserId));
        assert!(short.authorized(Some(SECRET)));
        assert!(!short.authorized(Some("Bearer s3cret")));
    }

    #[test]
    fn a_short_header_is_never_authorized() {
        assert!(!service(Some("Bearer s3cret")).authorized(Some("Bearer s3cret")));
    }

    #[test]
    fn a_header_set_as_both_the_current_and_the_previous_one_is_authorized() {
        let both = RevenueCat::new(
            RevenueCatConfig {
                webhook_authorization: Some(SECRET.to_owned()),
                webhook_authorization_previous: Some(format!(" {SECRET} ")),
                ..RevenueCatConfig::default()
            },
            AppUserIdIsUserId,
        )
        .unwrap();

        assert!(both.authorized(Some(SECRET)));
        assert!(!both.authorized(Some(&SECRET.to_lowercase())));
    }

    proptest::proptest! {
        /// A header is authorized exactly when it is one of the configured ones, whichever
        /// settings hold them and whether or not they hold the same one.
        #[test]
        fn a_header_is_authorized_exactly_when_it_is_a_configured_one(
            current in proptest::option::weighted(0.9, 0_usize..2),
            previous in proptest::option::of(0_usize..2),
            given in proptest::option::weighted(0.9, 0_usize..3),
            padded in proptest::bool::ANY,
        ) {
            let header = |index: usize| format!("Bearer {}", index.to_string().repeat(32));
            let service = RevenueCat::new(
                RevenueCatConfig {
                    webhook_authorization: current.map(header),
                    webhook_authorization_previous: previous.map(header),
                    ..RevenueCatConfig::default()
                },
                AppUserIdIsUserId,
            )
            .unwrap();
            let sent = given.map(|index| if padded { format!(" {}\t", header(index)) } else { header(index) });

            proptest::prop_assert_eq!(
                service.authorized(sent.as_deref()),
                given.is_some() && (given == current || given == previous)
            );
        }
    }

    const SECRET: &str = "Bearer 0123456789abcdef0123456789ABCDEF";

    #[test]
    fn nothing_is_authorized_without_a_configured_header() {
        assert!(!service(None).authorized(Some("")));
        assert!(!service(Some(" ")).authorized(Some(" ")));
    }

    #[test]
    fn keys_keep_their_parts_apart() {
        assert_ne!(
            entitlement_key("1", Some("A"), Some("b:c"), "pro"),
            entitlement_key("1", Some("A:b"), Some("c"), "pro")
        );
        assert_ne!(
            entitlement_key("1", None, None, "pro"),
            entitlement_key("2", None, None, "pro")
        );
    }

    #[test]
    fn debug_output_hides_the_secrets() {
        let output = format!("{:?}", service(Some("Bearer hunter2hunter2hunter2hunter2")));

        assert!(output.starts_with("RevenueCat { config: RevenueCatConfig {"));
        assert!(output.contains("[redacted]"));
        assert!(!output.contains("hunter2"));
    }

    #[test]
    fn the_settings_in_use_are_the_ones_given() {
        assert_eq!(service(Some(SECRET)).config().webhook_authorization(), Some(SECRET));
    }

    fn entitlement(active: bool, expires_at: Option<i64>) -> Entitlement {
        let time = |millis| Timestamp::from_millisecond(millis).unwrap();
        Entitlement {
            user_id: UserId::new("42"),
            entitlement: "pro".to_owned(),
            product_id: None,
            store: None,
            environment: None,
            period_type: None,
            app_user_id: None,
            purchased_at: None,
            expires_at: expires_at.map(time),
            active,
            last_event_type: Some(EventType::Renewal),
            last_event_id: None,
            last_event_at: time(0),
        }
    }

    proptest::proptest! {
        #[test]
        fn access_ends_at_the_expiry(
            expires in 0_i64..4_000_000_000_000,
            offset in -1_000_000_i64..1_000_000,
            active: bool,
        ) {
            let moment = Timestamp::from_millisecond(expires + offset).unwrap();

            proptest::prop_assert_eq!(entitlement(active, Some(expires)).is_current_at(moment), active && offset < 0);
            proptest::prop_assert_eq!(entitlement(active, None).is_current_at(moment), active);
        }
    }

    #[test]
    fn access_ends_at_the_exact_millisecond_of_expiry() {
        let expires = 1_800_000_000_000;
        let at = |millis| Timestamp::from_millisecond(millis).unwrap();

        assert!(entitlement(true, Some(expires)).is_current_at(at(expires - 1)));
        assert!(!entitlement(true, Some(expires)).is_current_at(at(expires)));
    }

    #[test]
    fn nothing_is_dated_long_after_it_arrived() {
        assert_eq!(dated(Some(1_000), 5_000), 1_000);
        assert_eq!(dated(None, 5_000), 5_000);
        assert_eq!(dated(Some(5_000 + MAX_EARLY_MS), 5_000), 5_000 + MAX_EARLY_MS);
        assert_eq!(dated(Some(5_001 + MAX_EARLY_MS), 5_000), 5_000 + MAX_EARLY_MS);
        assert_eq!(dated(Some(i64::MAX), i64::MAX), i64::MAX);
    }

    proptest::proptest! {
        #[test]
        fn a_date_is_the_one_carried_unless_it_is_long_after_arrival(carried: Option<i64>, arrived: i64) {
            let at = dated(carried, arrived);
            let latest = arrived.saturating_add(MAX_EARLY_MS);

            proptest::prop_assert!(at <= latest);
            match carried {
                Some(carried) if carried <= latest => proptest::prop_assert_eq!(at, carried),
                Some(_) => proptest::prop_assert_eq!(at, latest),
                None => proptest::prop_assert_eq!(at, arrived),
            }
        }

        #[test]
        fn days_before_a_moment_is_that_many_days_earlier(moment in 0_i64..4_000_000_000_000, days: u32) {
            let before = days_before(moment, days);

            proptest::prop_assert_eq!(moment - before, i64::from(days) * 86_400_000);
            proptest::prop_assert_eq!(days_before(i64::MIN, days), i64::MIN);
        }
    }

    #[test]
    fn replays_are_counted_by_outcome() {
        let event_id = String::from("e");
        let outcomes = [
            Handled::Processed {
                event_id: event_id.clone(),
                user_id: UserId::new("42"),
                entitlements: Vec::new(),
            },
            Handled::Ignored {
                event_id: event_id.clone(),
            },
            Handled::Unsupported {
                event_id: event_id.clone(),
                api_version: None,
            },
            Handled::Duplicate {
                event_id: event_id.clone(),
            },
            Handled::OtherEnvironment {
                event_id: event_id.clone(),
                environment: None,
            },
            Handled::Incomplete { event_id },
            Handled::Unauthorized,
            Handled::Invalid(InvalidPayload::NotJson),
        ];
        let mut replayed = Replayed::default();
        for (times, handled) in outcomes.iter().enumerate() {
            for _ in 0..=times {
                replayed.count(handled);
            }
        }

        assert_eq!(
            replayed,
            Replayed {
                notified: 0,
                unnotified: 0,
                processed: 1,
                ignored: 2,
                unsupported: 3,
                duplicate: 4,
                other_environment: 5,
                incomplete: 6,
                unreadable: 15
            }
        );
    }
}

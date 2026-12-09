//! Webhook events, read from the JSON RevenueCat sends.

use std::fmt;

use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::ids::AppUserId;

/// Event types that grant, extend or end an entitlement. Any other type (`TEST`, `TRANSFER`,
/// `SUBSCRIBER_ALIAS`, `EXPERIMENT_ENROLLMENT`, `INVOICE_ISSUANCE`, ...) is recorded and passed to
/// your listeners, but changes no entitlement.
pub const ENTITLEMENT_EVENTS: [&str; 12] = [
    "INITIAL_PURCHASE",
    "RENEWAL",
    "PRODUCT_CHANGE",
    "CANCELLATION",
    "UNCANCELLATION",
    "NON_RENEWING_PURCHASE",
    "SUBSCRIPTION_PAUSED",
    "EXPIRATION",
    "BILLING_ISSUE",
    "SUBSCRIPTION_EXTENDED",
    "TEMPORARY_ENTITLEMENT_GRANT",
    "REFUND_REVERSED",
];

/// Event types that end access at once, whatever the expiry date says. Every other entitlement
/// event leaves access on until the expiry date: a cancelled subscription runs to the end of the
/// period it was paid for, and a `SUBSCRIPTION_PAUSED` subscription pauses at the end of its
/// period, when RevenueCat sends an `EXPIRATION`. A `CANCELLATION` without an expiry also ends
/// access at once: it is the refund of a purchase that never expires.
pub const ENDING_EVENTS: [&str; 1] = ["EXPIRATION"];

/// How long a `TEMPORARY_ENTITLEMENT_GRANT` lasts at most. RevenueCat sends it with no expiry
/// while a store can't confirm a purchase, and the grant lasts at most 24 hours.
pub const TEMPORARY_GRANT_MS: i64 = 86_400_000;

/// Why a webhook body was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InvalidPayload {
    /// The body isn't JSON.
    #[error("The webhook body is not JSON.")]
    NotJson,
    /// The body has no `event` object.
    #[error("The webhook body has no event object.")]
    NoEvent,
    /// The event has no `type`.
    #[error("The webhook event has no type.")]
    NoType,
}

/// One webhook event. Text fields are trimmed, and blank ones are `None`. Times are milliseconds
/// since the Unix epoch, as RevenueCat sends them.
///
/// Its `Debug` output leaves out [`raw`](Self::raw), whose subscriber attributes can hold email
/// addresses, phone numbers and device ids.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct WebhookEvent {
    /// RevenueCat's event id. An event without one gets a SHA-256 of its JSON instead, so a
    /// repeated delivery still has the same id.
    pub id: String,
    /// The event type, upper case.
    pub event_type: String,
    /// The app user id the event is about.
    pub app_user_id: Option<String>,
    /// The first app user id this customer had.
    pub original_app_user_id: Option<String>,
    /// Every other app user id RevenueCat knows for this customer.
    pub aliases: Vec<String>,
    /// For a `TRANSFER`, the app user ids the purchases moved from.
    pub transferred_from: Vec<String>,
    /// For a `TRANSFER`, the app user ids the purchases moved to.
    pub transferred_to: Vec<String>,
    /// The store's product id.
    pub product_id: Option<String>,
    /// The entitlements the product unlocks.
    pub entitlement_ids: Vec<String>,
    /// `APP_STORE`, `PLAY_STORE`, `STRIPE`, ..., upper case.
    pub store: Option<String>,
    /// `PRODUCTION` or `SANDBOX`, upper case.
    pub environment: Option<String>,
    /// `NORMAL`, `TRIAL`, `INTRO`, ..., upper case.
    pub period_type: Option<String>,
    /// When the purchase was made.
    pub purchased_at_ms: Option<i64>,
    /// When the purchase stops granting access, if it ever does.
    pub expiration_at_ms: Option<i64>,
    /// When a billing grace period ends, for a `BILLING_ISSUE` during one.
    pub grace_period_expiration_at_ms: Option<i64>,
    /// When RevenueCat produced the event.
    pub event_timestamp_ms: Option<i64>,
    /// The body's `api_version`, if it had one.
    pub api_version: Option<String>,
    /// The event object exactly as received.
    pub raw: Value,
}

impl WebhookEvent {
    /// Read a webhook body: `{"api_version": "1.0", "event": {...}}`.
    pub fn from_body(body: &[u8]) -> Result<Self, InvalidPayload> {
        let payload: Value = serde_json::from_slice(body).map_err(|_| InvalidPayload::NotJson)?;
        let event = payload
            .get("event")
            .and_then(Value::as_object)
            .ok_or(InvalidPayload::NoEvent)?;

        let mut parsed = Self::from_event(event)?;
        parsed.api_version = text(payload.get("api_version"));

        Ok(parsed)
    }

    /// Read the `event` object of a webhook body.
    pub fn from_event(event: &Map<String, Value>) -> Result<Self, InvalidPayload> {
        let get = |key: &str| text(event.get(key));
        let strings = |key: &str| list(event.get(key));
        let upper = |key: &str| text(event.get(key)).map(|value| value.to_uppercase());
        let time = |key: &str| millis(event.get(key));

        let event_type = upper("type").ok_or(InvalidPayload::NoType)?;
        let id = get("id").unwrap_or_else(|| {
            let mut hasher = Sha256::new();
            canonical(&Value::Object(event.clone()), &mut hasher);
            crate::hex(&hasher.finalize())
        });
        let mut entitlement_ids = strings("entitlement_ids");
        if entitlement_ids.is_empty() {
            entitlement_ids.extend(get("entitlement_id"));
        }

        Ok(Self {
            id,
            event_type,
            app_user_id: get("app_user_id"),
            original_app_user_id: get("original_app_user_id"),
            aliases: strings("aliases"),
            transferred_from: strings("transferred_from"),
            transferred_to: strings("transferred_to"),
            product_id: get("product_id"),
            entitlement_ids,
            store: upper("store"),
            environment: upper("environment"),
            period_type: upper("period_type"),
            purchased_at_ms: time("purchased_at_ms"),
            expiration_at_ms: time("expiration_at_ms"),
            grace_period_expiration_at_ms: time("grace_period_expiration_at_ms"),
            event_timestamp_ms: time("event_timestamp_ms"),
            api_version: None,
            raw: Value::Object(event.clone()),
        })
    }

    /// Whether this package understands the body's format: webhook API version 1, or no
    /// version given. Events in any other format are recorded but not applied, so a later
    /// release that understands them can apply them with `revenuecat:replay`.
    #[must_use]
    pub fn is_supported(&self) -> bool {
        self.api_version
            .as_deref()
            .is_none_or(|version| version == "1" || version.starts_with("1."))
    }

    /// The webhook body this event came in, rebuilt from its parts.
    #[must_use]
    pub fn body(&self) -> Value {
        serde_json::json!({ "api_version": self.api_version, "event": self.raw })
    }

    /// Every app user id the event names, most specific first, each once: the app user id, the
    /// original one, the aliases, and for a `TRANSFER` the ids the purchases moved to.
    #[must_use]
    pub fn app_user_ids(&self) -> Vec<AppUserId> {
        let mut ids: Vec<AppUserId> = Vec::new();
        let transfer = if self.event_type == "TRANSFER" {
            self.transferred_to.as_slice()
        } else {
            &[]
        };
        let candidates = self
            .app_user_id
            .iter()
            .chain(&self.original_app_user_id)
            .chain(&self.aliases)
            .chain(transfer);

        for id in candidates {
            if !ids.iter().any(|known| known == id.as_str()) {
                ids.push(AppUserId::new(id.as_str()));
            }
        }

        ids
    }

    /// Whether this type of event grants, extends or ends an entitlement.
    #[must_use]
    pub fn changes_entitlements(&self) -> bool {
        ENTITLEMENT_EVENTS.contains(&self.event_type.as_str())
    }

    /// Whether this event ends access at once: an `EXPIRATION`, or a `CANCELLATION` of a purchase
    /// that never expires, which RevenueCat sends when such a purchase is refunded.
    #[must_use]
    pub fn ends_access(&self) -> bool {
        ENDING_EVENTS.contains(&self.event_type.as_str())
            || (self.event_type == "CANCELLATION" && self.expiration_at_ms.is_none())
    }

    /// When the access this event grants ends, if it ever does: the expiry, or the end of a later
    /// billing grace period, and no later than a day after a `TEMPORARY_ENTITLEMENT_GRANT`.
    #[must_use]
    pub fn expires_at_ms(&self) -> Option<i64> {
        self.expires_at_ms_given(self.event_timestamp_ms)
    }

    /// [`expires_at_ms`](Self::expires_at_ms), counting a temporary grant from `at` when the event
    /// has no time of its own.
    pub(crate) fn expires_at_ms_given(&self, at: Option<i64>) -> Option<i64> {
        let expires = self
            .expiration_at_ms
            .map(|expires| expires.max(self.grace_period_expiration_at_ms.unwrap_or(expires)));
        if self.event_type != "TEMPORARY_ENTITLEMENT_GRANT" {
            return expires;
        }
        match (
            expires,
            self.event_timestamp_ms.or(at).map(|at| at + TEMPORARY_GRANT_MS),
        ) {
            (Some(expires), Some(limit)) => Some(expires.min(limit)),
            (expires, limit) => expires.or(limit),
        }
    }

    /// The entitlements this event changes: the ones it names, or none for an event type that
    /// changes no entitlement. An event that names none gets `default` when the access it grants
    /// expires or ends, and nothing otherwise.
    #[must_use]
    pub fn entitlements(&self, default: Option<&str>) -> Vec<String> {
        if !self.changes_entitlements() {
            return Vec::new();
        }
        if self.entitlement_ids.is_empty() {
            return default
                .filter(|_| self.ends_access() || self.expires_at_ms().is_some())
                .map(str::to_owned)
                .into_iter()
                .collect();
        }

        let mut entitlements: Vec<String> = Vec::new();
        for id in &self.entitlement_ids {
            if !entitlements.contains(id) {
                entitlements.push(id.clone());
            }
        }

        entitlements
    }
}

impl fmt::Debug for WebhookEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookEvent")
            .field("id", &self.id)
            .field("event_type", &self.event_type)
            .field("app_user_id", &self.app_user_id)
            .field("original_app_user_id", &self.original_app_user_id)
            .field("aliases", &self.aliases)
            .field("transferred_from", &self.transferred_from)
            .field("transferred_to", &self.transferred_to)
            .field("product_id", &self.product_id)
            .field("entitlement_ids", &self.entitlement_ids)
            .field("store", &self.store)
            .field("environment", &self.environment)
            .field("period_type", &self.period_type)
            .field("purchased_at_ms", &self.purchased_at_ms)
            .field("expiration_at_ms", &self.expiration_at_ms)
            .field("grace_period_expiration_at_ms", &self.grace_period_expiration_at_ms)
            .field("event_timestamp_ms", &self.event_timestamp_ms)
            .field("api_version", &self.api_version)
            .finish_non_exhaustive()
    }
}

/// Feeds a JSON value to the hasher with object keys sorted, so the same event hashes the same
/// whatever order its keys arrived in.
fn canonical(value: &Value, hasher: &mut Sha256) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            hasher.update(b"{");
            for key in keys {
                hasher.update(Value::from(key.as_str()).to_string().as_bytes());
                hasher.update(b":");
                canonical(&map[key], hasher);
                hasher.update(b",");
            }
            hasher.update(b"}");
        }
        Value::Array(items) => {
            hasher.update(b"[");
            for item in items {
                canonical(item, hasher);
                hasher.update(b",");
            }
            hasher.update(b"]");
        }
        other => hasher.update(other.to_string().as_bytes()),
    }
}

pub(crate) fn text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

pub(crate) fn list(value: Option<&Value>) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    for item in value.and_then(Value::as_array).into_iter().flatten() {
        if let Some(item) = text(Some(item))
            && !items.contains(&item)
        {
            items.push(item);
        }
    }

    items
}

#[allow(clippy::cast_possible_truncation)]
pub(crate) fn millis(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_number()?;

    number.as_i64().or_else(|| {
        number
            .as_f64()
            .filter(|value| value.is_finite() && value.abs() < 9.0e15)
            .map(|value| value.round() as i64)
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    fn event(value: Value) -> WebhookEvent {
        let Value::Object(event) = value else {
            panic!("not an object")
        };
        WebhookEvent::from_event(&event).unwrap()
    }

    #[test]
    fn a_paused_subscription_keeps_access_until_it_expires() {
        let paused = event(json!({ "type": "SUBSCRIPTION_PAUSED", "expiration_at_ms": 1_655_366_648_845_i64 }));
        assert!(!paused.ends_access());
        assert_eq!(paused.expires_at_ms(), Some(1_655_366_648_845));
        assert!(event(json!({ "type": "EXPIRATION" })).ends_access());
    }

    #[test]
    fn a_temporary_grant_lasts_a_day_at_most() {
        let at = 1_744_824_815_307_i64;
        let grant = event(json!({ "type": "TEMPORARY_ENTITLEMENT_GRANT", "event_timestamp_ms": at }));
        assert_eq!(grant.expires_at_ms(), Some(at + TEMPORARY_GRANT_MS));

        let longer = event(json!({
            "type": "TEMPORARY_ENTITLEMENT_GRANT",
            "event_timestamp_ms": at,
            "expiration_at_ms": at + 2 * TEMPORARY_GRANT_MS,
        }));
        assert_eq!(longer.expires_at_ms(), Some(at + TEMPORARY_GRANT_MS));
    }

    #[test]
    fn a_refund_of_a_purchase_that_never_expires_ends_access() {
        assert!(event(json!({ "type": "CANCELLATION" })).ends_access());
        assert!(!event(json!({ "type": "CANCELLATION", "expiration_at_ms": 1_601_336_705_000_i64 })).ends_access());
        assert!(!event(json!({ "type": "REFUND_REVERSED" })).ends_access());
    }

    #[test]
    fn a_temporary_grant_without_a_time_counts_from_when_it_arrived() {
        let grant = event(json!({ "type": "TEMPORARY_ENTITLEMENT_GRANT" }));
        assert_eq!(grant.expires_at_ms(), None);
        assert_eq!(grant.expires_at_ms_given(Some(1_000)), Some(1_000 + TEMPORARY_GRANT_MS));
    }

    #[test]
    fn debug_output_leaves_out_the_subscriber_attributes() {
        let event = event(json!({
            "type": "RENEWAL",
            "subscriber_attributes": { "$email": { "value": "someone@example.com" } },
        }));
        let output = format!("{event:?}");

        assert!(output.starts_with("WebhookEvent { id: "));
        assert!(output.contains(r#"event_type: "RENEWAL""#));
        assert!(!output.contains("someone@example.com"));
    }

    #[test]
    fn a_billing_grace_period_extends_access() {
        let issue = event(json!({
            "type": "BILLING_ISSUE",
            "expiration_at_ms": 1_601_319_047_000_i64,
            "grace_period_expiration_at_ms": 1_601_933_447_000_i64,
        }));
        assert_eq!(issue.expires_at_ms(), Some(1_601_933_447_000));

        let past = event(json!({
            "type": "BILLING_ISSUE",
            "expiration_at_ms": 1_601_319_047_000_i64,
            "grace_period_expiration_at_ms": 1_600_000_000_000_i64,
        }));
        assert_eq!(past.expires_at_ms(), Some(1_601_319_047_000));
        assert_eq!(event(json!({ "type": "RENEWAL" })).expires_at_ms(), None);
    }

    #[test]
    fn reads_a_renewal() {
        let event = event(json!({
            "id": "CD489E0E-5D52-4E03-966B-A7F17788E432",
            "type": "renewal",
            "app_user_id": " 42 ",
            "original_app_user_id": "$RCAnonymousID:8f2",
            "aliases": ["$RCAnonymousID:8f2", "42", ""],
            "product_id": "pro_monthly",
            "entitlement_ids": ["pro"],
            "store": "app_store",
            "environment": "PRODUCTION",
            "period_type": "NORMAL",
            "purchased_at_ms": 1_765_000_000_000_i64,
            "expiration_at_ms": 1_767_600_000_000_i64,
            "event_timestamp_ms": 1_765_000_000_123_i64,
        }));

        assert_eq!(event.id, "CD489E0E-5D52-4E03-966B-A7F17788E432");
        assert_eq!(event.event_type, "RENEWAL");
        assert_eq!(event.app_user_ids(), ["42", "$RCAnonymousID:8f2"]);
        assert_eq!(event.store.as_deref(), Some("APP_STORE"));
        assert_eq!(event.entitlements(None), ["pro"]);
        assert_eq!(event.expiration_at_ms, Some(1_767_600_000_000));
        assert!(!event.ends_access());
    }

    #[test]
    fn only_version_one_bodies_are_supported() {
        let read = |version: Value| {
            let body = json!({ "api_version": version, "event": { "type": "RENEWAL" } });
            WebhookEvent::from_body(body.to_string().as_bytes()).unwrap()
        };

        assert!(read(json!("1.0")).is_supported());
        assert!(read(json!("1")).is_supported());
        assert!(read(json!("1.3")).is_supported());
        assert!(read(Value::Null).is_supported());
        assert!(!read(json!("2.0")).is_supported());
        assert!(!read(json!("10.0")).is_supported());
        assert_eq!(read(json!("2.0")).body()["api_version"], "2.0");
    }

    #[test]
    fn falls_back_to_the_single_entitlement_and_then_the_default() {
        let single = event(json!({ "type": "INITIAL_PURCHASE", "entitlement_id": "pro" }));
        let none = event(json!({ "type": "INITIAL_PURCHASE", "expiration_at_ms": 1_767_600_000_000_i64 }));

        assert_eq!(single.entitlements(Some("basic")), ["pro"]);
        assert_eq!(none.entitlements(Some("basic")), ["basic"]);
        assert_eq!(none.entitlements(None), Vec::<String>::new());
    }

    #[test]
    fn the_default_goes_only_to_events_that_expire_or_end() {
        let consumable = event(json!({ "type": "NON_RENEWING_PURCHASE" }));
        let grant = event(json!({ "type": "TEMPORARY_ENTITLEMENT_GRANT", "event_timestamp_ms": 1_000 }));
        let expiration = event(json!({ "type": "EXPIRATION" }));
        let refund = event(json!({ "type": "CANCELLATION" }));

        assert_eq!(consumable.entitlements(Some("basic")), Vec::<String>::new());
        assert_eq!(grant.entitlements(Some("basic")), ["basic"]);
        assert_eq!(expiration.entitlements(Some("basic")), ["basic"]);
        assert_eq!(refund.entitlements(Some("basic")), ["basic"]);
    }

    #[test]
    fn events_that_are_not_about_entitlements_change_none() {
        for event_type in [
            "TEST",
            "TRANSFER",
            "EXPERIMENT_ENROLLMENT",
            "SUBSCRIBER_ALIAS",
            "SOMETHING_NEW",
        ] {
            let event = event(json!({ "type": event_type, "entitlement_ids": ["pro"] }));

            assert_eq!(event.entitlements(Some("pro")), Vec::<String>::new(), "{event_type}");
        }
    }

    #[test]
    fn a_transfer_names_the_users_it_moved_to() {
        let event = event(json!({
            "type": "TRANSFER",
            "transferred_from": ["old"],
            "transferred_to": ["new", "new-alias"],
        }));

        assert_eq!(event.app_user_ids(), ["new", "new-alias"]);
    }

    #[test]
    fn an_event_without_an_id_gets_one_from_its_content() {
        let first = event(json!({ "type": "RENEWAL", "app_user_id": "1" }));
        let again = event(json!({ "app_user_id": "1", "type": "RENEWAL" }));
        let other = event(json!({ "type": "RENEWAL", "app_user_id": "2" }));

        assert_eq!(first.id, again.id);
        assert_ne!(first.id, other.id);
        assert_eq!(first.id.len(), 64);
    }

    #[test]
    fn refuses_bodies_that_are_not_events() {
        assert_eq!(WebhookEvent::from_body(b"nope"), Err(InvalidPayload::NotJson));
        assert_eq!(WebhookEvent::from_body(b"{}"), Err(InvalidPayload::NoEvent));
        assert_eq!(
            WebhookEvent::from_body(br#"{"event": []}"#),
            Err(InvalidPayload::NoEvent)
        );
        assert_eq!(
            WebhookEvent::from_body(br#"{"event": {"type": " "}}"#),
            Err(InvalidPayload::NoType)
        );
    }

    proptest! {
        #[test]
        fn any_bytes_are_read_or_refused_without_panicking(body in prop::collection::vec(any::<u8>(), 0..256)) {
            let _ = WebhookEvent::from_body(&body);
        }

        #[test]
        fn any_json_event_is_read_or_refused_without_panicking(event in arbitrary_json(3)) {
            let body = json!({ "event": event }).to_string();
            let _ = WebhookEvent::from_body(body.as_bytes());
        }

        #[test]
        fn app_user_ids_are_unique_and_never_blank(
            app_user_id in proptest::option::of("[ a-c]{0,3}"),
            original in proptest::option::of("[ a-c]{0,3}"),
            aliases in prop::collection::vec("[ a-c]{0,3}", 0..5),
        ) {
            let event = event(json!({
                "type": "RENEWAL",
                "app_user_id": app_user_id,
                "original_app_user_id": original,
                "aliases": aliases,
            }));
            let ids = event.app_user_ids();

            for (index, id) in ids.iter().enumerate() {
                prop_assert!(!id.as_str().trim().is_empty());
                prop_assert_eq!(id.as_str().trim(), id.as_str());
                prop_assert!(!ids[..index].contains(id));
            }
        }
    }

    fn arbitrary_json(depth: u32) -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::from),
            any::<i64>().prop_map(Value::from),
            any::<f64>().prop_map(Value::from),
            "[A-Za-z_ ]{0,8}".prop_map(Value::from),
            prop::sample::select(vec!["type", "RENEWAL", "EXPIRATION", "id", "app_user_id"]).prop_map(Value::from),
        ];

        leaf.prop_recursive(depth, 32, 6, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
                prop::collection::btree_map(
                    prop::sample::select(vec![
                        "type",
                        "id",
                        "app_user_id",
                        "aliases",
                        "entitlement_ids",
                        "expiration_at_ms",
                        "event_timestamp_ms",
                        "store",
                        "other",
                    ])
                    .prop_map(str::to_owned),
                    inner,
                    0..6
                )
                .prop_map(|map| Value::Object(map.into_iter().collect())),
            ]
        })
    }

    #[test]
    fn times_may_come_as_fractional_numbers() {
        assert_eq!(millis(Some(&json!(1_601_319_047_000.4_f64))), Some(1_601_319_047_000));
        assert_eq!(millis(Some(&json!(-1_601_319_047_000.6_f64))), Some(-1_601_319_047_001));
        assert_eq!(millis(Some(&json!(9.0e15_f64))), None);
        assert_eq!(millis(Some(&json!(-9.0e15_f64))), None);
        assert_eq!(millis(Some(&json!("1601319047000"))), None);
        assert_eq!(millis(None), None);
    }

    proptest! {
        #[test]
        fn fractional_times_round_to_the_nearest_millisecond(value in -8.9e15_f64..8.9e15) {
            #[allow(clippy::cast_possible_truncation)]
            let expected = value.round() as i64;
            prop_assert_eq!(millis(Some(&json!(value))), Some(expected));
        }

        #[test]
        fn times_too_large_to_be_exact_are_refused(value in 9.0e15_f64..1.0e300, negative: bool) {
            let value = if negative { -value } else { value };
            prop_assert_eq!(millis(Some(&json!(value))), None);
        }
    }
}

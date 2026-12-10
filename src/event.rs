//! Webhook events, read from the JSON RevenueCat sends.

use std::fmt;

use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::ids::AppUserId;
use crate::lengths;
use crate::names::{CancelReason, Environment, PeriodType, Store};
use laravel::time::Timestamp;

/// The type of a webhook event. The types this package acts on each have a variant; every other
/// one (`SUBSCRIBER_ALIAS`, `EXPERIMENT_ENROLLMENT`, `INVOICE_ISSUANCE`, ...) is an
/// [`Other`](Self::Other) holding its name, and is recorded and passed to your listeners but
/// changes no entitlement.
///
/// It compares with its name, so `event.event_type == "RENEWAL"` works.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EventType {
    /// `INITIAL_PURCHASE`
    InitialPurchase,
    /// `RENEWAL`
    Renewal,
    /// `PRODUCT_CHANGE`
    ProductChange,
    /// `CANCELLATION`
    Cancellation,
    /// `UNCANCELLATION`
    Uncancellation,
    /// `NON_RENEWING_PURCHASE`
    NonRenewingPurchase,
    /// `SUBSCRIPTION_PAUSED`
    SubscriptionPaused,
    /// `EXPIRATION`
    Expiration,
    /// `BILLING_ISSUE`
    BillingIssue,
    /// `SUBSCRIPTION_EXTENDED`
    SubscriptionExtended,
    /// `TEMPORARY_ENTITLEMENT_GRANT`
    TemporaryEntitlementGrant,
    /// `REFUND_REVERSED`
    RefundReversed,
    /// `TRANSFER`
    Transfer,
    /// `TEST`
    Test,
    /// Any other type, by its name in upper case.
    Other(String),
}

/// What a type of event says about access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    /// Access until the expiry the event gives. One without an expiry is incomplete.
    Subscription,
    /// Access until the expiry, or for good when there is none.
    OneTime,
    /// As a subscription, unless it is a refund or has no expiry, which end access at once.
    Cancellation,
    /// Access for a day at most.
    Temporary,
    /// Access ends at once.
    Ends,
    /// Not about entitlements.
    Nothing,
}

impl EventType {
    /// The type with this name, in upper case.
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        match name {
            "INITIAL_PURCHASE" => Self::InitialPurchase,
            "RENEWAL" => Self::Renewal,
            "PRODUCT_CHANGE" => Self::ProductChange,
            "CANCELLATION" => Self::Cancellation,
            "UNCANCELLATION" => Self::Uncancellation,
            "NON_RENEWING_PURCHASE" => Self::NonRenewingPurchase,
            "SUBSCRIPTION_PAUSED" => Self::SubscriptionPaused,
            "EXPIRATION" => Self::Expiration,
            "BILLING_ISSUE" => Self::BillingIssue,
            "SUBSCRIPTION_EXTENDED" => Self::SubscriptionExtended,
            "TEMPORARY_ENTITLEMENT_GRANT" => Self::TemporaryEntitlementGrant,
            "REFUND_REVERSED" => Self::RefundReversed,
            "TRANSFER" => Self::Transfer,
            "TEST" => Self::Test,
            other => Self::Other(other.to_owned()),
        }
    }

    /// The type's name, as RevenueCat writes it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::InitialPurchase => "INITIAL_PURCHASE",
            Self::Renewal => "RENEWAL",
            Self::ProductChange => "PRODUCT_CHANGE",
            Self::Cancellation => "CANCELLATION",
            Self::Uncancellation => "UNCANCELLATION",
            Self::NonRenewingPurchase => "NON_RENEWING_PURCHASE",
            Self::SubscriptionPaused => "SUBSCRIPTION_PAUSED",
            Self::Expiration => "EXPIRATION",
            Self::BillingIssue => "BILLING_ISSUE",
            Self::SubscriptionExtended => "SUBSCRIPTION_EXTENDED",
            Self::TemporaryEntitlementGrant => "TEMPORARY_ENTITLEMENT_GRANT",
            Self::RefundReversed => "REFUND_REVERSED",
            Self::Transfer => "TRANSFER",
            Self::Test => "TEST",
            Self::Other(name) => name,
        }
    }

    /// Whether this type of event grants, extends or ends an entitlement.
    #[must_use]
    pub fn changes_entitlements(&self) -> bool {
        self.rule() != Rule::Nothing
    }

    // Every type is listed, so a new variant doesn't compile until it has a rule.
    fn rule(&self) -> Rule {
        match self {
            Self::InitialPurchase
            | Self::Renewal
            | Self::ProductChange
            | Self::Uncancellation
            | Self::SubscriptionPaused
            | Self::BillingIssue
            | Self::SubscriptionExtended => Rule::Subscription,
            Self::NonRenewingPurchase | Self::RefundReversed => Rule::OneTime,
            Self::Cancellation => Rule::Cancellation,
            Self::TemporaryEntitlementGrant => Rule::Temporary,
            Self::Expiration => Rule::Ends,
            Self::Transfer | Self::Test | Self::Other(_) => Rule::Nothing,
        }
    }
}

impl fmt::Display for EventType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for EventType {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl PartialEq<str> for EventType {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for EventType {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// The access one event gives one purchase. Times are milliseconds since the Unix epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    /// Until this moment.
    Until(i64),
    /// With no end.
    Forever,
    /// None from now on. `expired_at` is the expiry the event gave, kept on the row.
    Ended { expired_at: Option<i64> },
}

impl Access {
    pub(crate) fn is_active(self) -> bool {
        !matches!(self, Self::Ended { .. })
    }

    pub(crate) fn expires_at(self) -> Option<i64> {
        match self {
            Self::Until(expires_at) => Some(expires_at),
            Self::Forever => None,
            Self::Ended { expired_at } => expired_at,
        }
    }
}

/// A subscription event that doesn't say when its access ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Incomplete;

/// How long a `TEMPORARY_ENTITLEMENT_GRANT` lasts at most. RevenueCat sends it with no expiry
/// while a store can't confirm a purchase, and the grant lasts at most 24 hours.
pub const TEMPORARY_GRANT_MS: i64 = 86_400_000;

/// Why a webhook body was refused.
#[non_exhaustive]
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
    /// One of the event's values has more characters than its column holds.
    #[error("The webhook event's {field} is longer than {most} characters.")]
    TooLong {
        /// The value's name in the webhook body.
        field: &'static str,
        /// The most characters it may have.
        most: usize,
    },
    /// One of the event's values holds a NUL character, which not every database stores.
    #[error("The webhook event's {field} holds a NUL character.")]
    HasNul {
        /// The value's name in the webhook body.
        field: &'static str,
    },
    /// One of the event's lists has more entries than an event may have.
    #[error("The webhook event's {field} has more than {most} entries.")]
    TooMany {
        /// The list's name in the webhook body.
        field: &'static str,
        /// The most entries it may have.
        most: usize,
    },
}

/// One webhook event. Text fields are trimmed, and blank ones are `None`. Times are milliseconds
/// since the Unix epoch, as RevenueCat sends them.
///
/// Its `Debug` output leaves out [`raw`](Self::raw), whose subscriber attributes can hold email
/// addresses, phone numbers and device ids.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct WebhookEvent {
    /// RevenueCat's event id. An event without one gets a SHA-256 of its JSON instead, so a
    /// repeated delivery still has the same id.
    pub id: String,
    /// The event type.
    pub event_type: EventType,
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
    /// The store the purchase was made in.
    pub store: Option<Store>,
    /// The store environment the purchase was made in.
    pub environment: Option<Environment>,
    /// The kind of billing period the purchase is in.
    pub period_type: Option<PeriodType>,
    /// When the purchase was made.
    pub purchased_at_ms: Option<i64>,
    /// When the purchase stops granting access, if it ever does.
    pub expiration_at_ms: Option<i64>,
    /// When a billing grace period ends, for an event during one.
    pub grace_period_expiration_at_ms: Option<i64>,
    /// Why a `CANCELLATION` happened.
    pub cancel_reason: Option<CancelReason>,
    /// When RevenueCat produced the event.
    pub event_timestamp_ms: Option<i64>,
    /// The body's `api_version`, if it had one.
    pub api_version: Option<String>,
    /// The event object exactly as received. It is left out when the event is serialized, as
    /// its subscriber attributes are.
    #[serde(skip)]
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
        let version = parsed.api_version.as_deref();
        if lengths::first_with_nul([("api_version", version)]).is_some() {
            return Err(InvalidPayload::HasNul { field: "api_version" });
        }
        if let Some((field, most)) = lengths::first_too_long([("api_version", version, lengths::API_VERSION)]) {
            return Err(InvalidPayload::TooLong { field, most });
        }

        Ok(parsed)
    }

    /// Read the `event` object of a webhook body.
    pub fn from_event(event: &Map<String, Value>) -> Result<Self, InvalidPayload> {
        let get = |key: &str| text(event.get(key));
        let strings = |key: &str| list(event.get(key));
        let upper = |key: &str| text(event.get(key)).map(|value| value.to_uppercase());
        let time = |key: &str| millis(event.get(key));

        let event_type = upper("type")
            .map(|name| EventType::from_name(&name))
            .ok_or(InvalidPayload::NoType)?;
        let id = get("id").unwrap_or_else(|| {
            let mut hasher = Sha256::new();
            canonical(&Value::Object(event.clone()), &mut hasher);
            crate::hex(&hasher.finalize())
        });
        let mut entitlement_ids = strings("entitlement_ids");
        if entitlement_ids.is_empty() {
            entitlement_ids.extend(get("entitlement_id"));
        }

        let parsed = Self {
            id,
            event_type,
            app_user_id: get("app_user_id"),
            original_app_user_id: get("original_app_user_id"),
            aliases: strings("aliases"),
            transferred_from: strings("transferred_from"),
            transferred_to: strings("transferred_to"),
            product_id: get("product_id"),
            entitlement_ids,
            store: get("store").map(|name| Store::from_name(&name)),
            environment: get("environment").map(|name| Environment::from_name(&name)),
            period_type: get("period_type").map(|name| PeriodType::from_name(&name)),
            purchased_at_ms: time("purchased_at_ms"),
            expiration_at_ms: time("expiration_at_ms"),
            grace_period_expiration_at_ms: time("grace_period_expiration_at_ms"),
            cancel_reason: get("cancel_reason").map(|name| CancelReason::from_name(&name)),
            event_timestamp_ms: time("event_timestamp_ms"),
            api_version: None,
            raw: Value::Object(event.clone()),
        };
        match parsed.problem() {
            Some(problem) => Err(problem),
            None => Ok(parsed),
        }
    }

    /// Why the event can't be taken, if it can't: a value stored in a column of its own that
    /// holds a NUL character or doesn't fit the column, or a list with too many entries.
    fn problem(&self) -> Option<InvalidPayload> {
        let stored = [
            ("id", Some(self.id.as_str()), lengths::ID),
            ("type", Some(self.event_type.as_str()), lengths::EVENT_TYPE),
            ("app_user_id", self.app_user_id.as_deref(), lengths::ID),
            ("product_id", self.product_id.as_deref(), lengths::ID),
            ("store", self.store.as_ref().map(Store::as_str), lengths::LABEL),
            (
                "environment",
                self.environment.as_ref().map(Environment::as_str),
                lengths::LABEL,
            ),
            (
                "period_type",
                self.period_type.as_ref().map(PeriodType::as_str),
                lengths::LABEL,
            ),
        ];
        let entitlements = self
            .entitlement_ids
            .iter()
            .map(|id| ("entitlement_ids", Some(id.as_str()), lengths::ID));
        let values = || stored.into_iter().chain(entitlements.clone());

        if let Some(field) = lengths::first_with_nul(values().map(|(field, value, _)| (field, value))) {
            return Some(InvalidPayload::HasNul { field });
        }
        if let Some((field, most)) = lengths::first_too_long(values()) {
            return Some(InvalidPayload::TooLong { field, most });
        }

        // Each entitlement is a row to write, and each previous owner a user to look up.
        [
            ("entitlement_ids", &self.entitlement_ids),
            ("transferred_from", &self.transferred_from),
        ]
        .into_iter()
        .find(|(_, list)| list.len() > lengths::ENTRIES)
        .map(|(field, _)| InvalidPayload::TooMany {
            field,
            most: lengths::ENTRIES,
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
        let transfer = if self.event_type == EventType::Transfer {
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
        self.event_type.changes_entitlements()
    }

    /// The expiry, or the end of a later billing grace period where those count.
    fn expiry(&self, grace_periods: bool) -> Option<i64> {
        let grace = self.grace_period_expiration_at_ms.filter(|_| grace_periods);

        self.expiration_at_ms
            .map(|expires| expires.max(grace.unwrap_or(expires)))
    }

    /// The access this event gives its purchase, `None` for an event that isn't about
    /// entitlements. `at` is when the event happened, which a temporary grant counts its day from.
    /// `grace_periods` is whether a billing grace period extends the expiry.
    pub(crate) fn access(&self, at: i64, grace_periods: bool) -> Result<Option<Access>, Incomplete> {
        let expiry = self.expiry(grace_periods);
        let access = match self.event_type.rule() {
            Rule::Nothing => return Ok(None),
            Rule::Ends => Access::Ended { expired_at: expiry },
            Rule::Subscription => Access::Until(expiry.ok_or(Incomplete)?),
            Rule::OneTime => expiry.map_or(Access::Forever, Access::Until),
            Rule::Cancellation => match expiry {
                Some(expiry) if self.cancel_reason != Some(CancelReason::CustomerSupport) => Access::Until(expiry),
                expired_at => Access::Ended { expired_at },
            },
            Rule::Temporary => {
                let limit = at.saturating_add(TEMPORARY_GRANT_MS);
                Access::Until(expiry.map_or(limit, |expiry| expiry.min(limit)))
            }
        };

        Ok(Some(access))
    }

    /// The entitlements an event that gives this access changes: the ones it names, or `default`
    /// for one that names none, unless its access never ends.
    pub(crate) fn entitlements_given(&self, access: Access, default: Option<&str>) -> Vec<String> {
        if self.entitlement_ids.is_empty() {
            return default
                .filter(|_| access != Access::Forever)
                .map(str::to_owned)
                .into_iter()
                .collect();
        }

        self.entitlement_ids.clone()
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
            .field("cancel_reason", &self.cancel_reason)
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

    number
        .as_i64()
        .or_else(|| number.as_f64().map(|value| value.round() as i64))
        // A time no timestamp can hold couldn't be read back from the database.
        .filter(|&millis| Timestamp::from_millisecond(millis).is_ok())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    /// What an event says by itself, at the time it carries, with grace periods counted.
    trait Says {
        fn ends_access(&self) -> bool;
        fn expires_at_ms(&self) -> Option<i64>;
        fn entitlements(&self, default: Option<&str>) -> Vec<String>;
    }

    impl Says for WebhookEvent {
        fn ends_access(&self) -> bool {
            matches!(self.access(0, true), Ok(Some(Access::Ended { .. })))
        }

        fn expires_at_ms(&self) -> Option<i64> {
            match self.access(self.event_timestamp_ms.unwrap_or(0), true) {
                Ok(Some(Access::Until(expires_at))) => Some(expires_at),
                _ => None,
            }
        }

        fn entitlements(&self, default: Option<&str>) -> Vec<String> {
            match self.access(0, true) {
                Ok(Some(access)) => self.entitlements_given(access, default),
                _ => Vec::new(),
            }
        }
    }

    fn event(value: Value) -> WebhookEvent {
        let Value::Object(event) = value else {
            panic!("not an object")
        };
        WebhookEvent::from_event(&event).unwrap()
    }

    #[test]
    fn every_documented_type_is_read_and_written_back_by_name() {
        for name in [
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
            "TRANSFER",
            "TEST",
        ] {
            let event_type = EventType::from_name(name);

            assert!(!matches!(event_type, EventType::Other(_)), "{name}");
            assert_eq!(event_type.as_str(), name);
            assert_eq!(event_type, *name);
            assert_eq!(event_type.to_string(), name);
            assert_eq!(serde_json::to_value(&event_type).unwrap(), json!(name));
        }

        assert_ne!(EventType::Renewal, "EXPIRATION");
        assert_ne!(EventType::Renewal, *"EXPIRATION");
        assert_eq!(EventType::Renewal, *"RENEWAL");

        let other = EventType::from_name("SOMETHING_NEW");
        assert_eq!(other, EventType::Other("SOMETHING_NEW".to_owned()));
        assert_eq!(other.as_str(), "SOMETHING_NEW");
        assert!(!other.changes_entitlements());
        assert!(!EventType::Transfer.changes_entitlements());
        assert!(!EventType::Test.changes_entitlements());
        assert!(EventType::Expiration.changes_entitlements());
        assert_eq!(event(json!({ "type": " renewal " })).event_type, EventType::Renewal);
    }

    #[test]
    fn only_a_one_time_purchase_lasts_forever() {
        let at = 1_700_000_000_000_i64;
        let access = |event_type: &str, expires: Option<i64>| {
            event(json!({ "type": event_type, "expiration_at_ms": expires })).access(at, true)
        };

        assert_eq!(access("NON_RENEWING_PURCHASE", None), Ok(Some(Access::Forever)));
        assert_eq!(access("REFUND_REVERSED", None), Ok(Some(Access::Forever)));
        assert_eq!(access("NON_RENEWING_PURCHASE", Some(at)), Ok(Some(Access::Until(at))));
        for subscription in [
            "INITIAL_PURCHASE",
            "RENEWAL",
            "PRODUCT_CHANGE",
            "UNCANCELLATION",
            "SUBSCRIPTION_PAUSED",
            "BILLING_ISSUE",
            "SUBSCRIPTION_EXTENDED",
        ] {
            assert_eq!(access(subscription, None), Err(Incomplete), "{subscription}");
            assert_eq!(
                access(subscription, Some(at)),
                Ok(Some(Access::Until(at))),
                "{subscription}"
            );
        }
        assert_eq!(access("EXPIRATION", None), Ok(Some(Access::Ended { expired_at: None })));
        assert_eq!(
            access("EXPIRATION", Some(at)),
            Ok(Some(Access::Ended { expired_at: Some(at) }))
        );
        assert_eq!(
            access("CANCELLATION", None),
            Ok(Some(Access::Ended { expired_at: None }))
        );
        assert_eq!(access("CANCELLATION", Some(at)), Ok(Some(Access::Until(at))));
        assert_eq!(access("TEST", None), Ok(None));
        assert_eq!(access("TRANSFER", Some(at)), Ok(None));
        assert_eq!(access("SOMETHING_NEW", Some(at)), Ok(None));
    }

    #[test]
    fn a_cancellation_by_customer_support_ends_access() {
        let refund = event(json!({
            "type": "CANCELLATION",
            "cancel_reason": "customer_support",
            "expiration_at_ms": 1_800_000_000_000_i64,
            "grace_period_expiration_at_ms": 1_900_000_000_000_i64,
        }));
        let unsubscribe = event(json!({
            "type": "CANCELLATION",
            "cancel_reason": "UNSUBSCRIBE",
            "expiration_at_ms": 1_800_000_000_000_i64,
        }));

        assert_eq!(refund.cancel_reason, Some(CancelReason::CustomerSupport));
        assert!(refund.ends_access());
        assert_eq!(
            refund.access(0, true),
            Ok(Some(Access::Ended {
                expired_at: Some(1_900_000_000_000)
            }))
        );
        assert!(!unsubscribe.ends_access());
        assert_eq!(unsubscribe.access(0, true), Ok(Some(Access::Until(1_800_000_000_000))));
    }

    #[test]
    fn times_a_timestamp_cannot_hold_are_refused() {
        assert_eq!(millis(Some(&json!(i64::MAX))), None);
        assert_eq!(millis(Some(&json!(i64::MIN))), None);
        assert_eq!(millis(Some(&json!(8.0e15_f64))), None);
        assert_eq!(millis(Some(&json!(253_402_207_200_000_i64))), Some(253_402_207_200_000));

        let far = event(json!({ "type": "TEMPORARY_ENTITLEMENT_GRANT" }));
        assert_eq!(far.access(i64::MAX, true), Ok(Some(Access::Until(i64::MAX))));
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
    fn a_temporary_grant_counts_its_day_from_the_time_it_is_given_not_the_one_it_carries() {
        let ahead = event(json!({
            "type": "TEMPORARY_ENTITLEMENT_GRANT",
            "event_timestamp_ms": 4_000_000_000_000_i64,
        }));
        assert_eq!(
            ahead.access(1_000, true),
            Ok(Some(Access::Until(1_000 + TEMPORARY_GRANT_MS)))
        );
    }

    #[test]
    fn a_value_with_a_nul_character_is_refused() {
        for field in [
            "id",
            "type",
            "app_user_id",
            "product_id",
            "store",
            "environment",
            "period_type",
        ] {
            let mut body = json!({ "type": "INITIAL_PURCHASE" });
            body[field] = json!("a\u{0}b");
            let Value::Object(body) = body else { unreachable!() };

            assert_eq!(
                WebhookEvent::from_event(&body),
                Err(InvalidPayload::HasNul { field }),
                "{field}"
            );
        }
        let Value::Object(entitlement) = json!({ "type": "RENEWAL", "entitlement_ids": ["pro", "\u{0}"] }) else {
            unreachable!()
        };
        assert_eq!(
            WebhookEvent::from_event(&entitlement),
            Err(InvalidPayload::HasNul {
                field: "entitlement_ids"
            })
        );
        assert_eq!(
            WebhookEvent::from_body(br#"{"api_version": "1.\u0000", "event": {"type": "TEST"}}"#),
            Err(InvalidPayload::HasNul { field: "api_version" })
        );
        // Values that aren't stored in a column of their own are kept as they came.
        assert!(WebhookEvent::from_body(br#"{"event": {"type": "TEST", "aliases": ["a\u0000"]}}"#).is_ok());
    }

    #[test]
    fn a_list_with_more_than_a_hundred_entries_is_refused() {
        let ids = |count: usize| (0..count).map(|n| format!("id-{n}")).collect::<Vec<_>>();
        for field in ["entitlement_ids", "transferred_from"] {
            let mut body = json!({ "type": "TRANSFER" });
            body[field] = json!(ids(100));
            let Value::Object(fits) = body.clone() else {
                unreachable!()
            };
            assert!(WebhookEvent::from_event(&fits).is_ok(), "{field}");

            body[field] = json!(ids(101));
            let Value::Object(too_many) = body else { unreachable!() };
            assert_eq!(
                WebhookEvent::from_event(&too_many),
                Err(InvalidPayload::TooMany { field, most: 100 }),
                "{field}"
            );
        }
        // Repeats count once, and lists that cost one lookup together have no limit.
        let Value::Object(repeated) = json!({
            "type": "TRANSFER",
            "transferred_from": vec!["a"; 500],
            "aliases": ids(500),
            "transferred_to": ids(500),
        }) else {
            unreachable!()
        };
        assert!(WebhookEvent::from_event(&repeated).is_ok());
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
        assert_eq!(
            grant.access(1_000, true),
            Ok(Some(Access::Until(1_000 + TEMPORARY_GRANT_MS)))
        );
    }

    #[test]
    fn a_serialized_event_leaves_out_the_raw_event() {
        let event = event(json!({
            "type": "RENEWAL",
            "product_id": "pro_monthly",
            "subscriber_attributes": { "$email": { "value": "someone@example.com" } },
        }));
        let serialized = serde_json::to_value(&event).unwrap();

        assert_eq!(serialized["event_type"], "RENEWAL");
        assert_eq!(serialized["product_id"], "pro_monthly");
        assert_eq!(serialized.get("raw"), None);
        assert!(!serialized.to_string().contains("someone@example.com"));
    }

    #[test]
    fn debug_output_leaves_out_the_subscriber_attributes() {
        let event = event(json!({
            "type": "RENEWAL",
            "subscriber_attributes": { "$email": { "value": "someone@example.com" } },
        }));
        let output = format!("{event:?}");

        assert!(output.starts_with("WebhookEvent { id: "));
        assert!(output.contains("event_type: Renewal"));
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
    fn a_billing_grace_period_counts_only_when_grace_periods_do() {
        let issue = event(json!({
            "type": "BILLING_ISSUE",
            "expiration_at_ms": 1_601_319_047_000_i64,
            "grace_period_expiration_at_ms": 1_601_933_447_000_i64,
        }));
        let expiration = event(json!({
            "type": "EXPIRATION",
            "expiration_at_ms": 1_601_319_047_000_i64,
            "grace_period_expiration_at_ms": 1_601_933_447_000_i64,
        }));

        assert_eq!(issue.access(0, true), Ok(Some(Access::Until(1_601_933_447_000))));
        assert_eq!(issue.access(0, false), Ok(Some(Access::Until(1_601_319_047_000))));
        assert_eq!(
            expiration.access(0, true),
            Ok(Some(Access::Ended {
                expired_at: Some(1_601_933_447_000)
            }))
        );
        assert_eq!(
            expiration.access(0, false),
            Ok(Some(Access::Ended {
                expired_at: Some(1_601_319_047_000)
            }))
        );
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
        assert_eq!(event.store, Some(Store::AppStore));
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
        let single = event(json!({
            "type": "INITIAL_PURCHASE",
            "entitlement_id": "pro",
            "expiration_at_ms": 1_767_600_000_000_i64,
        }));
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
    fn refuses_values_that_do_not_fit_their_columns() {
        let with = |field: &str, length: usize| {
            let mut event = json!({ "type": "RENEWAL" });
            event[field] = json!("é".repeat(length));
            let Value::Object(event) = event else { unreachable!() };
            WebhookEvent::from_event(&event).map(|_| ())
        };

        for (field, most) in [
            ("id", 255),
            ("type", 64),
            ("app_user_id", 255),
            ("product_id", 255),
            ("store", 32),
            ("environment", 32),
            ("period_type", 32),
        ] {
            assert_eq!(with(field, most), Ok(()), "{field}");
            assert_eq!(
                with(field, most + 1),
                Err(InvalidPayload::TooLong { field, most }),
                "{field}"
            );
        }
        // Kept only inside the stored body, so any length is fine.
        assert_eq!(with("original_app_user_id", 300), Ok(()));
        assert_eq!(with("cancel_reason", 300), Ok(()));

        let entitlements = |length: usize, key: &str| {
            let mut event = json!({ "type": "RENEWAL" });
            event[key] = if key == "entitlement_id" {
                json!("e".repeat(length))
            } else {
                json!(["pro", "e".repeat(length)])
            };
            let Value::Object(event) = event else { unreachable!() };
            WebhookEvent::from_event(&event).map(|_| ())
        };
        let too_long = Err(InvalidPayload::TooLong {
            field: "entitlement_ids",
            most: 255,
        });
        assert_eq!(entitlements(255, "entitlement_ids"), Ok(()));
        assert_eq!(entitlements(256, "entitlement_ids"), too_long);
        assert_eq!(entitlements(256, "entitlement_id"), too_long);

        let version = |length: usize| {
            let body = json!({ "api_version": "1".repeat(length), "event": { "type": "RENEWAL" } }).to_string();
            WebhookEvent::from_body(body.as_bytes()).map(|_| ())
        };
        assert_eq!(version(16), Ok(()));
        assert_eq!(
            version(17),
            Err(InvalidPayload::TooLong {
                field: "api_version",
                most: 16
            })
        );
        assert_eq!(
            InvalidPayload::TooLong {
                field: "store",
                most: 32
            }
            .to_string(),
            "The webhook event's store is longer than 32 characters."
        );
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

    proptest! {
        #[test]
        fn a_list_is_refused_only_past_a_hundred_entries(
            entitlements in 0_usize..160,
            previous_owners in 0_usize..160,
            repeats in 0_usize..40,
        ) {
            let ids = |count: usize| (0..count).map(|n| format!("id-{n}")).collect::<Vec<_>>();
            let mut from = ids(previous_owners);
            from.extend(ids(repeats.min(previous_owners)));
            let Value::Object(body) = json!({
                "type": "TRANSFER",
                "entitlement_ids": ids(entitlements),
                "transferred_from": from,
            }) else {
                unreachable!()
            };

            let expected = if entitlements > 100 {
                Err(InvalidPayload::TooMany { field: "entitlement_ids", most: 100 })
            } else if previous_owners > 100 {
                Err(InvalidPayload::TooMany { field: "transferred_from", most: 100 })
            } else {
                Ok((entitlements, previous_owners))
            };
            let read = WebhookEvent::from_event(&body)
                .map(|event| (event.entitlement_ids.len(), event.transferred_from.len()));
            prop_assert_eq!(read, expected);
        }
    }

    fn type_name() -> impl Strategy<Value = String> {
        prop_oneof![
            4 => prop::sample::select(vec![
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
                "TRANSFER",
                "TEST",
            ])
            .prop_map(str::to_owned),
            1 => "[A-Z_]{1,12}",
        ]
    }

    proptest! {
        #[test]
        fn a_type_keeps_its_name(name in type_name()) {
            let event_type = EventType::from_name(&name);

            prop_assert_eq!(event_type.as_str(), name.as_str());
            prop_assert_eq!(EventType::from_name(event_type.as_str()), event_type);
        }

        #[test]
        fn access_follows_the_type_the_expiry_and_the_reason(
            name in type_name(),
            expires in proptest::option::of(0_i64..4_000_000_000_000),
            grace in proptest::option::of(0_i64..4_000_000_000_000),
            reason in proptest::option::of(prop::sample::select(vec!["UNSUBSCRIBE", "BILLING_ERROR", "CUSTOMER_SUPPORT"])),
            stamped in proptest::option::of(0_i64..4_000_000_000_000),
            at in 0_i64..4_000_000_000_000,
            grace_periods: bool,
        ) {
            let event = event(json!({
                "type": name,
                "expiration_at_ms": expires,
                "grace_period_expiration_at_ms": grace,
                "cancel_reason": reason,
                "event_timestamp_ms": stamped,
            }));
            let access = event.access(at, grace_periods);
            let one_time = matches!(name.as_str(), "NON_RENEWING_PURCHASE" | "REFUND_REVERSED");

            // Access never ends only for a one-time purchase without an expiry.
            prop_assert_eq!(access == Ok(Some(Access::Forever)), one_time && expires.is_none());
            // Only an event about entitlements gives any access, or is missing something.
            prop_assert_eq!(access == Ok(None), !event.changes_entitlements());
            if access == Err(Incomplete) {
                prop_assert!(expires.is_none() && event.changes_entitlements());
            }
            prop_assert_eq!(event.ends_access(), matches!(access, Ok(Some(Access::Ended { .. }))));
            // Whether grace periods count changes when access ends, never whether it does.
            let other = event.access(at, !grace_periods);
            prop_assert_eq!(access.is_err(), other.is_err());
            prop_assert_eq!(
                access.ok().flatten().map(Access::is_active),
                other.ok().flatten().map(Access::is_active)
            );
            if name == "EXPIRATION" || (name == "CANCELLATION" && (reason == Some("CUSTOMER_SUPPORT") || expires.is_none())) {
                prop_assert!(event.ends_access());
            }
            match access {
                Ok(Some(Access::Until(until))) => {
                    // Never past the later of the expiry and the grace period, and a temporary
                    // grant never past a day.
                    let grace = grace.filter(|_| grace_periods);
                    let latest = expires.map(|expires| expires.max(grace.unwrap_or(expires)));
                    if name == "TEMPORARY_ENTITLEMENT_GRANT" {
                        let limit = at + TEMPORARY_GRANT_MS;
                        prop_assert_eq!(until, latest.map_or(limit, |latest| latest.min(limit)));
                    } else {
                        prop_assert_eq!(Some(until), latest);
                    }
                    prop_assert!(Access::Until(until).is_active());
                    prop_assert_eq!(Access::Until(until).expires_at(), Some(until));
                }
                Ok(Some(ended @ Access::Ended { expired_at })) => {
                    prop_assert!(!ended.is_active());
                    prop_assert_eq!(ended.expires_at(), expired_at);
                }
                Ok(Some(Access::Forever)) => {
                    prop_assert!(Access::Forever.is_active());
                    prop_assert_eq!(Access::Forever.expires_at(), None);
                }
                Ok(None) | Err(Incomplete) => {}
            }
        }

        #[test]
        fn every_time_read_is_one_a_timestamp_can_hold(whole: i64, fraction: f64, as_fraction: bool) {
            let value = if as_fraction { json!(fraction) } else { json!(whole) };

            if let Some(read) = millis(Some(&value)) {
                prop_assert!(Timestamp::from_millisecond(read).is_ok());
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
        fn fractional_times_round_to_the_nearest_millisecond(value in -2.0e14_f64..2.0e14) {
            #[allow(clippy::cast_possible_truncation)]
            let expected = value.round() as i64;
            prop_assert_eq!(millis(Some(&json!(value))), Some(expected));
        }

        #[test]
        fn times_no_timestamp_can_hold_are_refused(value in 4.0e14_f64..1.0e300, negative: bool) {
            let value = if negative { -value } else { value };
            prop_assert_eq!(millis(Some(&json!(value))), None);
        }
    }
}

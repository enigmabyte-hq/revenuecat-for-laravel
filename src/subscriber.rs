//! A subscriber as RevenueCat's REST API describes them (`GET /v1/subscribers/{app_user_id}`).

use laravel::time::Timestamp;
use serde_json::{Map, Value};

use crate::event::{list, millis, text};
use crate::ids::AppUserId;
use crate::names::{Environment, PeriodType, Store};

/// A subscriber's entitlements, as RevenueCat reports them right now.
///
/// [`from_response`](Self::from_response) reads one from RevenueCat's answer. To build one by
/// hand, start from `Subscriber::default()` and set its fields.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Subscriber {
    /// The app user id RevenueCat answered for.
    pub app_user_id: Option<String>,
    /// The first app user id this customer had.
    pub original_app_user_id: Option<String>,
    /// Every other app user id RevenueCat knows for this customer.
    pub aliases: Vec<String>,
    /// Each entitlement the customer has or had.
    pub entitlements: Vec<SubscriberEntitlement>,
    /// When RevenueCat produced the answer, in milliseconds since the Unix epoch.
    pub request_date_ms: Option<i64>,
}

/// One entitlement in a [`Subscriber`]. Store, environment and period come from the purchase of
/// the entitlement's product.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubscriberEntitlement {
    /// The entitlement's identifier.
    pub entitlement: String,
    /// The product that grants it.
    pub product_id: Option<String>,
    /// The store it was purchased in.
    pub store: Option<Store>,
    /// The store environment it was purchased in.
    pub environment: Option<Environment>,
    /// The kind of billing period it is in.
    pub period_type: Option<PeriodType>,
    /// When it was purchased, in milliseconds since the Unix epoch.
    pub purchased_at_ms: Option<i64>,
    /// When it expires, if it ever does.
    pub expires_at_ms: Option<i64>,
    /// When its billing grace period ends, during one.
    pub grace_period_expires_at_ms: Option<i64>,
}

impl SubscriberEntitlement {
    /// An entitlement with this identifier that never expires, with nothing else known about
    /// it. Set the public fields you need.
    ///
    /// ```
    /// use revenuecat_for_laravel::{Store, Subscriber, SubscriberEntitlement};
    ///
    /// let mut pro = SubscriberEntitlement::new("pro");
    /// pro.store = Some(Store::AppStore);
    /// pro.expires_at_ms = Some(1_800_000_000_000);
    ///
    /// let mut subscriber = Subscriber::default();
    /// subscriber.entitlements.push(pro);
    ///
    /// assert_eq!(subscriber.entitlements[0].entitlement, "pro");
    /// ```
    pub fn new(entitlement: impl Into<String>) -> Self {
        Self {
            entitlement: entitlement.into(),
            product_id: None,
            store: None,
            environment: None,
            period_type: None,
            purchased_at_ms: None,
            expires_at_ms: None,
            grace_period_expires_at_ms: None,
        }
    }

    /// When it stops granting access, if it ever does: the expiry, or the end of a later billing
    /// grace period where those count.
    #[must_use]
    pub fn expires_at_ms_with(&self, grace_periods: bool) -> Option<i64> {
        let grace = self.grace_period_expires_at_ms.filter(|_| grace_periods);

        self.expires_at_ms.map(|expires| expires.max(grace.unwrap_or(expires)))
    }
}

impl Subscriber {
    /// Read a `GET /v1/subscribers/{app_user_id}` response. Returns `None` when it has no
    /// `subscriber` object.
    #[must_use]
    pub fn from_response(response: &Value) -> Option<Self> {
        let subscriber = response.get("subscriber")?.as_object()?;
        let subscriptions = subscriber.get("subscriptions").and_then(Value::as_object);
        let non_subscriptions = subscriber.get("non_subscriptions").and_then(Value::as_object);

        let entitlements = subscriber
            .get("entitlements")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(identifier, entitlement)| {
                let entitlement = entitlement.as_object()?;
                let identifier = text(Some(&Value::from(identifier.as_str())))?;
                let product = text(entitlement.get("product_identifier"));
                let purchase = product
                    .as_deref()
                    .and_then(|product| purchase(subscriptions, non_subscriptions, product));
                let field = |key: &str| purchase.and_then(|purchase| purchase.get(key));
                let store = text(field("store")).map(|name| Store::from_name(&name));
                // Google Play subscriptions have base plans. Webhooks name the product
                // `subscription:base_plan`, while this API splits the two, so join them to land
                // on the same entitlement row. The App Store also fills in a plan for some
                // products, but its webhooks name the product alone.
                let plan = text(entitlement.get("product_plan_identifier"));
                let product_id = match (product, plan) {
                    (Some(product), Some(plan)) if store == Some(Store::PlayStore) && !product.contains(':') => {
                        Some(format!("{product}:{plan}"))
                    }
                    (product, _) => product,
                };

                Some(SubscriberEntitlement {
                    entitlement: identifier,
                    store,
                    environment: text(field("environment"))
                        .map(|name| Environment::from_name(&name))
                        .or_else(|| {
                            field("is_sandbox").and_then(Value::as_bool).map(|sandbox| {
                                if sandbox {
                                    Environment::Sandbox
                                } else {
                                    Environment::Production
                                }
                            })
                        }),
                    period_type: text(field("period_type")).map(|name| PeriodType::from_name(&name)),
                    purchased_at_ms: date(entitlement.get("purchase_date")),
                    expires_at_ms: date(entitlement.get("expires_date")),
                    grace_period_expires_at_ms: date(entitlement.get("grace_period_expires_date")),
                    product_id,
                })
            })
            .collect();

        Some(Self {
            app_user_id: text(subscriber.get("app_user_id")).or_else(|| text(response.get("app_user_id"))),
            original_app_user_id: text(subscriber.get("original_app_user_id")),
            aliases: list(subscriber.get("aliases")),
            entitlements,
            request_date_ms: millis(response.get("request_date_ms")).or_else(|| date(response.get("request_date"))),
        })
    }

    /// Every app user id this subscriber is known by, each once.
    #[must_use]
    pub fn app_user_ids(&self) -> Vec<AppUserId> {
        let mut ids: Vec<AppUserId> = Vec::new();
        for id in self
            .app_user_id
            .iter()
            .chain(&self.original_app_user_id)
            .chain(&self.aliases)
        {
            if !ids.iter().any(|known| known == id.as_str()) {
                ids.push(AppUserId::new(id.as_str()));
            }
        }

        ids
    }
}

/// The purchase of a product: its subscription, or else its newest one-time purchase.
fn purchase<'a>(
    subscriptions: Option<&'a Map<String, Value>>,
    non_subscriptions: Option<&'a Map<String, Value>>,
    product: &str,
) -> Option<&'a Map<String, Value>> {
    if let Some(subscription) = subscriptions
        .and_then(|all| all.get(product))
        .and_then(Value::as_object)
    {
        return Some(subscription);
    }

    non_subscriptions?
        .get(product)?
        .as_array()?
        .iter()
        .filter_map(Value::as_object)
        .max_by_key(|purchase| date(purchase.get("purchase_date")).unwrap_or(i64::MIN))
}

/// An RFC 3339 date, or a number of milliseconds.
fn date(value: Option<&Value>) -> Option<i64> {
    if let Some(millis) = millis(value) {
        return Some(millis);
    }

    let timestamp: Timestamp = value?.as_str()?.trim().parse().ok()?;

    Some(timestamp.as_millisecond())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_entitlements_with_their_purchases() {
        let subscriber = Subscriber::from_response(&json!({
            "request_date_ms": 1_765_000_000_000_i64,
            "subscriber": {
                "original_app_user_id": "$RCAnonymousID:1",
                "aliases": ["42"],
                "entitlements": {
                    "pro": {
                        "product_identifier": "pro_monthly",
                        "purchase_date": "2026-12-01T00:00:00Z",
                        "expires_date": "2027-01-01T00:00:00Z",
                    },
                    "lifetime": {
                        "product_identifier": "lifetime",
                        "purchase_date": "2026-01-01T00:00:00Z",
                        "expires_date": null,
                    },
                },
                "subscriptions": {
                    "pro_monthly": { "store": "app_store", "is_sandbox": true, "period_type": "normal" },
                },
                "non_subscriptions": {
                    "lifetime": [
                        { "store": "play_store", "purchase_date": "2025-01-01T00:00:00Z", "is_sandbox": true },
                        { "store": "stripe", "purchase_date": "2026-01-01T00:00:00Z", "is_sandbox": false },
                    ],
                },
            },
        }))
        .unwrap();

        assert_eq!(subscriber.request_date_ms, Some(1_765_000_000_000));
        assert_eq!(subscriber.app_user_ids(), ["$RCAnonymousID:1", "42"]);

        let pro = subscriber.entitlements.iter().find(|e| e.entitlement == "pro").unwrap();
        assert_eq!(pro.store.as_ref().map(Store::as_str), Some("APP_STORE"));
        assert_eq!(pro.environment.as_ref().map(Environment::as_str), Some("SANDBOX"));
        assert_eq!(pro.period_type.as_ref().map(PeriodType::as_str), Some("NORMAL"));
        assert_eq!(pro.expires_at_ms, Some(1_798_761_600_000));

        let lifetime = subscriber
            .entitlements
            .iter()
            .find(|e| e.entitlement == "lifetime")
            .unwrap();
        assert_eq!(lifetime.store.as_ref().map(Store::as_str), Some("STRIPE"));
        assert_eq!(
            lifetime.environment.as_ref().map(Environment::as_str),
            Some("PRODUCTION")
        );
        assert_eq!(lifetime.expires_at_ms, None);
    }

    #[test]
    fn a_play_store_base_plan_is_named_as_webhooks_name_it() {
        let subscriber = Subscriber::from_response(&json!({
            "request_date_ms": 1_765_000_000_000_i64,
            "subscriber": {
                "original_app_user_id": "",
                "entitlements": {
                    "pro": {
                        "product_identifier": "pro_sub",
                        "product_plan_identifier": "yearly",
                        "purchase_date": "2026-12-01T00:00:00.250000Z",
                        "expires_date": "2027-12-01T00:00:00.250000Z",
                    },
                },
                "subscriptions": {
                    "pro_sub": { "store": "play_store", "is_sandbox": false, "product_plan_identifier": "yearly" },
                },
            },
        }))
        .unwrap();

        let pro = &subscriber.entitlements[0];
        assert_eq!(pro.product_id.as_deref(), Some("pro_sub:yearly"));
        assert_eq!(pro.store.as_ref().map(Store::as_str), Some("PLAY_STORE"));
        assert_eq!(pro.expires_at_ms, Some(1_827_619_200_250));
        assert_eq!(subscriber.app_user_ids(), Vec::<AppUserId>::new());
    }

    #[test]
    fn an_app_store_plan_is_not_part_of_the_product_name() {
        let subscriber = Subscriber::from_response(&json!({
            "subscriber": {
                "entitlements": {
                    "pro": {
                        "product_identifier": "pro_annual",
                        "product_plan_identifier": "monthly",
                        "expires_date": "2027-12-01T00:00:00Z",
                    },
                },
                "subscriptions": { "pro_annual": { "store": "app_store", "product_plan_identifier": "monthly" } },
            },
        }))
        .unwrap();

        assert_eq!(subscriber.entitlements[0].product_id.as_deref(), Some("pro_annual"));
    }

    #[test]
    fn a_grace_period_keeps_access_past_the_expiry() {
        let subscriber = Subscriber::from_response(&json!({
            "subscriber": {
                "entitlements": {
                    "pro": {
                        "product_identifier": "pro_monthly",
                        "expires_date": "2019-08-14T21:07:40Z",
                        "grace_period_expires_date": "2019-08-30T21:07:40Z",
                    },
                    "lifetime": { "product_identifier": "onetime", "expires_date": null, "grace_period_expires_date": null },
                },
            },
        }))
        .unwrap();

        let find = |name: &str| subscriber.entitlements.iter().find(|e| e.entitlement == name).unwrap();
        assert_eq!(find("pro").expires_at_ms, Some(1_565_816_860_000));
        assert_eq!(find("pro").grace_period_expires_at_ms, Some(1_567_199_260_000));
        assert_eq!(find("pro").expires_at_ms_with(true), Some(1_567_199_260_000));
        assert_eq!(find("pro").expires_at_ms_with(false), Some(1_565_816_860_000));
        assert_eq!(find("lifetime").expires_at_ms, None);
        assert_eq!(find("lifetime").grace_period_expires_at_ms, None);
        assert_eq!(find("lifetime").expires_at_ms_with(true), None);

        let mut earlier = find("pro").clone();
        earlier.grace_period_expires_at_ms = Some(1);
        assert_eq!(earlier.expires_at_ms_with(true), Some(1_565_816_860_000));
        earlier.expires_at_ms = None;
        assert_eq!(earlier.expires_at_ms_with(true), None);
    }

    #[test]
    fn refuses_a_response_without_a_subscriber() {
        assert_eq!(Subscriber::from_response(&json!({ "message": "nope" })), None);
    }
}

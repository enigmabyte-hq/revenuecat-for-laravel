//! RevenueCat's own published samples, read by the package. The fixtures and where each came
//! from are described in `tests/fixtures/README.md`.

use std::collections::BTreeSet;
use std::path::PathBuf;

use revenuecat_for_laravel::{Environment, Store, Subscriber, WebhookEvent};
use serde_json::Value;

const ANON_87C: &str = "$RCAnonymousID:87c6049c58069238dce29853916d624c";
const ANON_806: &str = "$RCAnonymousID:8069238d6049ce87cc529853916d624c";
const ANON_123: &str = "$RCAnonymousID:12345678-1234-1234-1234-123456789123";
const ANON_ABCD: &str = "$RCAnonymousID:12345678-1234-ABCD-1234-123456789123";

fn fixture(path: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path);

    std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

struct Expected {
    file: &'static str,
    event_type: &'static str,
    id: &'static str,
    app_user_ids: &'static [&'static str],
    entitlement_ids: &'static [&'static str],
    expiration_at_ms: Option<i64>,
    event_timestamp_ms: i64,
    store: Option<&'static str>,
    environment: Option<&'static str>,
}

const WEBHOOKS: &[Expected] = &[
    Expected {
        file: "events-format.json",
        event_type: "INITIAL_PURCHASE",
        id: "UniqueIdentifierOfEvent",
        app_user_ids: &["yourCustomerAppUserID", "OriginalAppUserID", "yourCustomerAliasedID"],
        entitlement_ids: &["pro_cat"],
        expiration_at_ms: Some(1_591_726_653_000),
        event_timestamp_ms: 1_591_121_855_319,
        store: Some("APP_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "initial-purchase.json",
        event_type: "INITIAL_PURCHASE",
        id: "12345678-1234-1234-1234-123456789012",
        app_user_ids: &["1234567890", ANON_87C, ANON_806],
        entitlement_ids: &["pro"],
        expiration_at_ms: Some(1_659_331_174_000),
        event_timestamp_ms: 1_658_726_378_679,
        store: Some("APP_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "renewal.json",
        event_type: "RENEWAL",
        id: "12345678-1234-1234-1234-123456789012",
        app_user_ids: &["1234567890", ANON_87C, ANON_806],
        entitlement_ids: &["pro"],
        expiration_at_ms: Some(1_659_359_932_000),
        event_timestamp_ms: 1_658_726_405_017,
        store: Some("APP_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "cancellation.json",
        event_type: "CANCELLATION",
        id: "12345678-ABCD-1234-ABCD-12345678912",
        app_user_ids: &[ANON_123, ANON_ABCD, "user_1234"],
        entitlement_ids: &["pro"],
        expiration_at_ms: Some(1_602_022_566_000),
        event_timestamp_ms: 1_601_337_615_995,
        store: Some("APP_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "uncancellation.json",
        event_type: "UNCANCELLATION",
        id: "12345678-1234-1234-1234-123456789012",
        app_user_ids: &["1234567890", ANON_87C, ANON_806],
        entitlement_ids: &["plus"],
        expiration_at_ms: Some(1_665_235_092_000),
        event_timestamp_ms: 1_663_982_135_337,
        store: Some("APP_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "non-renewing-purchase.json",
        event_type: "NON_RENEWING_PURCHASE",
        id: "12345678-1234-1234-1234-123456789012",
        app_user_ids: &["1234567890", ANON_87C, ANON_806],
        entitlement_ids: &["pro"],
        expiration_at_ms: None,
        event_timestamp_ms: 1_658_726_522_314,
        store: Some("APP_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "subscription-paused.json",
        event_type: "SUBSCRIPTION_PAUSED",
        id: "12345678-1234-1234-1234-123456789012",
        app_user_ids: &["1234567890", ANON_87C, ANON_806],
        entitlement_ids: &["Premium1"],
        expiration_at_ms: Some(1_655_366_648_845),
        event_timestamp_ms: 1_652_796_516_000,
        store: Some("PLAY_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "billing-issue.json",
        event_type: "BILLING_ISSUE",
        id: "12345678-1234-1234-1234-12345678912",
        app_user_ids: &[ANON_123],
        entitlement_ids: &["pro"],
        expiration_at_ms: Some(1_601_319_047_000),
        event_timestamp_ms: 1_601_337_601_013,
        store: Some("APP_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "expiration.json",
        event_type: "EXPIRATION",
        id: "12345678-1234-1234-1234-123456789012",
        app_user_ids: &["1234567890", ANON_806],
        entitlement_ids: &["pro"],
        expiration_at_ms: Some(1_697_451_423_000),
        event_timestamp_ms: 1_697_451_462_232,
        store: Some("APP_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "transfer.json",
        event_type: "TRANSFER",
        id: "CD489E0E-5D52-4E03-966B-A7F17788E432",
        app_user_ids: &["4BEDB450-8EF2-11E9-B475-0800200C9A66"],
        entitlement_ids: &[],
        expiration_at_ms: None,
        event_timestamp_ms: 78_789_789_798_798,
        store: Some("APP_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "refund.json",
        event_type: "CANCELLATION",
        id: "12345678-1234-1234-1234-12345678912",
        app_user_ids: &[ANON_ABCD, ANON_123, "user_1234"],
        entitlement_ids: &["pro"],
        expiration_at_ms: Some(1_601_336_705_000),
        event_timestamp_ms: 1_601_337_615_995,
        store: Some("APP_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "refund-reversed.json",
        event_type: "REFUND_REVERSED",
        id: "12345678-1234-1234-1234-123456789012",
        app_user_ids: &["1234567890", ANON_806],
        entitlement_ids: &["pro"],
        expiration_at_ms: Some(1_697_451_423_000),
        event_timestamp_ms: 1_697_451_462_232,
        store: Some("APP_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "product-change.json",
        event_type: "PRODUCT_CHANGE",
        id: "12345678-1234-1234-1234-12345678912",
        app_user_ids: &[ANON_123],
        entitlement_ids: &["subscription"],
        expiration_at_ms: Some(1_601_311_606_660),
        event_timestamp_ms: 1_601_338_594_769,
        store: Some("PLAY_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "subscription-extended.json",
        event_type: "SUBSCRIPTION_EXTENDED",
        id: "12345678-1234-1234-1234-123456789012",
        app_user_ids: &["1234567890", ANON_806],
        entitlement_ids: &["pro"],
        expiration_at_ms: Some(1_697_451_423_000),
        event_timestamp_ms: 1_697_451_462_232,
        store: Some("APP_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "trial-started.json",
        event_type: "INITIAL_PURCHASE",
        id: "12345678-1234-1234-1234-123456789012",
        app_user_ids: &["1234567890", ANON_87C, ANON_806],
        entitlement_ids: &["pro"],
        expiration_at_ms: Some(1_658_992_117_958),
        event_timestamp_ms: 1_658_726_366_696,
        store: Some("PLAY_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "trial-cancelled.json",
        event_type: "CANCELLATION",
        id: "12345678-1234-1234-1234-123456789012",
        app_user_ids: &["1234567890", ANON_87C, ANON_806],
        entitlement_ids: &["Premium"],
        expiration_at_ms: Some(1_658_984_549_000),
        event_timestamp_ms: 1_658_726_482_659,
        store: Some("APP_STORE"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "invoice-issued.json",
        event_type: "INVOICE_ISSUANCE",
        id: "12345678-1234-1234-1234-123456789012",
        app_user_ids: &["41234567890", ANON_806],
        entitlement_ids: &[],
        expiration_at_ms: None,
        event_timestamp_ms: 1_745_004_447_300,
        store: Some("RC_BILLING"),
        environment: Some("PRODUCTION"),
    },
    Expected {
        file: "temporary-entitlement-grant.json",
        event_type: "TEMPORARY_ENTITLEMENT_GRANT",
        id: "12345678-1234-1234-1234-123456789012",
        app_user_ids: &["41234567890"],
        entitlement_ids: &[],
        expiration_at_ms: None,
        event_timestamp_ms: 1_744_824_815_307,
        store: Some("APP_STORE"),
        environment: None,
    },
    Expected {
        file: "in-app-currency-transaction.json",
        event_type: "VIRTUAL_CURRENCY_TRANSACTION",
        id: "12345678-1234-1234-1234-123456789012",
        app_user_ids: &["1234567890", ANON_806],
        entitlement_ids: &[],
        expiration_at_ms: None,
        event_timestamp_ms: 1_658_726_378_679,
        store: Some("APP_STORE"),
        environment: None,
    },
    Expected {
        file: "experiment-enrollment.json",
        event_type: "EXPERIMENT_ENROLLMENT",
        id: "12345678-1234-1234-1234-123456789012",
        app_user_ids: &[ANON_123],
        entitlement_ids: &[],
        expiration_at_ms: None,
        event_timestamp_ms: 1_658_726_378_679,
        store: None,
        environment: None,
    },
    Expected {
        file: "experiment-exposure.json",
        event_type: "EXPERIMENT_EXPOSURE",
        id: "7B226F10-3C6A-4F24-B3C7-09AD80AF7844",
        app_user_ids: &["test_user"],
        entitlement_ids: &[],
        expiration_at_ms: None,
        event_timestamp_ms: 1_658_726_378_679,
        store: None,
        environment: Some("SANDBOX"),
    },
    Expected {
        file: "purchase-redeemed.json",
        event_type: "PURCHASE_REDEEMED",
        id: "CD489E0E-5D52-4E03-966B-A7F17788E432",
        app_user_ids: &[],
        entitlement_ids: &["premium"],
        expiration_at_ms: None,
        event_timestamp_ms: 78_789_789_798_798,
        store: Some("RC_BILLING"),
        environment: Some("PRODUCTION"),
    },
];

#[test]
fn every_sample_webhook_reads_as_expected() {
    for expected in WEBHOOKS {
        let file = expected.file;
        let event = WebhookEvent::from_body(&fixture(&format!("webhooks/{file}")))
            .unwrap_or_else(|error| panic!("{file}: {error}"));

        assert_eq!(event.event_type, expected.event_type, "{file}");
        assert_eq!(event.id, expected.id, "{file}");
        assert_eq!(event.app_user_ids(), expected.app_user_ids, "{file}");
        assert_eq!(event.entitlement_ids, expected.entitlement_ids, "{file}");
        assert_eq!(event.expiration_at_ms, expected.expiration_at_ms, "{file}");
        assert_eq!(event.event_timestamp_ms, Some(expected.event_timestamp_ms), "{file}");
        assert_eq!(event.store.as_ref().map(Store::as_str), expected.store, "{file}");
        assert_eq!(
            event.environment.as_ref().map(Environment::as_str),
            expected.environment,
            "{file}"
        );
        assert_eq!(event.api_version.as_deref(), Some("1.0"), "{file}");
        assert!(event.is_supported(), "{file}");
    }
}

#[test]
fn every_sample_webhook_is_covered() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/webhooks");
    let on_disk: BTreeSet<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    let covered: BTreeSet<String> = WEBHOOKS.iter().map(|expected| expected.file.to_owned()).collect();

    assert_eq!(on_disk, covered);
}

#[test]
fn the_sample_subscriber_reads_as_expected() {
    let response: Value = serde_json::from_slice(&fixture("rest-v1/get-subscriber.json")).unwrap();
    let subscriber = Subscriber::from_response(&response).unwrap();

    assert_eq!(subscriber.request_date_ms, Some(1_564_162_810_884));
    assert_eq!(subscriber.app_user_ids(), ["XXX-XXXXX-XXXXX-XX"]);
    assert_eq!(subscriber.entitlements.len(), 1);

    let pro_cat = &subscriber.entitlements[0];
    assert_eq!(pro_cat.entitlement, "pro_cat");
    assert_eq!(pro_cat.product_id.as_deref(), Some("onetime"));
    assert_eq!(pro_cat.store.as_ref().map(Store::as_str), Some("APP_STORE"));
    assert_eq!(pro_cat.environment.as_ref().map(Environment::as_str), Some("SANDBOX"));
    assert_eq!(pro_cat.period_type, None);
    assert_eq!(pro_cat.purchased_at_ms, Some(1_554_501_165_000));
    assert_eq!(pro_cat.expires_at_ms, None);
}

#[test]
fn the_sample_subscriber_is_the_spec_example() {
    let spec = spec("openapi-v1-customers.yaml");
    let sample: Value = serde_json::from_slice(&fixture("rest-v1/get-subscriber.json")).unwrap();

    assert_eq!(spec["components"]["examples"]["Subscriber"]["value"], sample);
}

/// The fields `Subscriber::from_response` reads that the v1 schema documents. If one disappears,
/// the parser is reading something RevenueCat no longer promises to send.
const DOCUMENTED: &[&str] = &[
    "request_date",
    "request_date_ms",
    "subscriber.original_app_user_id",
    "subscriber.entitlements.*.product_identifier",
    "subscriber.entitlements.*.product_plan_identifier",
    "subscriber.entitlements.*.purchase_date",
    "subscriber.entitlements.*.expires_date",
    "subscriber.subscriptions.*.store",
    "subscriber.subscriptions.*.is_sandbox",
    "subscriber.subscriptions.*.period_type",
    "subscriber.non_subscriptions.*[].store",
    "subscriber.non_subscriptions.*[].is_sandbox",
    "subscriber.non_subscriptions.*[].purchase_date",
];

/// The fields `Subscriber::from_response` also reads but the v1 schema doesn't document. Each is
/// only a fallback; if RevenueCat starts documenting one, check its meaning and move it above.
const UNDOCUMENTED: &[&str] = &[
    "app_user_id",
    "subscriber.app_user_id",
    "subscriber.aliases",
    "subscriber.subscriptions.*.environment",
    "subscriber.non_subscriptions.*[].environment",
    "subscriber.non_subscriptions.*[].period_type",
];

#[test]
fn the_parser_reads_the_fields_the_schema_names() {
    let spec = spec("openapi-v1-customer-info-model.yaml");
    let mut fields = BTreeSet::new();
    schema_fields(&spec["components"]["schemas"]["Subscriber"], "", &mut fields);

    for field in DOCUMENTED {
        assert!(fields.contains(*field), "the v1 schema no longer documents {field}");
    }
    for field in UNDOCUMENTED {
        assert!(!fields.contains(*field), "the v1 schema now documents {field}");
    }
}

fn spec(file: &str) -> Value {
    let yaml = String::from_utf8(fixture(&format!("rest-v1/{file}"))).unwrap();

    serde_saphyr::from_str(&yaml).unwrap()
}

/// Every property path in an `OpenAPI` schema: `a.b` for a property, `a.*` for a map value and
/// `a[]` for an array item.
fn schema_fields(schema: &Value, path: &str, fields: &mut BTreeSet<String>) {
    for (name, property) in schema["properties"].as_object().into_iter().flatten() {
        let field = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}.{name}")
        };
        schema_fields(property, &field, fields);
        fields.insert(field);
    }
    if schema["additionalProperties"].is_object() {
        schema_fields(&schema["additionalProperties"], &format!("{path}.*"), fields);
    }
    if schema["items"].is_object() {
        schema_fields(&schema["items"], &format!("{path}[]"), fields);
    }
}

#[test]
fn the_fields_of_a_purchase_are_read_from_the_sample() {
    let event = WebhookEvent::from_body(&fixture("webhooks/initial-purchase.json")).unwrap();

    assert_eq!(event.transaction_id(), Some("123456789012345"));
    assert_eq!(event.original_transaction_id(), Some("123456789012345"));
    assert_eq!(event.currency(), Some("USD"));
    assert_eq!(event.country_code(), Some("US"));
    assert_eq!(event.price(), Some(4.99));
    assert_eq!(event.price_in_purchased_currency(), Some(4.99));
    assert_eq!(event.is_family_share(), Some(false));
    assert_eq!(event.presented_offering_id(), None);

    let transfer = WebhookEvent::from_body(&fixture("webhooks/transfer.json")).unwrap();
    assert_eq!(transfer.transaction_id(), None);
    assert_eq!(transfer.price(), None);
    assert_eq!(transfer.is_family_share(), None);
}

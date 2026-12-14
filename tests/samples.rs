//! RevenueCat's own published samples, read by the package. The fixtures and where each came
//! from are described in `tests/fixtures/README.md`.

use std::collections::BTreeSet;
use std::path::PathBuf;

use revenuecat_for_laravel::{Environment, PeriodType, Store, Subscriber, WebhookEvent};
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

/// Answers recorded from RevenueCat's API for one customer: new, after a Test Store purchase and
/// after its first renewal.
#[test]
fn recorded_subscribers_read_as_expected() {
    let read = |file: &str| {
        let response: Value = serde_json::from_slice(&fixture(&format!("recorded/{file}"))).unwrap();
        Subscriber::from_response(&response).unwrap()
    };

    let new = read("new-customer.json");
    assert_eq!(new.request_date_ms, Some(1_797_234_572_173));
    assert_eq!(new.app_user_ids(), ["crate-test-user-1"]);
    assert_eq!(new.entitlements, []);

    for (file, purchased_at_ms, expires_at_ms) in [
        ("test-store-purchase.json", 1_797_234_847_000, 1_797_235_147_000),
        ("test-store-renewal.json", 1_797_235_147_000, 1_797_235_447_000),
    ] {
        let subscriber = read(file);
        assert_eq!(subscriber.app_user_ids(), ["crate-test-user-1"], "{file}");
        assert_eq!(subscriber.entitlements.len(), 1, "{file}");

        let pro = &subscriber.entitlements[0];
        assert_eq!(pro.entitlement, "pro", "{file}");
        assert_eq!(pro.product_id.as_deref(), Some("pro_monthly"), "{file}");
        assert_eq!(pro.store, Some(Store::TestStore), "{file}");
        assert_eq!(pro.environment, Some(Environment::Sandbox), "{file}");
        assert_eq!(
            pro.period_type.as_ref().map(PeriodType::as_str),
            Some("NORMAL"),
            "{file}"
        );
        assert_eq!(pro.purchased_at_ms, Some(purchased_at_ms), "{file}");
        assert_eq!(pro.expires_at_ms, Some(expires_at_ms), "{file}");
        assert_eq!(pro.grace_period_expires_at_ms, None, "{file}");
    }
}

/// The recorded answers give store and environment through documented fields, and carry none of
/// the fields the parser reads only as a fallback.
#[test]
fn recorded_subscribers_use_documented_fields() {
    for file in [
        "new-customer.json",
        "test-store-purchase.json",
        "test-store-renewal.json",
    ] {
        let response: Value = serde_json::from_slice(&fixture(&format!("recorded/{file}"))).unwrap();
        let mut fields = BTreeSet::new();
        value_fields(&response, "", &mut fields);

        for field in UNDOCUMENTED {
            assert!(!fields.contains(*field), "{file} has {field}");
        }
        if file != "new-customer.json" {
            for field in [
                "subscriber.subscriptions.*.store",
                "subscriber.subscriptions.*.is_sandbox",
            ] {
                assert!(fields.contains(field), "{file} lacks {field}");
            }
        }
    }
}

/// Every property path in a JSON value, written as `schema_fields` writes them.
fn value_fields(value: &Value, path: &str, fields: &mut BTreeSet<String>) {
    let join = |name: &str| {
        if path.is_empty() {
            name.to_owned()
        } else {
            format!("{path}.{name}")
        }
    };
    match value {
        Value::Object(object) => {
            for (name, value) in object {
                // Entitlements, subscriptions and purchases are maps keyed by identifier.
                let keyed = ["entitlements", "subscriptions", "non_subscriptions", "other_purchases"]
                    .iter()
                    .any(|map| path.ends_with(map));
                let field = if keyed { join("*") } else { join(name) };
                fields.insert(field.clone());
                value_fields(value, &field, fields);
            }
        }
        Value::Array(items) => {
            for item in items {
                value_fields(item, &format!("{path}[]"), fields);
            }
        }
        _ => {}
    }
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

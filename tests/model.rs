//! Model-based and property-based tests through the real database.
//!
//! Every test here runs on whichever database `DATABASE_URL` names, and CI runs the file once per
//! supported database, so a difference between them shows up as a disagreement with the model.

mod common;

use laravel::db;
use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::{Config, TestRunner};
use revenuecat_for_laravel::RevenueCat;

/// How many random cases each test plays. Raise it with `REVENUECAT_TEST_CASES` for a longer run.
fn cases() -> u32 {
    std::env::var("REVENUECAT_TEST_CASES")
        .ok()
        .and_then(|cases| cases.parse().ok())
        .unwrap_or(100)
}

/// Random deliveries (repeated, out of order, for unknown customers, of every kind) and refreshes
/// leave the service and the reference model in agreement at every step.
#[laravel::test]
async fn the_service_agrees_with_the_model() {
    let app = common::create();
    let mut runner = TestRunner::new(Config::default());
    let inputs = common::steps();

    app.scope(async || {
        let service = app.resolve::<RevenueCat>().await;

        for case in 0..cases() {
            let (facts, steps) = inputs.new_tree(&mut runner).unwrap().current();
            db::table("revenuecat_events").delete().await.unwrap();
            db::table("revenuecat_entitlements").delete().await.unwrap();

            if let Err(disagreement) = common::play(&service, &facts, &steps).await {
                panic!("case {case}: {disagreement}\nfacts: {facts:#?}\nsteps: {steps:#?}");
            }
        }
    })
    .await;
}

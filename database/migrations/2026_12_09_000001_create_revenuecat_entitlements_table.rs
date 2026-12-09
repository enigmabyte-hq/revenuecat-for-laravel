use laravel::db::Transaction;

/// One row per entitlement a purchase grants. A purchase is known by its original transaction id,
/// and `entitlement_key` is a SHA-256 of that id and the entitlement, so renewals, cancellations
/// and a later refresh from RevenueCat all update the same row. `user_id` is your application's
/// user id as text, so any kind of key fits. `last_event_at` is when RevenueCat produced the newest
/// information applied to the row, and older information is never applied over it. Times are
/// milliseconds since the Unix epoch.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("revenuecat_entitlements", |table| {
            table.id();
            table.string("entitlement_key").length(64).unique();
            table.string("user_id").length(255);
            table.string("entitlement").length(255);
            table.string("purchase").length(255);
            table.string("app_user_id").length(255).nullable();
            table.string("product_id").length(255).nullable();
            table.string("store").length(32).nullable();
            table.string("environment").length(32).nullable();
            table.string("period_type").length(32).nullable();
            table.big_integer("purchased_at").nullable();
            table.big_integer("expires_at").nullable();
            table.boolean("active");
            table.string("last_event_type").length(64);
            table.string("last_event_id").length(255).nullable();
            table.big_integer("last_event_at");

            table.index(["user_id", "entitlement"]);
        })
        .await
}

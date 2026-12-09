use laravel::db::Transaction;

/// One row per webhook event RevenueCat delivered. `event_key` is a SHA-256 of RevenueCat's event
/// id, which is what deliveries are matched by, so a collation that ignores case can't merge two
/// events. `processed_at` stays empty until the event has been applied, so a delivery that failed
/// part way, whose user wasn't found yet, or whose format this release doesn't understand, can be
/// applied by a later delivery or `revenuecat:replay`. `payload` is the whole webhook body. Times are milliseconds
/// since the Unix epoch, as RevenueCat sends them.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("revenuecat_events", |table| {
            table.id();
            table.string("event_key").length(64).unique();
            table.string("event_id").length(255);
            table.string("type").length(64);
            table.string("app_user_id").length(255).nullable();
            table.string("environment").length(32).nullable();
            table.string("api_version").length(16).nullable();
            table.long_text("payload");
            table.big_integer("received_at");
            table.big_integer("processed_at").nullable();

            table.index("received_at");
            table.index("processed_at");
        })
        .await
}

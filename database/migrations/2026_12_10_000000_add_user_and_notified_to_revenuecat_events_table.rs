use laravel::db::Transaction;

/// `user_id` is your application's user the event was applied for, or was recorded for when it
/// couldn't be applied, so a user's events can be found again. `notified_at` is when the event's listeners finished, and stays empty while they
/// haven't, so `revenuecat:replay` can notify them. Events applied before these columns existed
/// count as notified when they were applied. Times are milliseconds since the Unix epoch.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("revenuecat_events", |table| {
            table.string("user_id").length(255).nullable();
            table.big_integer("notified_at").nullable();

            table.index("user_id");
        })
        .await?;

    tx.query("UPDATE revenuecat_events SET notified_at = processed_at WHERE processed_at IS NOT NULL")
        .statement()
        .await?;

    Ok(())
}

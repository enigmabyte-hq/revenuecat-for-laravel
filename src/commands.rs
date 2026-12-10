//! The package's console commands. The provider registers them; they are public so the
//! application can run one from its own code.

use laravel::console::{Console, command};
use laravel::container::Inject;

use crate::ids::UserId;
use crate::revenuecat::RevenueCat;

/// Refresh a user's entitlements from RevenueCat's REST API.
#[command("revenuecat:refresh")]
pub async fn refresh(
    console: &mut Console,
    revenuecat: Inject<RevenueCat>,
    /// Your user id.
    user: String,
) -> laravel::Result<()> {
    let entitlements = revenuecat.refresh(&UserId::new(user.as_str())).await?;
    let active = entitlements
        .iter()
        .filter(|entitlement| revenuecat.grants_access(entitlement))
        .count();

    console.info(format!(
        "Refreshed {} entitlements for user {user}, {active} active.",
        entitlements.len()
    ));

    Ok(())
}

/// Apply recorded webhook events that haven't been applied yet: after an upgrade that
/// understands a new webhook format, or once customers who weren't users have signed up.
#[command("revenuecat:replay")]
pub async fn replay(console: &mut Console, revenuecat: Inject<RevenueCat>) -> laravel::Result<()> {
    let replayed = revenuecat.replay().await?;

    console.info(format!(
        "Applied {} events. Notified listeners of {} events applied earlier, {} still to notify. Still unapplied: {} for unknown customers, {} from other environments, {} in an unsupported format, {} without an expiry, {} unreadable.",
        replayed.processed,
        replayed.notified,
        replayed.unnotified,
        replayed.ignored,
        replayed.other_environment,
        replayed.unsupported,
        replayed.incomplete,
        replayed.unreadable
    ));

    Ok(())
}

/// Delete recorded webhook events applied more than `--days` days ago, and those left unapplied
/// for more than `--unapplied-days` days, which `revenuecat:replay` can't apply afterwards.
#[command("revenuecat:prune")]
pub async fn prune(
    console: &mut Console,
    revenuecat: Inject<RevenueCat>,
    /// Keep events applied within this many days.
    #[arg(long, default_value_t = 90)]
    days: u32,
    /// Keep events left unapplied for up to this many days.
    #[arg(long, default_value_t = 90)]
    unapplied_days: u32,
    /// Keep every event that hasn't been applied, however old.
    #[arg(long)]
    keep_unapplied: bool,
) -> laravel::Result<()> {
    let deleted = revenuecat.prune(days).await?;
    console.info(format!(
        "Deleted {deleted} webhook events applied more than {days} days ago."
    ));

    if !keep_unapplied {
        let deleted = revenuecat.prune_unapplied(unapplied_days).await?;
        console.info(format!(
            "Deleted {deleted} webhook events left unapplied for more than {unapplied_days} days."
        ));
    }

    Ok(())
}

//! The route handler the provider serves, for mounting on a route of your own.

use laravel::container::Inject;
use laravel::prelude::*;

use crate::revenuecat::RevenueCat;

/// `POST` from RevenueCat: checks the `Authorization` header, then records and applies the event.
/// Answers `{"status": "..."}` with 401, 400 or 200, as [`Handled::status`](crate::Handled::status)
/// says.
pub async fn webhook(revenuecat: Inject<RevenueCat>, request: Request) -> laravel::Result<Response> {
    let body = request.content().cloned().unwrap_or_default();
    let handled = revenuecat
        .handle_webhook(request.header("authorization"), &body)
        .await?;
    let status = StatusCode::from_u16(handled.status()).unwrap_or(StatusCode::OK);

    Ok((status, Json(serde_json::json!({ "status": handled.as_str() }))).into_response())
}

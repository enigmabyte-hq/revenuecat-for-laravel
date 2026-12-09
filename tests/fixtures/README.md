# Fixtures from RevenueCat's documentation

Every file here is copied unchanged from RevenueCat's public documentation, fetched on
2026-12-09. Nothing was taken from a real RevenueCat account or API call. `tests/samples.rs`
checks that the package reads each one as expected.

Each JSON file is the text of one fenced code block, as served by the Markdown version of the
page (the page URL with `.md` added), with a final newline. Indentation differs from file to
file because RevenueCat publishes them that way.

## Webhooks (`webhooks/`)

Source: <https://www.revenuecat.com/docs/integrations/webhooks/sample-events>, one file per
sample, named after the sample's heading:

| File | Heading | Event `type` |
| --- | --- | --- |
| `initial-purchase.json` | Initial Purchase | `INITIAL_PURCHASE` |
| `renewal.json` | Renewal | `RENEWAL` |
| `cancellation.json` | Cancellation | `CANCELLATION` |
| `uncancellation.json` | Uncancellation | `UNCANCELLATION` |
| `non-renewing-purchase.json` | Non Renewing Purchase | `NON_RENEWING_PURCHASE` |
| `subscription-paused.json` | Subscription Paused | `SUBSCRIPTION_PAUSED` |
| `billing-issue.json` | Billing Issue | `BILLING_ISSUE` |
| `expiration.json` | Expiration | `EXPIRATION` |
| `transfer.json` | Transfer | `TRANSFER` |
| `refund.json` | Refund | `CANCELLATION` |
| `refund-reversed.json` | Refund Reversed | `REFUND_REVERSED` |
| `product-change.json` | Product Change | `PRODUCT_CHANGE` |
| `subscription-extended.json` | Subscription Extended | `SUBSCRIPTION_EXTENDED` |
| `trial-started.json` | Trial Started | `INITIAL_PURCHASE` |
| `trial-cancelled.json` | Trial Cancelled | `CANCELLATION` |
| `invoice-issued.json` | Invoice Issued | `INVOICE_ISSUANCE` |
| `temporary-entitlement-grant.json` | Temporary Entitlement Grant | `TEMPORARY_ENTITLEMENT_GRANT` |
| `in-app-currency-transaction.json` | In-App Currency Transaction | `VIRTUAL_CURRENCY_TRANSACTION` |
| `experiment-enrollment.json` | Experiment Enrollment | `EXPERIMENT_ENROLLMENT` |
| `experiment-exposure.json` | Experiment Exposure | `EXPERIMENT_EXPOSURE` |
| `purchase-redeemed.json` | Purchase Redeemed | `PURCHASE_REDEEMED` |

`events-format.json` is the example under "Events format" on
<https://www.revenuecat.com/docs/integrations/webhooks/event-types-and-fields>.

## REST API v1 (`rest-v1/`)

- `get-subscriber.json`: the 200 response sample of "Get or Create Customer"
  (`GET /subscribers/{app_user_id}`) on <https://www.revenuecat.com/docs/api-v1/customers>. It is
  the same value as the `Subscriber` example in `openapi-v1-customers.yaml`.
- `openapi-v1-customers.yaml`: the OpenAPI spec of that page, from
  <https://www.revenuecat.com/docs/redocusaurus/openapi-v1-customers.yaml>.
- `openapi-v1-customer-info-model.yaml`: the full schema of a customer, from
  <https://www.revenuecat.com/docs/redocusaurus/openapi-v1-customer-info-model.yaml>.

## Updating

Fetch the pages again, replace the files unchanged, update the date above, and run
`cargo test --test samples`. A failure means RevenueCat changed a sample or the schema: check
the parser against the change before you change the expected values.

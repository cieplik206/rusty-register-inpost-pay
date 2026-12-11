# rusty-register-inpost-pay

InPost Pay (Basket App, Widget 2.0) for [Rusty Register](https://github.com/cieplik206/rusty-register)
stores. A customer binds the shop cart to the InPost mobile app, changes it there or in the shop,
and pays in the app. The shop stays the source of every price, VAT amount, discount, delivery
price and total, and creates the order in its own sales flow.

The plugin is **off by default**. With `INPOST_PAY_ENABLED` unset, it renders no widget and
answers every Merchant API call with `404`, and the shop's own checkout works as before.

- [`rusty-register`](https://crates.io/crates/rusty-register) 0.1 as the store core.
- Rust 1.100 or later; PostgreSQL.
- Its own provider, routes, config keys, tables, assets and events. It does not depend on any
  other plugin and does not change core enums or templates.

## Install

### 1. Add the package

```toml
[dependencies]
rusty-register = "0.1"
rusty-register-inpost-pay = "0.1"
```

Use the core version this plugin's `Cargo.toml` requires.

### 2. Register the provider after the core's

```rust
// src/app.rs
Application::configure()
    .with_providers(|providers| {
        providers.add(rusty_register::RustyRegisterServiceProvider);
        providers.add(rusty_register_inpost_pay::InPostPayServiceProvider);
    })
```

The core's checkout futures nest deeply. Add `#![recursion_limit = "256"]` to the crate that
registers the provider. Keep the core's install advice: `[profile.dev] debug = "line-tables-only"`
with `[profile.dev.package."*"] debug = false`, and a large `RUST_MIN_STACK` (the core's README
explains both).

### 3. Migrate

The provider adds its migrations to the application's. `laravel migrate` (or `bagisto:install`
on a new shop) creates `inpost_pay_baskets`, `inpost_pay_attempts` and `inpost_pay_events`.

### 4. Configure

Set the variables below in `.env`. [`.env.inpost-pay.example`](.env.inpost-pay.example) holds a
complete example with fictional values. The plugin turns itself on only when it is enabled **and**
has the OAuth client, the widget client id, the terms URL and version (or CMS document resolver), and at least one delivery
method.

Give InPost the Merchant API base URL `https://<your-shop><INPOST_PAY_MERCHANT_API_PREFIX>`
(by default `https://<your-shop>/inpost-pay`).

`scripts/install-test.sh` runs all of these steps in a temporary directory and then buys a
product (see [Tests](#tests)).

## Configuration

| Variable | Default | Meaning |
| --- | --- | --- |
| `INPOST_PAY_ENABLED` | `false` | Turns the integration on. |
| `INPOST_PAY_SANDBOX` | `true` | Use InPost's sandbox hosts; set `false` for production. |
| `INPOST_PAY_CLIENT_ID`, `INPOST_PAY_CLIENT_SECRET` | | OAuth client (`client_credentials`) for the shop's calls to InPost. |
| `INPOST_PAY_MERCHANT_CLIENT_ID` | | The widget's `merchantClientId`. |
| `INPOST_PAY_MERCHANT_EXTERNAL_ID` | | The merchant id InPost signs callbacks for. When set, keys of any other merchant are refused. |
| `INPOST_PAY_POS_ID` | | Returned as `pos_id` on orders. |
| `INPOST_PAY_API_URL`, `INPOST_PAY_TOKEN_URL`, `INPOST_PAY_WIDGET_SCRIPT_URL`, `INPOST_PAY_WIDGET_API_URL` | sandbox or production hosts | Overrides, for a proxy or a local fake. |
| `INPOST_PAY_MERCHANT_API_PREFIX` | `/inpost-pay` | Where the Merchant API is mounted. |
| `INPOST_PAY_APM_SHIPPING_METHOD` | | The shop's shipping method code (`carrier_method`, e.g. `free_free`) quoted for parcel lockers. |
| `INPOST_PAY_COURIER_SHIPPING_METHOD` | | The shop's shipping method code quoted for courier delivery. |
| `INPOST_PAY_DELIVERY_DAYS` | `2` | Days from now the basket promises delivery in. |
| `INPOST_PAY_TERMS_URL`, `INPOST_PAY_TERMS_VERSION` | | The shop terms, required at their current version for every order. |
| `INPOST_PAY_TERMS_LABEL`, `INPOST_PAY_TERMS_DESCRIPTION` | Polish defaults | How the app shows the terms. |

### Delivery

Carriers and delivery policy stay in the shop. The plugin quotes the shipping methods you map
above, with the shop's own rates and shipping tax, for the cart as it is. A method that is not
available for the cart, such as free shipping below its threshold, is not offered. An order is
refused if its delivery type was not offered, if a parcel-locker order has no point, or if a
courier order has no address. The pickup point is kept with the basket and passed on in
`InPostPayOrderPlaced`.

### Versioned checkout documents

A host that manages its terms in the core CMS can set `InPostPay.document_url` in
`with_config`. It takes the document role, published version ID and locale and returns
the public URL of that exact version. Assign a required `terms` role to the channel
and publish the page in the app's language. Other required CMS roles are shown alongside
the terms. Set `INPOST_PAY_DOCUMENT_LOCALE` when the app presents documents in a
different language from the channel default.

The basket displays the published links and version IDs. The placement callback must
include each displayed ID and explicit acceptance. Publishing a newer version requires
reviewing it before placement. A completed order retains the accepted content and a
repeat callback returns its original receipt.

### Further consents

The terms are always `REQUIRED_ALWAYS`. Other documents come from the host:

```rust
use rusty_register_inpost_pay::{Consent, InPostPay, Requirement};

app::configure().with_config(|config, _| {
    config.section_mut::<InPostPay>().consents.push(Consent {
        consent_id: "privacy".into(),
        consent_link: "https://shop.example/privacy".into(),
        label_link: "Polityka prywatności".into(),
        consent_description: "Akceptuję politykę prywatności.".into(),
        consent_version: "3".into(),
        requirement_type: Requirement::RequiredOnce,
    });
})
```

Required consents must be accepted at their current version, or the order is refused before it
is created. Answers to every consent, optional ones such as a newsletter included, reach the
host in `InPostPayOrderPlaced`.

### Events for the host

- `InPostPayOrderPlaced { order_id, basket_id, delivery_type, delivery_point, consents }`: an
  order was created from the app. Use it for the pickup point, newsletter sign-ups or analytics.
- `InPostPayOrderPaid { order_id, payment_id }`: the payment was authorized and booked.

## How it works

### Shop side

- **Widget.** On the cart page (PLN carts only) the plugin renders `<inpost-izi-button>` and
  InPost's widget script, through the core's theme render events.
- **Binding key.** `POST /inpost-pay/key` issues the binding key for the browser's cart. It runs
  in the shop's `web` group with the shop's own cart session and CSRF protection.
- **Payment method.** The provider registers `inpost_pay` in the core's payment method registry
  (`rusty_register::payment::gateways`) with the title "InPost Pay". The cart's payment and the
  order carry that code and title. The gateway is never available at the shop's checkout: a
  purchase starts from the widget, and InPost's `POST /v1/izi/order` places the order.
- **Return to the shop.** `GET /inpost-pay/finish` sends the browser that bound the basket to the
  shop's success page for its order, or back to the cart while there is no order yet. Another
  browser never reaches someone else's order.

### Merchant API (`{prefix}/v1/izi/...`)

Every call is signed, needs no session, and is throttled.

| Route | Handler |
| --- | --- |
| `GET basket/{id}` | the basket as the shop prices it now |
| `POST basket/{id}/confirmation` | the customer confirmed (`SUCCESS`) or declined the binding |
| `POST basket/{id}/event` | quantity (`PRODUCTS_QUANTITY`) or promo code (`PROMO_CODES`) changed in the app; deduplicated by `event_id` |
| `DELETE basket/{id}/binding` | InPost unbound the basket |
| `POST order` | place the order (see below) |
| `GET order/{id}` | the stored order receipt |
| `POST order/{id}/event` | payment and order status (see below) |

Shop-side changes reach InPost after commit. A cart change on a bound basket queues `SyncBasket`,
which sends `PUT /v2/izi/basket/{id}` only if the basket InPost last saw has changed. An emptied
cart, or an order through the shop's own checkout, queues `UnbindBasket`
(`DELETE /v1/izi/basket/{id}/binding`).

### Authenticity

Outbound calls use an OAuth `client_credentials` token, cached until shortly before it expires.

Inbound calls are verified separately, per InPost's signature contract:

- The message is `base64(base64(sha256(body)),merchant_external_id,x-public-key-ver,x-signature-timestamp)`,
  computed over the body exactly as received.
- The signature is SHA256withRSA, checked with the public key of `x-public-key-ver`, fetched from
  `/v1/izi/signing-keys/public/{version}`.
- `x-public-key-hash` must match the key. If it doesn't match the cached key, or the signature
  fails, the key is fetched again once, so a rotated key is picked up.
- The key's `merchant_external_id` must be this merchant's.
- `x-signature-timestamp` must be within 240 seconds of now, either way.

Anything else gets `401 INVALID_SIGNATURE` and changes nothing.

### Placing an order

1. The request must be in PLN with a prepaid payment type, the configured delivery types and
   every required consent. Otherwise it gets `422`.
2. Under row locks on the basket and the cart, the plugin refuses a basket that isn't bound
   (`409 BASKET_NOT_BOUND`), a cart the shop already ordered, and a cart that is no longer
   active.
3. The shop prices the cart again with the customer's address and the chosen delivery. A gross
   total other than the one the app showed gets `409 AMOUNT_CHANGED`. Missing stock gets
   `409 OUT_OF_STOCK`, and an exhausted coupon gets `409 PROMO_CODE_EXHAUSTED`.
4. The order is created through the core's `order_creation::create` with payment method
   `inpost_pay`, in status `pending_payment`, and the cart is deactivated.
5. The receipt is stored with the basket. A repeated call, concurrent or after a restart, returns
   the stored receipt and creates nothing.

Every attempt is recorded in `inpost_pay_attempts` (placed or refused, with the reason and the
amount in minor units). Logs carry basket, attempt and order ids only.

A listener on the core's `OrderSaving` locks the basket row. So the shop's own checkout and an
InPost placement of the same cart can never both create an order. A shop checkout that reaches
order creation for a cart InPost already ordered gets `409` with
`{"message": "This cart was already ordered through InPost Pay."}`.

### Payment

Order creation and payment are separate steps. Only prepaid payment types are offered (card,
card token, Google Pay, Apple Pay, BLIK, pay-by-link). Cash on delivery is not offered, because
its settlement isn't supported.

- **`payment_status: AUTHORIZED`** with a `payment_id`:
  - the shop invoices the order;
  - it records one transaction (`transaction_id = payment_id`, the order's grand total);
  - it moves the order to `processing`;
  - it links the `payment_id` to the basket (unique in the database).
  
  A repeated event or `payment_id` changes nothing. Another `payment_id` for a paid order, or a
  `payment_id` already used by another order, gets `409 PAYMENT_CONFLICT`.
- **`order_status: ORDER_REJECTED`** cancels an unpaid order through the core. A paid order gets
  `409 ORDER_PAID`.
- **Authorization after cancellation.** No invoice or transaction is created. The `payment_id` is
  kept and the order gets a comment that the payment needs a refund.

Events are deduplicated by `event_id`. An `event_id` reused for another order gets
`409 EVENT_CONFLICT`.

## Operator sandbox

To try the sandbox:

1. Set `INPOST_PAY_ENABLED=true` and `INPOST_PAY_SANDBOX=true`.
2. Set the sandbox OAuth client, widget client id and merchant id that InPost issued.
3. Register `https://<public-shop-url>/inpost-pay` with InPost as the Merchant API.
4. Bind a cart from the cart page with the sandbox app.

The sandbox never charges real cards or accounts.

The automated tests don't use the sandbox. They fake InPost at the HTTP client in the test
process, and the install test does the same.

## Tests

```bash
TEST_DATABASE_URL=postgres://postgres@127.0.0.1:5432/inpost_pay_testing cargo test --locked
```

- **Unit tests** cover money, signature and contract code.
- **Integration tests** (`tests/integration`) run the plugin through its provider, the core
  and PostgreSQL. Each test gets an isolated database copy, and the operator is faked at the
  HTTP client.

The install test installs the plugin into a fresh shop outside the repository:

```bash
scripts/install-test.sh                    # the plugin from this checkout
PLUGIN_SOURCE=git PLUGIN_REV=<commit> scripts/install-test.sh   # from git, as a shop installs it
```

It copies `host/` to a temporary directory. That shop has the core and only this plugin.
The script then:

1. publishes the core's views;
2. runs `bagisto:install`, which also migrates the plugin's tables;
3. runs the shop's tests:
   - a purchase through InPost Pay;
   - a purchase with InPost Pay off;
   - racing calls on a committed database.

It needs `psql` and a PostgreSQL user that may create databases (`POSTGRES_URL`).

CI (`.github/workflows/ci.yml`) runs `cargo fmt --check`,
`cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`,
`cargo package --list` and the install test.

## Limitations

- **PLN only.** Baskets in other currencies aren't offered.
- **One promo code per basket.**
- **Simple quantities.** Products are sent with integer quantities; configurable products use the
  child's SKU.
- **Payment title in admin pages and e-mails.** The order stores `method = inpost_pay` and
  `method_title = InPost Pay`, and the RMA and sales reports show that title. The admin order,
  refund and customer views, the orders grid and the order e-mails of the core read the
  title from `sales.payment_methods.inpost_pay.title` only, so they show it empty unless the
  host sets that config value. Resolving registered gateways there is a core change.
- **Shop checkout that loses the race answers 500.** See [the core case](#core-case-shop-checkout-500).
  Nothing is ordered twice.

### Core case: shop checkout 500

This is core behaviour, independent of the plugin. The one-page checkout's
`POST /api/checkout/onepage/orders` answers `500 {"message": "Please specify a payment method."}`
when the cart's saved payment method is no longer available. `validate_order` fails with
`laravel::Error::msg`, and `store_order` maps every such failure to 500.

Reproduce it without the plugin:

1. Add a product to the cart, save the address, `flatrate_flatrate` and `cashondelivery`.
2. Set `sales.payment_methods.cashondelivery.active` to `0`.
3. `POST /api/checkout/onepage/orders`.

The result is `500 {"message":"Please specify a payment method."}`, with no order.

With the plugin, the same answer reaches a shopper whose checkout started before InPost ordered
the cart. In rounds `head_start=0` and `800` of `host/tests/install/race.rs`, the shop read the
cart while active, then read the payment InPost had just saved. The non-gateway path of
`store_order` does not lock and re-read the cart, as `place_order_for_gateway` does. The fix
belongs in core: lock and re-read the cart there, and answer an unavailable payment or an
inactive cart with the cart redirect rather than a 500.

## License

MIT. See [LICENSE](LICENSE).

InPost and InPost Pay are trademarks of InPost S.A. This project is not affiliated with or
endorsed by InPost. It ships no InPost logos or brand assets; the widget and its artwork are
loaded from InPost's own servers at runtime.

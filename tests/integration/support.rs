//! Shared by this crate's suite and the install host's (`host/tests`).
//!
//! The test host: the core with only this plugin, a PLN store with 23% VAT and two carriers, the
//! operator faked at the HTTP client, and InPost's signature made with fixture keys.

#![allow(dead_code, reason = "each suite uses part of it")]

use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use laravel::http::Method;
use laravel::http::client::{self, HttpFake};
use laravel::model::{create, update};
use laravel::numeric::Decimal;
use laravel::testing::prelude::*;
use laravel::testing::{TestRequest, TestResponse};
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use rusty_register::events::ProductUpdated;
use rusty_register::models::attribute::Attribute;
use rusty_register::models::core::{Channel, CoreConfig, Currency};
use rusty_register::models::product::{Product, ProductAttributeValue, ProductInventory};
use rusty_register::models::sales::Order;
use rusty_register::tax::repositories::{create_tax_category, create_tax_rate, sync_tax_rates};
use rusty_register_inpost_pay::models::Basket;
use serde_json::Value;

pub const MERCHANT: &str = "merchant-test";
pub const OTHER_MERCHANT: &str = "merchant-other";
pub const PREFIX: &str = "/inpost-pay";
pub const TERMS_VERSION: &str = "2026-01";
pub const COURIER_RATE: &str = "15.99";

const MERCHANT_KEY: &[u8] = include_bytes!("../fixtures/merchant-key.pk8");
const OTHER_KEY: &[u8] = include_bytes!("../fixtures/other-key.pk8");
const MERCHANT_PUBLIC: &str = include_str!("../fixtures/merchant-public.b64");
const OTHER_PUBLIC: &str = include_str!("../fixtures/other-public.b64");

/// Key versions the fake operator serves: `1` is this merchant's, `2` another merchant's.
pub const VERSION: &str = "1";
pub const OTHER_VERSION: &str = "2";

/// InPost Pay on, pointed at hosts only the fake operator answers.
pub const INPOST_PAY_ENV: [(&str, &str); 14] = [
    ("APP_CURRENCY", "PLN"),
    ("INPOST_PAY_ENABLED", "true"),
    ("INPOST_PAY_CLIENT_ID", "client-test"),
    ("INPOST_PAY_CLIENT_SECRET", "secret-test"),
    ("INPOST_PAY_MERCHANT_CLIENT_ID", "widget-client-test"),
    ("INPOST_PAY_MERCHANT_EXTERNAL_ID", MERCHANT),
    ("INPOST_PAY_API_URL", "https://operator.test"),
    ("INPOST_PAY_TOKEN_URL", "https://login.operator.test/token"),
    ("INPOST_PAY_APM_SHIPPING_METHOD", "free_free"),
    ("INPOST_PAY_COURIER_SHIPPING_METHOD", "flatrate_flatrate"),
    ("INPOST_PAY_TERMS_URL", "https://shop.test/terms"),
    ("INPOST_PAY_TERMS_VERSION", TERMS_VERSION),
    ("INPOST_PAY_SANDBOX", "true"),
    ("INPOST_PAY_POS_ID", "pos-test"),
];

/// The test host (`crate::host`, with this plugin registered) with InPost Pay on and the store
/// set up for every test.
pub fn configure() -> ApplicationBuilder {
    crate::host().with_envs(INPOST_PAY_ENV).seed(store)
}

pub fn app() -> Application {
    configure().create()
}

/// The same host with the integration left at its default: off.
pub fn disabled_app() -> Application {
    configure().with_env("INPOST_PAY_ENABLED", "false").create()
}

/// PLN as the channel's currency, VAT 23% for Poland on products and shipping, prices entered
/// gross, a 15.99 courier rate per order and free delivery.
pub async fn store() -> laravel::Result<()> {
    let pln = match Currency::query().filter(Currency::code.eq("PLN")).first().await? {
        Some(pln) => pln,
        None => {
            create!(Currency {
                code: "PLN",
                name: "Złoty",
                symbol: Some(String::from("zł")),
                decimal: 2u32,
            })
            .await?
        }
    };
    let mut channel = Channel::query()
        .order_by(Channel::id)
        .first()
        .await?
        .expect("the seeded channel");
    update!(channel {
        base_currency_id: pln.id
    })
    .await?;
    let (channel_id, currency_id) = (i64::from(channel.id), i64::from(pln.id));
    laravel::db::query!(
        "INSERT INTO channel_currencies (channel_id, currency_id) SELECT {channel_id}, {currency_id} \
         WHERE NOT EXISTS (SELECT 1 FROM channel_currencies \
         WHERE channel_id = {channel_id} AND currency_id = {currency_id})"
    )
    .insert()
    .await?;

    let rate = create_tax_rate(&json!({
        "identifier": "PL-VAT-23", "is_zip": 0, "state": "", "country": "PL", "tax_rate": 23,
    }))
    .await?;
    let category = create_tax_category(&json!({
        "code": "vat-23", "name": "VAT 23%", "description": "VAT 23%",
    }))
    .await?;
    sync_tax_rates(&category, &json!([rate.id])).await?;

    for (code, value) in [
        ("sales.taxes.calculation.product_prices", String::from("including_tax")),
        ("sales.taxes.calculation.shipping_prices", String::from("including_tax")),
        ("sales.taxes.calculation.based_on", String::from("shipping_address")),
        ("sales.taxes.categories.product", category.id.to_string()),
        ("sales.taxes.categories.shipping", category.id.to_string()),
        ("sales.carriers.flatrate.active", String::from("1")),
        ("sales.carriers.flatrate.type", String::from("per_order")),
        ("sales.carriers.flatrate.default_rate", String::from(COURIER_RATE)),
        ("sales.carriers.free.active", String::from("1")),
        ("customer.address.requirements.state", String::from("0")),
    ] {
        set_config(code, &value).await?;
    }

    Ok(())
}

/// A store setting, as the admin's configuration saves it.
pub async fn set_config(code: &str, value: &str) -> laravel::Result<()> {
    let channel = Channel::query()
        .order_by(Channel::id)
        .first()
        .await?
        .expect("the seeded channel");
    CoreConfig::query().filter(CoreConfig::code.eq(code)).delete().await?;
    create!(CoreConfig {
        code: code,
        value: value,
        channel_code: Some(channel.code.clone()),
        locale_code: Some(String::from("en")),
    })
    .await?;
    rusty_register::support::core::refresh().await?;

    Ok(())
}

/// A simple product the shop sells at a gross price with stock, indexed like a saved product.
pub async fn product(price: &str, stock: i32) -> laravel::Result<Product> {
    let channel = Channel::query()
        .order_by(Channel::id)
        .first()
        .await?
        .expect("the seeded channel");
    let product = Product::factory().simple().create().await?;
    let sku = product.sku.clone();
    let slug = format!("product-{}", product.id);
    let values: [(&str, Value); 9] = [
        ("sku", json!({ "text_value": sku })),
        (
            "name",
            json!({ "text_value": format!("Product {}", product.id), "locale": "en" }),
        ),
        ("url_key", json!({ "text_value": slug, "locale": "en" })),
        ("status", json!({ "boolean_value": true, "channel": channel.code })),
        ("visible_individually", json!({ "boolean_value": true })),
        ("guest_checkout", json!({ "boolean_value": true })),
        (
            "manage_stock",
            json!({ "boolean_value": true, "channel": channel.code }),
        ),
        ("price", json!({ "float_value": price })),
        ("weight", json!({ "text_value": "1" })),
    ];

    for (code, columns) in values {
        let attribute = Attribute::query()
            .filter(Attribute::code.eq(code))
            .first()
            .await?
            .expect(code);
        let scoped = |flag: bool, key: &str| columns[key].as_str().filter(|_| flag).map(str::to_owned);
        let unique_id = [
            scoped(attribute.value_per_channel, "channel"),
            scoped(attribute.value_per_locale, "locale"),
            Some(product.id.to_string()),
            Some(attribute.id.to_string()),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("|");

        create!(ProductAttributeValue {
            product_id: product.id,
            attribute_id: attribute.id,
            locale: columns["locale"].as_str().map(str::to_owned),
            channel: columns["channel"].as_str().map(str::to_owned),
            text_value: columns["text_value"].as_str().map(str::to_owned),
            boolean_value: columns["boolean_value"].as_bool(),
            float_value: columns["float_value"]
                .as_str()
                .map(|price| price.parse::<Decimal>().expect("a price")),
            unique_id: Some(unique_id),
        })
        .await?;
    }

    product.channels().sync([channel.id]).await?;
    create!(ProductInventory {
        product_id: product.id,
        inventory_source_id: 1u32,
        qty: stock,
    })
    .await?;
    ProductUpdated {
        product: product.clone(),
    }
    .dispatch()
    .await?;

    Ok(product)
}

/// Sets a product's gross price, as an admin edit does.
pub async fn reprice(product: &Product, price: &str) -> laravel::Result<()> {
    let attribute = Attribute::query()
        .filter(Attribute::code.eq("price"))
        .first()
        .await?
        .expect("price");
    update!(ProductAttributeValue::query()
        .filter(ProductAttributeValue::product_id.eq(product.id))
        .filter(ProductAttributeValue::attribute_id.eq(attribute.id)) {
        float_value: Some(price.parse::<Decimal>().expect("a price")),
    })
    .await?;
    ProductUpdated {
        product: product.clone(),
    }
    .dispatch()
    .await
}

pub async fn restock(product: &Product, stock: i32) -> laravel::Result<()> {
    update!(ProductInventory::query().filter(ProductInventory::product_id.eq(product.id)) {
        qty: stock,
    })
    .await?;
    ProductUpdated {
        product: product.clone(),
    }
    .dispatch()
    .await
}

/// A guest's browser with the product in its cart, through the shop's own cart API.
pub async fn shopper(app: &Application, product: &Product, quantity: u32) -> TestResponse {
    let response = app
        .post("/api/checkout/cart")
        .json(json!({ "product_id": product.id, "quantity": quantity }))
        .await;
    response.assert_ok();
    response
}

/// The browser binds its cart to InPost Pay through the widget's key route.
pub async fn bind(app: &Application, browser: &TestResponse) -> (TestResponse, Basket) {
    let response = app
        .post("/inpost-pay/key")
        .with_cookies_from(browser)
        .json(json!({}))
        .await;
    response.assert_ok();
    let cart_id = browser.json()["data"]["id"].as_u64().expect("the cart") as u32;
    let basket = Basket::query()
        .filter(Basket::cart_id.eq(cart_id))
        .first()
        .await
        .unwrap()
        .expect("a basket");

    (response, basket)
}

/// InPost's side of the calls: what each request carried, and the answers it gave.
#[derive(Clone, Default)]
pub struct Operator {
    pub baskets: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Operator {
    /// The last basket InPost was sent for this id.
    pub fn basket(&self, id: &str) -> Option<Value> {
        self.baskets
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(basket, _)| basket == id)
            .map(|(_, body)| body.clone())
    }

    pub fn updates(&self, id: &str) -> usize {
        self.baskets
            .lock()
            .unwrap()
            .iter()
            .filter(|(basket, _)| basket == id)
            .count()
    }
}

/// The operator's API as the plugin talks to it, faked at the HTTP client.
pub fn operator() -> (HttpFake, Operator) {
    let operator = Operator::default();
    let seen = operator.clone();

    let fake = client::fake()
        .with(
            "login.operator.test/token",
            json!({ "access_token": "token-test", "expires_in": 300 }),
        )
        .with(
            "operator.test/v1/izi/signing-keys/public/*",
            |request: &client::Request| {
                let version = request.url().rsplit('/').next().unwrap_or_default().to_owned();
                match version.as_str() {
                    VERSION => client::response().json(signing_key(MERCHANT, MERCHANT_PUBLIC, VERSION)),
                    OTHER_VERSION => client::response().json(signing_key(OTHER_MERCHANT, OTHER_PUBLIC, OTHER_VERSION)),
                    _ => client::response().status(404),
                }
            },
        )
        .with("operator.test/v2/izi/basket/*/binding", |request: &client::Request| {
            let id = basket_of(request.url());
            client::response().json(json!({ "basket_binding_api_key": format!("binding-{id}") }))
        })
        .with("operator.test/v1/izi/basket/*/binding", 200u16)
        .with("operator.test/v2/izi/basket/*", move |request: &client::Request| {
            let body = request.json::<Value>().unwrap_or(Value::Null);
            seen.baskets.lock().unwrap().push((basket_of(request.url()), body));
            client::response().json(json!({}))
        })
        .prevent_stray_requests();

    (fake, operator)
}

fn basket_of(url: &str) -> String {
    let path = url.split("/basket/").nth(1).unwrap_or_default();
    path.split('/').next().unwrap_or_default().to_owned()
}

fn signing_key(merchant: &str, public: &str, version: &str) -> Value {
    json!({
        "merchant_external_id": merchant,
        "public_key": { "public_key_base64": public.trim(), "version": version },
    })
}

/// Who signs a Merchant API call, and when.
#[derive(Clone, Copy)]
pub struct Signer {
    pub key: &'static [u8],
    pub public: &'static str,
    pub merchant: &'static str,
    pub version: &'static str,
    pub age_seconds: i64,
}

impl Signer {
    pub const INPOST: Self = Self {
        key: MERCHANT_KEY,
        public: MERCHANT_PUBLIC,
        merchant: MERCHANT,
        version: VERSION,
        age_seconds: 0,
    };

    /// InPost signing for another merchant, with that merchant's own valid key.
    pub const OTHER_MERCHANT: Self = Self {
        key: OTHER_KEY,
        public: OTHER_PUBLIC,
        merchant: OTHER_MERCHANT,
        version: OTHER_VERSION,
        age_seconds: 0,
    };

    /// Someone with another key claiming to be InPost for this merchant.
    pub const FORGER: Self = Self {
        key: OTHER_KEY,
        ..Self::INPOST
    };

    pub fn signed_ago(self, age_seconds: i64) -> Self {
        Self { age_seconds, ..self }
    }

    pub fn headers(&self, body: &str) -> [(&'static str, String); 4] {
        let signed_at = laravel::now().timestamp() - self.age_seconds.seconds();
        let timestamp = signed_at.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        let message =
            rusty_register_inpost_pay::signature::message(body.as_bytes(), self.merchant, self.version, &timestamp);
        let key = RsaKeyPair::from_pkcs8(self.key).expect("a PKCS#8 RSA key");
        let mut signature = vec![0; key.public().modulus_len()];
        key.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            message.as_bytes(),
            &mut signature,
        )
        .expect("signed");
        let hash = hex::encode(ring::digest::digest(
            &ring::digest::SHA256,
            self.public.trim().as_bytes(),
        ));

        [
            ("x-signature", STANDARD.encode(signature)),
            ("x-signature-timestamp", timestamp),
            ("x-public-key-ver", self.version.to_owned()),
            ("x-public-key-hash", hash),
        ]
    }

    /// A Merchant API call InPost makes, signed over the exact body.
    pub fn call(&self, app: &Application, method: Method, path: &str, body: Option<&Value>) -> TestRequest {
        let body = body.map(Value::to_string).unwrap_or_default();
        let mut request = app
            .request(method, format!("{PREFIX}{path}"))
            .header("accept", "application/json");
        for (name, value) in self.headers(&body) {
            request = request.header(name, value);
        }
        if body.is_empty() {
            request
        } else {
            request.header("content-type", "application/json").body(body)
        }
    }
}

pub async fn get(app: &Application, path: &str) -> TestResponse {
    Signer::INPOST.call(app, Method::GET, path, None).await
}

pub async fn post(app: &Application, path: &str, body: Value) -> TestResponse {
    Signer::INPOST.call(app, Method::POST, path, Some(&body)).await
}

/// The order InPost places for a basket, at the gross amount the customer sees in the app.
pub fn order_request(basket: &Basket, amount: f64, delivery: &str) -> Value {
    let delivery = match delivery {
        "APM" => {
            json!({ "delivery_type": "APM", "delivery_point": "WAW01M", "mail": "jan@example.test", "phone_number": phone() })
        }
        _ => json!({
            "delivery_type": "COURIER",
            "mail": "jan@example.test",
            "phone_number": phone(),
            "delivery_address": address("Jan Kowalski"),
        }),
    };

    json!({
        "order_details": {
            "basket_id": basket.id.to_string(),
            "currency": "PLN",
            "payment_type": "CARD",
            "basket_price": { "gross": amount },
        },
        "account_info": {
            "name": "Jan",
            "surname": "Kowalski",
            "mail": "jan@example.test",
            "phone_number": phone(),
            "client_address": address("Jan Kowalski"),
        },
        "delivery": delivery,
        "consents": [{ "consent_id": "terms", "consent_version": TERMS_VERSION, "is_accepted": true }],
    })
}

fn phone() -> Value {
    json!({ "country_prefix": "+48", "phone": "600100200" })
}

fn address(name: &str) -> Value {
    json!({
        "name": name,
        "country_code": "PL",
        "address": "Prosta 1",
        "city": "Warszawa",
        "postal_code": "00-001",
    })
}

/// Every order the shop holds for a cart.
pub async fn orders_of(basket: &Basket) -> Vec<Order> {
    Order::query()
        .filter(Order::cart_id.eq(Some(basket.cart_id as i32)))
        .get()
        .await
        .unwrap()
}

pub async fn fresh(basket: &Basket) -> Basket {
    Basket::find(basket.id).await.unwrap().expect("the basket")
}

/// A gross amount of the API as cents.
pub fn cents(amount: &Value) -> i64 {
    (amount.as_f64().expect("an amount") * 100.0).round() as i64
}

/// The shop's own one-page checkout up to the order: address, courier, cash on delivery.
/// Answers the first step the shop refuses.
pub async fn prepare_checkout(app: &Application, browser: &TestResponse) -> Option<TestResponse> {
    let address = json!({
        "first_name": "Anna", "last_name": "Nowak", "email": "anna@example.test",
        "address": ["Prosta 2"], "city": "Warszawa", "country": "PL", "state": "",
        "postcode": "00-002", "phone": "600200300", "use_for_shipping": true,
    });
    let steps = [
        ("/api/checkout/onepage/addresses", json!({ "billing": address })),
        (
            "/api/checkout/onepage/shipping-methods",
            json!({ "shipping_method": "flatrate_flatrate" }),
        ),
        (
            "/api/checkout/onepage/payment-methods",
            json!({ "payment": { "method": "cashondelivery" } }),
        ),
    ];
    for (path, body) in steps {
        let response = app.post(path).with_cookies_from(browser).json(body).await;
        if !response.status().is_success() {
            return Some(response);
        }
    }

    None
}

pub async fn place_shop_order(app: &Application, browser: &TestResponse) -> TestResponse {
    app.post("/api/checkout/onepage/orders")
        .with_cookies_from(browser)
        .json(json!({}))
        .await
}

/// The shop's own one-page checkout for the browser's cart, to the first step it refuses.
pub async fn regular_checkout(app: &Application, browser: &TestResponse) -> TestResponse {
    match prepare_checkout(app, browser).await {
        Some(refused) => refused,
        None => place_shop_order(app, browser).await,
    }
}

/// The customer confirms the binding in the app.
pub async fn confirm(app: &Application, basket: &Basket) -> TestResponse {
    let response = post(
        app,
        &format!("/v1/izi/basket/{}/confirmation", basket.id),
        json!({ "status": "SUCCESS" }),
    )
    .await;
    response.assert_ok();
    response
}

/// A placed InPost Pay order for a basket, as InPost calls it in.
pub async fn place(app: &Application, order: &Value) -> TestResponse {
    post(app, "/v1/izi/order", order.clone()).await
}

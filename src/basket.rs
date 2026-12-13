//! The basket as InPost shows it: the shop's own cart prices, VAT, discounts and delivery,
//! computed by the core cart for a Polish address before InPost knows the customer's.

use std::collections::HashMap;

use laravel::db;
use laravel::numeric::Decimal;
use laravel::time::ToSpan;
use rusty_register::checkout::cart::{Cart, CartSession};
use rusty_register::models::checkout::{Cart as CartModel, CartItem};
use rusty_register::models::customer::Customer;
use rusty_register::models::product::ProductImage;
use rusty_register::product::media_variants;
use rusty_register::shipping;
use rusty_register::support::{core, storage};
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::{DeliveryType, InPostPay};
use crate::money::{Price, cents};

/// The only currency InPost Pay settles.
pub const CURRENCY: &str = "PLN";

/// What the shop asks for a cart: its products and, per delivery type, the total InPost must
/// charge for an order delivered that way.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Quote {
    pub products: Vec<Value>,
    pub base_price: Price,
    pub final_price: Price,
    pub deliveries: Vec<Delivery>,
    pub coupon_code: Option<String>,
    pub notice: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Delivery {
    pub delivery_type: DeliveryType,
    pub price: Price,
    /// The order total with this delivery, in grosze.
    pub grand_total: i64,
}

/// Why a cart cannot be shown or ordered through InPost Pay.
#[derive(Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// The cart is gone, inactive or not in PLN.
    Cart,
    /// None of the configured shipping methods serves the cart.
    Delivery,
}

impl Quote {
    pub fn delivery(&self, delivery_type: DeliveryType) -> Option<&Delivery> {
        self.deliveries
            .iter()
            .find(|delivery| delivery.delivery_type == delivery_type)
    }

    /// The `GET /v1/izi/basket/{id}` body.
    pub fn details(&self, config: &InPostPay) -> Value {
        let delivery_date = delivery_date(config.delivery_days);
        let delivery: Vec<Value> = self
            .deliveries
            .iter()
            .map(|delivery| {
                json!({
                    "delivery_type": delivery.delivery_type,
                    "delivery_date": delivery_date,
                    "delivery_price": delivery.price,
                })
            })
            .collect();

        let mut summary = json!({
            "basket_base_price": self.base_price,
            "basket_final_price": self.final_price,
            "currency": CURRENCY,
            // InPost offers the payments configured in its gateway; it adds cash on delivery
            // only for a delivery marked COD, which this basket never sends.
            "payment_type": [],
        });
        if let Some(notice) = &self.notice {
            summary["basket_notice"] = json!({ "type": "ERROR", "description": notice });
        }

        json!({
            "summary": summary,
            "delivery": delivery,
            "promo_codes": self.coupon_code.iter().map(|code| json!({
                "name": code,
                "promo_code_value": code,
                "regulation_type": "NOT_APPLICABLE",
            })).collect::<Vec<_>>(),
            "products": self.products,
            "consents": config.all_consents(),
        })
    }

    /// The body of a basket emptied in the app.
    pub fn empty_details(config: &InPostPay) -> Value {
        Quote {
            products: Vec::new(),
            base_price: Price::default(),
            final_price: Price::default(),
            deliveries: Vec::new(),
            coupon_code: None,
            notice: None,
        }
        .details(config)
    }
}

fn delivery_date(days: i64) -> String {
    let now = laravel::now().timestamp();
    let date = now.checked_add((days.max(0) * 24).hours()).unwrap_or(now);

    date.strftime("%Y-%m-%dT%H:%M:%S.000Z").to_string()
}

/// The core cart facade for a stored cart, outside any visitor's session.
pub async fn facade(cart: &CartModel) -> laravel::Result<Cart> {
    let customer = match cart.customer_id {
        Some(id) => Customer::find(id).await?,
        None => None,
    };
    let facade = Cart::new(CartSession::default(), customer);
    facade.set_cart(cart.clone()).await?;

    Ok(facade)
}

pub fn is_quotable(cart: &CartModel) -> bool {
    cart.is_active == Some(true) && cart.cart_currency_code.as_deref() == Some(CURRENCY)
}

/// Prices the cart as an InPost order would be placed, inside a transaction that is rolled
/// back: the shopper's cart, its addresses and shipping are left as they were, and the events
/// the core dispatches meanwhile are discarded with it.
pub async fn quote(cart: &CartModel, config: &InPostPay) -> laravel::Result<Result<Quote, Unavailable>> {
    if !is_quotable(cart) {
        return Ok(Err(Unavailable::Cart));
    }

    rolled_back(async || price(cart, config).await).await
}

/// Runs `work` in a transaction (a savepoint inside another) that never commits.
async fn rolled_back<T>(work: impl AsyncFnOnce() -> laravel::Result<T>) -> laravel::Result<T> {
    let mut outcome = None;
    let result: laravel::Result<()> = db::transaction(async |_| {
        outcome = Some(work().await?);

        Err(laravel::Error::msg("quote rolled back"))
    })
    .await;

    match (outcome, result) {
        (Some(outcome), _) => Ok(outcome),
        (None, Err(error)) => Err(error),
        (None, Ok(())) => unreachable!("the quote transaction never commits"),
    }
}

async fn price(cart: &CartModel, config: &InPostPay) -> laravel::Result<Result<Quote, Unavailable>> {
    let facade = facade(cart).await?;
    with_polish_address(&facade, cart).await?;
    facade.collect_totals().await?;

    let Some(priced) = facade.get_cart().await? else {
        return Ok(Err(Unavailable::Cart));
    };
    let rows = priced.all_items().get().await?;
    let images = first_images(&rows).await?;
    let (items, children): (Vec<_>, Vec<_>) = rows.into_iter().partition(|row| row.parent_id.is_none());
    let mut products = Vec::with_capacity(items.len());
    for item in &items {
        let child = children.iter().find(|row| row.parent_id == Some(item.id));
        let image = child
            .and_then(|row| images.get(&row.product_id))
            .or_else(|| images.get(&item.product_id));
        let mut line = product(item, child);
        if let Some(image) = image {
            match image_url(image).await {
                Ok(url) => line["product_image"] = Value::String(url),
                Err(_) => tracing::warn!(image_id = image.id, "InPost Pay product image unavailable"),
            }
        }
        products.push(line);
    }

    let base_price = Price::of(
        &items.iter().map(|item| item.total_incl_tax.clone()).sum::<Decimal>(),
        &items.iter().map(|item| item.total.clone()).sum::<Decimal>(),
    );
    let final_price = final_price(&items);
    let notice = facade
        .has_error()
        .await?
        .then(|| "Część produktów nie jest dostępna w wybranej ilości.".to_owned());

    let mut deliveries = Vec::new();
    for (delivery_type, method) in config.deliveries() {
        shipping::collect_rates(&facade).await?;
        if !facade.save_shipping_method(method).await? {
            continue;
        }
        facade.collect_totals().await?;
        let Some(shipped) = facade.get_cart().await? else {
            continue;
        };

        let grand_total = cents(&shipped.grand_total.clone().unwrap_or_default());
        // The delivery is what the order adds to the basket, so InPost's sum is the shop's total.
        let gross = grand_total - final_price.gross;
        let shipping_gross = cents(&shipped.shipping_amount_incl_tax);
        let shipping_net = cents(&shipped.shipping_amount);
        let net = if shipping_gross == 0 {
            gross
        } else {
            (gross as i128 * shipping_net as i128 / shipping_gross as i128) as i64
        };

        deliveries.push(Delivery {
            delivery_type,
            price: Price { net, gross },
            grand_total,
        });
    }

    if deliveries.is_empty() {
        return Ok(Err(Unavailable::Delivery));
    }

    Ok(Ok(Quote {
        products,
        base_price,
        final_price,
        deliveries,
        coupon_code: priced.coupon_code.clone().filter(|code| !code.is_empty()),
        notice,
    }))
}

/// The basket after discounts, without delivery.
fn final_price(items: &[CartItem]) -> Price {
    let zero = Decimal::from(0);
    let gross: Decimal = items
        .iter()
        .map(|item| &item.total_incl_tax - &item.discount_amount)
        .sum();
    let net: Decimal = items
        .iter()
        .map(|item| {
            if item.total_incl_tax > zero {
                &(&(&item.total_incl_tax - &item.discount_amount) * &item.total) / &item.total_incl_tax
            } else {
                zero.clone()
            }
        })
        .sum();

    Price::of(if gross < zero { &zero } else { &gross }, &net)
}

/// Quotes Polish VAT before InPost gives an address: a cart without a Polish address gets a
/// placeholder one for the quote.
async fn with_polish_address(facade: &Cart, cart: &CartModel) -> laravel::Result<()> {
    let shipping = cart.shipping_address().first().await?;
    let billing = cart.billing_address().first().await?;
    let is_polish = |country: Option<&str>| country == Some("PL");

    if shipping
        .as_ref()
        .is_some_and(|address| is_polish(address.country.as_deref()))
        && billing
            .as_ref()
            .is_some_and(|address| is_polish(address.country.as_deref()))
    {
        return Ok(());
    }

    let placeholder = json!({
        "first_name": "InPost",
        "last_name": "Pay",
        "email": "quote@inpost-pay.invalid",
        "phone": "000000000",
        "address": ["-"],
        "city": "Warszawa",
        "state": "",
        "country": "PL",
        "postcode": "00-001",
        "use_for_shipping": true,
    });
    facade
        .save_addresses(json!({ "billing": placeholder, "shipping": placeholder }))
        .await
}

/// The product id InPost sends back in quantity events: the chosen variant's SKU, else the
/// product's.
pub async fn product_id(item: &CartItem) -> laravel::Result<String> {
    let child = item.children().first().await?;
    Ok(line_id(item, child.as_ref()))
}

fn line_id(item: &CartItem, child: Option<&CartItem>) -> String {
    child
        .and_then(|child| child.sku.clone())
        .or_else(|| item.sku.clone())
        .unwrap_or_else(|| item.product_id.to_string())
}

async fn first_images(items: &[CartItem]) -> laravel::Result<HashMap<u32, ProductImage>> {
    let mut first = HashMap::new();
    if items.is_empty() {
        return Ok(first);
    }
    let ids: Vec<_> = items.iter().map(|item| item.product_id).collect();
    let images = ProductImage::query()
        .filter(ProductImage::product_id.is_in(&ids))
        .order_by(ProductImage::position)
        .order_by(ProductImage::id)
        .get()
        .await?;
    for image in images {
        if !image.path.trim().is_empty() {
            first.entry(image.product_id).or_insert(image);
        }
    }
    Ok(first)
}

// The app cannot authenticate to a protected storefront's image cache.
async fn image_url(image: &ProductImage) -> laravel::Result<String> {
    if let Some(media) = media_variants::stored(image.id, &image.path).await? {
        let sets = media_variants::sets(&media, "default").await?;
        for role in ["thumb", "admin_thumb", "tile", "gallery"] {
            if let Some(url) = sets[role]["src"].as_str() {
                return Ok(core::site_url(url));
            }
        }
    }
    Ok(core::site_url(&storage::default_disk_url(&image.path).await?))
}

fn product(item: &CartItem, child: Option<&CartItem>) -> Value {
    let attributes: Vec<Value> = item
        .additional
        .as_ref()
        .and_then(|additional| additional.get("attributes"))
        .map(|attributes| {
            let listed: Vec<&Value> = match attributes {
                Value::Object(attributes) => attributes.values().collect(),
                Value::Array(attributes) => attributes.iter().collect(),
                _ => Vec::new(),
            };
            listed
                .into_iter()
                .filter_map(|attribute| {
                    Some(json!({
                        "attribute_name": attribute.get("attribute_name")?.as_str()?,
                        "attribute_value": attribute.get("option_label")?.as_str()?,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();

    json!({
        "product_id": line_id(item, child),
        "product_name": item.name.clone().unwrap_or_default(),
        "base_price": Price::of(&item.price_incl_tax, &item.price),
        "quantity": {
            "quantity": item.quantity,
            "quantity_type": "INTEGER",
            "quantity_unit": "szt.",
        },
        "product_attributes": attributes,
    })
}

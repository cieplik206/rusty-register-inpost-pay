//! `POST /v1/izi/order`: the one order of a basket, created from the shop's own cart once the
//! customer, delivery, consents, stock and amount check out, and stored with its receipt so
//! that every repeat of the call gets the same answer.

use laravel::db;
use laravel::event::Event;
use laravel::model::{create, update};
use laravel::str::Uuid;
use rusty_register::cart_rule::CouponUsageLimitExceeded;
use rusty_register::checkout::cart::Cart;
use rusty_register::models::checkout::{Cart as CartModel, CartPayment};
use rusty_register::models::sales::Order;
use rusty_register::sales::exceptions::InsufficientInventory;
use rusty_register::sales::{order_creation, transformers};
use rusty_register::shipping;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::basket::{self, CURRENCY, Quote};
use crate::config::{DeliveryType, InPostPay, Requirement};
use crate::models::{Attempt, Basket};
use crate::money::{Price, amount, cents, cents_of};
use crate::refusal::Refusal;

/// The payment method code orders paid through InPost Pay carry.
pub const PAYMENT_METHOD: &str = "inpost_pay";

pub const AWAITING_PAYMENT: &str = "Oczekuje na płatność";

/// Payments InPost settles before the order ships, confirmed by an `AUTHORIZED` event. Cash on
/// delivery, deferred payments and shopping limits settle otherwise and are refused.
pub const PREPAID_TYPES: [&str; 7] = [
    "CARD",
    "CARD_TOKEN",
    "GOOGLE_PAY",
    "APPLE_PAY",
    "BLIK_CODE",
    "BLIK_TOKEN",
    "PAY_BY_LINK",
];

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OrderRequest {
    pub order_details: OrderDetails,
    pub account_info: AccountInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_details: Option<Value>,
    pub delivery: DeliveryInfo,
    #[serde(default)]
    pub consents: Vec<ConsentAnswer>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OrderDetails {
    pub basket_id: String,
    pub currency: String,
    pub basket_price: AmountInput,
    pub payment_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_comments: Option<String>,
    #[serde(default)]
    pub inpost_discounts: Vec<Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AmountInput {
    pub gross: Value,
    #[serde(default)]
    pub net: Value,
    #[serde(default)]
    pub vat: Value,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AccountInfo {
    pub name: String,
    pub surname: String,
    pub mail: String,
    pub phone_number: Phone,
    pub client_address: Address,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Phone {
    #[serde(default)]
    pub country_prefix: Option<String>,
    pub phone: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Address {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub country_code: String,
    pub address: String,
    pub city: String,
    pub postal_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address_details: Option<Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DeliveryInfo {
    pub delivery_type: DeliveryType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_point: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_address: Option<Address>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone_number: Option<Phone>,
    #[serde(default)]
    pub delivery_codes: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub courier_note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ConsentAnswer {
    pub consent_id: String,
    #[serde(default)]
    pub consent_version: String,
    pub is_accepted: bool,
}

/// An InPost Pay order was created, unpaid; hosts keep the pickup point or consents here.
#[derive(Clone, Debug, Event)]
pub struct InPostPayOrderPlaced {
    pub order_id: u32,
    pub basket_id: String,
    pub delivery_type: DeliveryType,
    pub delivery_point: Option<String>,
    pub consents: Vec<ConsentAnswer>,
}

/// Checks what the call asks for against what the shop offers, before anything is locked.
pub fn validate(request: &OrderRequest, config: &InPostPay) -> Result<(Uuid, i64), Refusal> {
    let details = validate_details(request, config)?;
    validate_consents(request, config)?;
    Ok(details)
}

fn validate_details(request: &OrderRequest, config: &InPostPay) -> Result<(Uuid, i64), Refusal> {
    let details = &request.order_details;
    let basket_id: Uuid = details
        .basket_id
        .parse()
        .map_err(|_| Refusal::invalid("order_details.basket_id is not a basket of this shop."))?;

    if details.currency != CURRENCY {
        return Err(Refusal::invalid("Only PLN orders are accepted."));
    }
    if !PREPAID_TYPES.contains(&details.payment_type.as_str()) {
        return Err(Refusal::invalid(format!(
            "The payment type {} is not supported.",
            details.payment_type
        )));
    }
    if !details.inpost_discounts.is_empty() {
        return Err(Refusal::invalid("InPost discounts are not supported."));
    }
    let expected = cents_of(&details.basket_price.gross)
        .filter(|cents| *cents >= 0)
        .ok_or_else(|| Refusal::invalid("order_details.basket_price.gross is not an amount."))?;

    let account = &request.account_info;
    if [
        &account.name,
        &account.surname,
        &account.mail,
        &account.phone_number.phone,
    ]
    .iter()
    .any(|field| field.trim().is_empty())
        || !account.mail.contains('@')
    {
        return Err(Refusal::invalid("The account info is incomplete."));
    }
    is_polish(&account.client_address)?;

    let delivery = &request.delivery;
    if config.shipping_method(delivery.delivery_type).is_none() {
        return Err(Refusal::invalid("The delivery type is not offered."));
    }
    match delivery.delivery_type {
        DeliveryType::Apm
            if delivery
                .delivery_point
                .as_deref()
                .is_none_or(|point| point.trim().is_empty()) =>
        {
            return Err(Refusal::invalid(
                "A parcel locker delivery needs delivery.delivery_point.",
            ));
        }
        DeliveryType::Courier if delivery.delivery_address.is_none() => {
            return Err(Refusal::invalid("A courier delivery needs delivery.delivery_address."));
        }
        _ => {}
    }
    if let Some(address) = &delivery.delivery_address {
        is_polish(address)?;
    }

    Ok((basket_id, expected))
}

fn validate_consents(request: &OrderRequest, config: &InPostPay) -> Result<(), Refusal> {
    for consent in config.all_consents() {
        let accepted = request.consents.iter().any(|answer| {
            answer.consent_id == consent.consent_id
                && answer.consent_version == consent.consent_version
                && answer.is_accepted
        });
        if consent.requirement_type.is_required() && !accepted {
            let message = if consent.requirement_type == Requirement::RequiredAlways {
                format!("Zaakceptuj aktualną wersję dokumentu: {}.", consent.label_link)
            } else {
                format!("Wymagana zgoda: {}.", consent.label_link)
            };
            return Err(Refusal::invalid(message));
        }
    }

    Ok(())
}

fn is_polish(address: &Address) -> Result<(), Refusal> {
    if address.country_code != "PL"
        || [&address.address, &address.city, &address.postal_code]
            .iter()
            .any(|field| field.trim().is_empty())
    {
        return Err(Refusal::invalid("Only complete Polish addresses are accepted."));
    }

    Ok(())
}

/// Places the basket's order, or returns the receipt of the order already placed. The basket
/// and cart rows are locked in the same order as the regular checkout.
pub async fn place(request: &OrderRequest, config: &InPostPay) -> laravel::Result<Result<Value, Refusal>> {
    let checked = if config.document_url.is_some() {
        validate_details(request, config)
    } else {
        validate(request, config)
    };
    let (basket_id, expected) = match checked {
        Ok(checked) => checked,
        Err(refusal) => {
            // A repeat of a placed order still gets its receipt, whatever changed meanwhile.
            if let Ok(id) = request.order_details.basket_id.parse::<Uuid>()
                && let Some(receipt) = Basket::find(id).await?.and_then(|basket| basket.receipt)
            {
                return Ok(Ok(receipt));
            }
            return Ok(Err(refusal));
        }
    };

    db::transaction(async |_| {
        let Some(cart_id) = Basket::find(basket_id).await?.map(|basket| basket.cart_id) else {
            return Ok(Err(Refusal::not_found()));
        };
        // The cart before the basket: the order the shop's own checkout takes them in.
        let cart = CartModel::query()
            .filter(CartModel::id.eq(cart_id))
            .lock_for_update()
            .first()
            .await?;
        let Some(basket) = Basket::query()
            .filter(Basket::id.eq(basket_id))
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(Err(Refusal::not_found()));
        };
        if let Some(receipt) = basket.receipt.clone() {
            return Ok(Ok(receipt));
        }

        let outcome = match guard(&basket, cart).await? {
            Err(refusal) => Err(refusal),
            Ok(cart) => {
                match db::transaction(async |_| create_order(&basket, &cart, request, config, expected).await).await {
                    Ok(placed) => Ok(placed),
                    Err(error) => Err(refusal_of(error)?),
                }
            }
        };

        match outcome {
            Ok((order, receipt)) => {
                tracing::info!(basket = %basket.id, order = order.id, increment_id = %order.increment_id, "InPost Pay order placed");
                Ok(Ok(receipt))
            }
            Err(refusal) => {
                create!(Attempt {
                    basket_id: basket.id,
                    status: Attempt::REFUSED,
                    reason: refusal.code,
                    amount_minor: expected,
                })
                .await?;
                tracing::info!(basket = %basket.id, reason = refusal.code, "InPost Pay order refused");
                Ok(Err(refusal))
            }
        }
    })
    .await
}

/// The locked cart, if it can still become this basket's order.
async fn guard(basket: &Basket, cart: Option<CartModel>) -> laravel::Result<Result<CartModel, Refusal>> {
    if !basket.bound {
        return Ok(Err(Refusal::conflict(
            "BASKET_NOT_BOUND",
            "Koszyk nie jest powiązany z InPost Pay.",
        )));
    }

    let ordered = Order::query()
        .filter(Order::cart_id.eq(basket.cart_id as i32))
        .first()
        .await?;
    if ordered.is_some() {
        return Ok(Err(Refusal::conflict(
            "ORDERED_IN_SHOP",
            "Ten koszyk został już zamówiony w sklepie.",
        )));
    }

    match cart {
        Some(cart) if basket::is_quotable(&cart) => Ok(Ok(cart)),
        _ => Ok(Err(Refusal::conflict("BASKET_GONE", "Koszyk nie jest już dostępny."))),
    }
}

fn refusal_of(error: laravel::Error) -> laravel::Result<Refusal> {
    if let Some(refusal) = error.downcast_ref::<Refusal>() {
        return Ok(refusal.clone());
    }
    if error.downcast_ref::<InsufficientInventory>().is_some() {
        return Ok(Refusal::conflict(
            "OUT_OF_STOCK",
            "Część produktów nie jest już dostępna w wybranej ilości.",
        ));
    }
    if error.downcast_ref::<CouponUsageLimitExceeded>().is_some() {
        return Ok(Refusal::conflict(
            "PROMO_CODE_EXHAUSTED",
            "Kod rabatowy został już wykorzystany.",
        ));
    }

    Err(error)
}

/// Saves InPost's customer, delivery and payment on the cart, checks the total InPost charges
/// against the cart's, and turns the cart into an unpaid order. Fails with a [`Refusal`] to roll
/// the cart back.
async fn create_order(
    basket: &Basket,
    cart: &CartModel,
    request: &OrderRequest,
    config: &InPostPay,
    expected: i64,
) -> laravel::Result<(Order, Value)> {
    let (current, documents) = crate::documents::for_cart(cart.id, config).await?;
    if documents.is_some() {
        validate_consents(request, &current)?;
    }
    let config = &current;
    let facade = basket::facade(cart).await?;
    let delivery = &request.delivery;
    let method = config
        .shipping_method(delivery.delivery_type)
        .ok_or_else(|| Refusal::invalid("The delivery type is not offered."))?;

    facade.save_addresses(addresses(request)).await?;
    shipping::collect_rates(&facade).await?;
    if !facade.save_shipping_method(method).await? {
        return Err(Refusal::conflict("DELIVERY_UNAVAILABLE", "Wybrana dostawa nie jest dostępna.").into());
    }
    save_payment(&facade).await?;
    facade.collect_totals().await?;

    let Some(priced) = facade.get_cart().await? else {
        return Err(Refusal::conflict("BASKET_GONE", "Koszyk nie jest już dostępny.").into());
    };
    let grand_total = cents(&priced.grand_total.clone().unwrap_or_default());
    if grand_total != expected {
        tracing::info!(basket = %basket.id, expected, grand_total, "InPost Pay amount differs from the cart");
        return Err(Refusal::conflict("AMOUNT_CHANGED", "Kwota koszyka uległa zmianie.").into());
    }

    let quote = match basket::quote(&priced, config).await? {
        Ok(quote) => quote,
        Err(_) => return Err(Refusal::conflict("BASKET_GONE", "Koszyk nie jest już dostępny.").into()),
    };

    let mut data = transformers::order_resource_with_payment_data(
        &priced,
        json!({
            "inpost_pay_basket_id": basket.id.to_string(),
            "payment_type": request.order_details.payment_type,
        }),
    )
    .await?;
    if let Some((locale, ids)) = documents {
        data["document_locale"] = json!(locale);
        data["accepted_document_versions"] = json!(ids);
    }
    let mut order = match order_creation::create(&data).await {
        Err(err) if config.document_url.is_some() && err.status().as_u16() == 422 => {
            return Err(Refusal::invalid("Sprawdź dane zamówienia i zaakceptuj aktualne dokumenty sklepu.").into());
        }
        placed => placed?,
    };
    if cents(&order.grand_total.clone().unwrap_or_default()) != expected {
        return Err(Refusal::conflict("AMOUNT_CHANGED", "Kwota koszyka uległa zmianie.").into());
    }

    update!(order {
        status: Some(Order::STATUS_PENDING_PAYMENT.to_owned())
    })
    .await?;
    facade.deactivate_cart().await?;

    let receipt = receipt(&order, basket, request, &quote, config);
    let mut basket = basket.clone();
    update!(basket {
        order_id: Some(order.id),
        receipt: Some(receipt.clone()),
        delivery_point: delivery.delivery_point.clone(),
    })
    .await?;
    create!(Attempt {
        basket_id: basket.id,
        status: Attempt::PLACED,
        amount_minor: expected,
        order_id: order.id,
    })
    .await?;

    InPostPayOrderPlaced {
        order_id: order.id,
        basket_id: basket.id.to_string(),
        delivery_type: delivery.delivery_type,
        delivery_point: delivery.delivery_point.clone(),
        consents: request.consents.clone(),
    }
    .dispatch()
    .await?;

    Ok((order, receipt))
}

async fn save_payment(facade: &Cart) -> laravel::Result<()> {
    facade.save_payment_method(&json!({ "method": PAYMENT_METHOD })).await?;

    let saved = match facade.get_cart().await? {
        Some(cart) => CartPayment::query()
            .filter(CartPayment::cart_id.eq(cart.id))
            .first()
            .await?
            .is_some(),
        None => false,
    };
    if !saved {
        return Err(Refusal::conflict("BASKET_GONE", "Koszyk nie jest już dostępny.").into());
    }

    Ok(())
}

/// The core checkout's address fields for InPost's account and delivery addresses.
fn addresses(request: &OrderRequest) -> Value {
    let account = &request.account_info;
    let delivery = &request.delivery;
    let fields = |address: &Address, first_name: &str, last_name: &str, email: &str, phone: &str| {
        json!({
            "first_name": first_name,
            "last_name": last_name,
            "email": email,
            "phone": phone,
            "address": [address.address],
            "city": address.city,
            "state": "",
            "country": address.country_code,
            "postcode": address.postal_code,
        })
    };

    let mut billing = fields(
        &account.client_address,
        &account.name,
        &account.surname,
        &account.mail,
        &account.phone_number.phone,
    );
    billing["use_for_shipping"] = json!(delivery.delivery_address.is_none());

    let address = delivery.delivery_address.as_ref().unwrap_or(&account.client_address);
    let (first_name, last_name) = address
        .name
        .as_deref()
        .and_then(|name| name.trim().split_once(' '))
        .map_or((account.name.as_str(), account.surname.as_str()), |(first, last)| {
            (first, last)
        });
    let shipping = fields(
        address,
        first_name,
        last_name,
        delivery.mail.as_deref().unwrap_or(&account.mail),
        delivery
            .phone_number
            .as_ref()
            .map_or(&account.phone_number.phone, |phone| &phone.phone),
    );

    json!({ "billing": billing, "shipping": shipping })
}

/// The answer to the order call, kept for `GET /v1/izi/order/{id}` and repeats.
fn receipt(order: &Order, basket: &Basket, request: &OrderRequest, quote: &Quote, config: &InPostPay) -> Value {
    let delivery = quote.delivery(request.delivery.delivery_type);
    let delivery_price = delivery.map(|delivery| delivery.price).unwrap_or_default();
    let details = quote.details(config);
    let delivery_date = details["delivery"]
        .as_array()
        .and_then(|deliveries| deliveries.first())
        .map(|delivery| delivery["delivery_date"].clone())
        .unwrap_or(Value::Null);
    let final_price = Price {
        gross: cents(&order.grand_total.clone().unwrap_or_default()),
        net: quote.final_price.net + delivery_price.net,
    };

    let mut delivery_json = serde_json::to_value(&request.delivery).unwrap_or_default();
    delivery_json["delivery_price"] = json!(delivery_price);
    delivery_json["delivery_date"] = delivery_date;

    json!({
        "order_details": {
            "order_comments": request.order_details.order_comments,
            "order_id": order.id.to_string(),
            "customer_order_id": order.increment_id,
            "pos_id": config.pos_id,
            "order_creation_date": order.created_at.map(|created_at| created_at.to_string()),
            "basket_id": basket.id.to_string(),
            "payment_type": request.order_details.payment_type,
            "order_merchant_status_description": AWAITING_PAYMENT,
            "order_base_price": quote.final_price,
            "order_final_price": final_price,
            "order_discount": amount(cents(&order.discount_amount.clone().unwrap_or_default())),
            "currency": CURRENCY,
            "delivery_references_list": [],
        },
        "account_info": request.account_info,
        "invoice_details": request.invoice_details,
        "delivery": delivery_json,
        "products": details["products"],
        "consents": request.consents,
    })
}

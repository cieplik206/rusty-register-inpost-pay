use laravel::db;
use laravel::model::{create, update};
use laravel::prelude::*;
use rusty_register::checkout::cart::Cart;
use rusty_register::models::checkout::Cart as CartModel;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{answer, open_basket, priced, shown};
use crate::basket::{Quote, facade, product_id};
use crate::config::InPostPay;
use crate::models::{Basket, Event};
use crate::refusal::Refusal;

#[derive(Deserialize)]
pub struct BasketEvent {
    event_id: String,
    event_type: String,
    #[serde(default)]
    quantity_event_data: Vec<QuantityChange>,
    #[serde(default)]
    promo_codes_event_data: Vec<PromoCode>,
}

#[derive(Deserialize)]
struct QuantityChange {
    product_id: String,
    quantity: Quantity,
}

#[derive(Deserialize)]
struct Quantity {
    quantity: i64,
}

#[derive(Deserialize)]
struct PromoCode {
    promo_code_value: String,
}

/// `POST /v1/izi/basket/{basket}/event`: the customer changed quantities or the promo code in
/// the app. The cart changes as the shop's own cart page would change it.
pub async fn store(Params(basket): Params<String>, request: Request) -> laravel::Result<Response> {
    let config = laravel::config().section::<InPostPay>().clone();
    let event: BasketEvent = match super::body(&request) {
        Ok(event) => event,
        Err(refusal) => return Ok(refusal.into_response()),
    };

    answer(
        StatusCode::OK,
        db::transaction(async |_| {
            let mut basket = open_basket(&basket).await?;
            if !basket.bound {
                return Err(Refusal::conflict("BASKET_NOT_BOUND", "Koszyk nie jest powiązany z InPost Pay.").into());
            }
            if event.event_id.trim().is_empty() || event.event_id.len() > 128 {
                return Err(Refusal::invalid("event_id is required.").into());
            }
            if let Some(seen) = Event::find(event.event_id.clone()).await? {
                if seen.basket_id != basket.id {
                    return Err(Refusal::conflict("EVENT_CONFLICT", "The event id belongs to another basket.").into());
                }
                return Ok(seen.response);
            }

            let cart = CartModel::find(basket.cart_id).await?.ok_or_else(Refusal::not_found)?;
            let facade = facade(&cart).await?;
            apply(&facade, &event).await?;
            facade.collect_totals().await?;

            let response = match facade.get_cart().await? {
                Some(_) => {
                    let (_, quote) = priced(&basket, &config).await?;
                    shown(&mut basket, &quote, &config).await?
                }
                None => emptied(&mut basket, &config).await?,
            };
            create!(Event {
                event_id: event.event_id.clone(),
                basket_id: basket.id,
                response: response.clone(),
            })
            .await?;
            tracing::info!(basket = %basket.id, event_type = %event.event_type, "InPost Pay basket changed in the app");

            Ok(response)
        })
        .await,
    )
}

async fn apply(cart: &Cart, event: &BasketEvent) -> laravel::Result<()> {
    match event.event_type.as_str() {
        "PRODUCTS_QUANTITY" => change_quantities(cart, &event.quantity_event_data).await,
        "PROMO_CODES" => change_promo_code(cart, &event.promo_codes_event_data).await,
        _ => Err(Refusal::invalid("The event type is not supported.").into()),
    }
}

/// Absolute quantities by the product ids the basket gave; zero removes the product.
async fn change_quantities(cart: &Cart, changes: &[QuantityChange]) -> laravel::Result<()> {
    let model = cart.get_cart().await?.ok_or_else(Refusal::not_found)?;
    let items = model.items().get().await?;
    let mut ids = Vec::with_capacity(items.len());
    for item in &items {
        ids.push((product_id(item).await?, item.id));
    }

    for change in changes {
        let Some((_, item_id)) = ids.iter().find(|(product, _)| *product == change.product_id) else {
            return Err(Refusal::invalid(format!("Unknown product {}.", change.product_id)).into());
        };
        match change.quantity.quantity {
            0 => {
                cart.remove_item(*item_id).await?;
            }
            quantity @ 1..=9999 => {
                if !cart
                    .update_items(json!({ "qty": { item_id.to_string(): quantity } }))
                    .await?
                {
                    return Err(Refusal::conflict("QUANTITY_UNAVAILABLE", "Nie można zmienić ilości produktu.").into());
                }
            }
            _ => return Err(Refusal::invalid("The quantity is out of range.").into()),
        }
    }

    Ok(())
}

/// The cart holds one code: the event's, or none.
async fn change_promo_code(cart: &Cart, codes: &[PromoCode]) -> laravel::Result<()> {
    if codes.len() > 1 {
        return Err(Refusal::invalid("Only one promo code applies to a basket.").into());
    }
    let code = codes
        .first()
        .map(|code| code.promo_code_value.trim())
        .filter(|code| !code.is_empty());

    cart.set_coupon_code(code).await?;
    cart.collect_totals().await?;

    let applied = cart.get_cart().await?.and_then(|cart| cart.coupon_code);
    if code.is_some() && applied.as_deref() != code {
        return Err(Refusal::invalid("Kod rabatowy jest nieprawidłowy.").into());
    }

    Ok(())
}

/// The app removed the last product: the shop deleted the cart, so the basket is let go.
async fn emptied(basket: &mut Basket, config: &InPostPay) -> laravel::Result<Value> {
    update!(basket {
        bound: false,
        synced_hash: None::<String>
    })
    .await?;

    Ok(Quote::empty_details(config))
}

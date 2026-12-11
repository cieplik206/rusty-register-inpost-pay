//! The Merchant API InPost calls (`{prefix}/v1/izi/...`, signed, no session) and the two shop
//! routes the widget uses.

pub mod basket;
pub mod basket_binding;
pub mod basket_confirmation;
pub mod basket_event;
pub mod binding_key;
pub mod finish;
pub mod middleware;
pub mod order;
pub mod order_event;

use laravel::http::middleware::Throttle;
use laravel::prelude::*;
use laravel::str::Uuid;
use rusty_register::models::checkout::Cart as CartModel;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::basket::{Quote, Unavailable, quote};
use crate::config::InPostPay;
use crate::models::Basket;
use crate::refusal::Refusal;

/// The routes InPost calls, under the configured prefix.
pub fn merchant_routes(route: &mut Router, prefix: &str) {
    route
        .prefix(prefix)
        .middleware(Throttle::per_minute(120).bucket("inpost-pay"))
        .middleware(middleware::verify_signature)
        .middleware(rusty_register::support::core::core_context)
        .group(|route| {
            route.get("/v1/izi/basket/{basket}", basket::show);
            route.post("/v1/izi/basket/{basket}/confirmation", basket_confirmation::store);
            route.post("/v1/izi/basket/{basket}/event", basket_event::store);
            route.delete("/v1/izi/basket/{basket}/binding", basket_binding::destroy);
            route.post("/v1/izi/order", order::store);
            route.get("/v1/izi/order/{order}", order::show);
            route.post("/v1/izi/order/{order}/event", order_event::store);
        });
}

/// The shop routes of the widget, in the `web` group, on the visitor's cart as the shop's own
/// routes see it.
pub fn shop_routes(route: &mut Router) {
    route
        .middleware(rusty_register::http::middleware::shop::shop)
        .group(|route| {
            route
                .post("/inpost-pay/key", binding_key::store)
                .middleware(Throttle::per_minute(60).bucket("inpost-pay-key"));
            route.get("/inpost-pay/finish", finish::show);
        });
}

/// The JSON body exactly as it was signed.
pub fn body<T: DeserializeOwned>(request: &Request) -> Result<T, Refusal> {
    let bytes = request.content().cloned().unwrap_or_default();

    serde_json::from_slice(&bytes).map_err(|error| Refusal::invalid(format!("The request body is invalid: {error}")))
}

/// The JSON answer of a merchant call, or the operator error it was refused with.
pub fn answer(status: StatusCode, outcome: laravel::Result<Value>) -> laravel::Result<Response> {
    match outcome {
        Ok(body) => Ok((status, Json(body)).into_response()),
        Err(error) => match error.downcast_ref::<Refusal>() {
            Some(refusal) => Ok(refusal.clone().into_response()),
            None => Err(error),
        },
    }
}

/// The basket of a call, locked, while it can still change: not yet ordered.
pub async fn open_basket(id: &str) -> laravel::Result<Basket> {
    let id: Uuid = id.parse().map_err(|_| Refusal::not_found())?;
    let basket = Basket::query()
        .filter(Basket::id.eq(id))
        .lock_for_update()
        .first()
        .await?
        .filter(|basket| basket.order_id.is_none())
        .ok_or_else(Refusal::not_found)?;

    Ok(basket)
}

/// The basket's cart as the shop prices it now.
pub async fn priced(basket: &Basket, config: &InPostPay) -> laravel::Result<(CartModel, Quote)> {
    let cart = CartModel::find(basket.cart_id).await?.ok_or_else(Refusal::not_found)?;

    match quote(&cart, config).await? {
        Ok(quote) => Ok((cart, quote)),
        Err(Unavailable::Cart) => Err(Refusal::conflict("BASKET_UNAVAILABLE", "Koszyk nie jest już dostępny.").into()),
        Err(Unavailable::Delivery) => {
            Err(Refusal::conflict("DELIVERY_UNAVAILABLE", "Brak dostępnej dostawy dla koszyka.").into())
        }
    }
}

/// The basket details InPost is answered with, remembered as what it last saw.
pub async fn shown(basket: &mut Basket, quote: &Quote, config: &InPostPay) -> laravel::Result<Value> {
    let (config, _) = crate::documents::for_cart(basket.cart_id, config).await?;
    let fingerprint = crate::sync::fingerprint(quote, &config);
    laravel::model::update!(basket {
        synced_hash: Some(fingerprint)
    })
    .await?;

    Ok(quote.details(&config))
}

use laravel::db;
use laravel::prelude::*;
use rusty_register::http::cart::cart;
use serde::Deserialize;
use serde_json::json;

use super::finish;
use crate::basket::CURRENCY;
use crate::config::InPostPay;
use crate::models::Basket;
use crate::operator;

/// The session key naming the basket this browser bound, for its way back.
pub const SESSION_BASKET: &str = "inpost_pay_basket";

#[derive(Default, Deserialize)]
pub struct KeyRequest {
    /// Only report the key of a basket already bound, as the widget asks on page load.
    #[serde(default)]
    existing: bool,
}

/// `POST /inpost-pay/key`: the widget's binding key for this browser's cart.
pub async fn store(session: Session, request: Request) -> laravel::Result<Response> {
    let config = laravel::config().section::<InPostPay>().clone();
    if !config.is_active() {
        laravel::abort!(404);
    }
    let input: KeyRequest = super::body(&request).unwrap_or_default();

    if let Some(redirect) = finish::ordered_url(&session).await? {
        return Ok(Json(json!({ "key": null, "redirect": redirect })).into_response());
    }

    let cart = cart().await.get_cart().await?;
    let Some(cart) = cart.filter(|cart| cart.is_active == Some(true) && cart.items_count.unwrap_or(0) > 0) else {
        let status = if input.existing {
            StatusCode::OK
        } else {
            StatusCode::CONFLICT
        };
        return Ok((status, Json(json!({ "key": null }))).into_response());
    };
    if cart.cart_currency_code.as_deref() != Some(CURRENCY) {
        return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({ "key": null }))).into_response());
    }

    if !input.existing {
        let (id, cart_id, now) = (laravel::str::uuid7(), i64::from(cart.id), laravel::now().timestamp());
        db::query!(
            "INSERT INTO inpost_pay_baskets (id, cart_id, bound, created_at, updated_at) \
             VALUES ({id}, {cart_id}, false, {now}, {now}) ON CONFLICT (cart_id) DO NOTHING"
        )
        .insert()
        .await?;
    }
    let Some(basket) = Basket::query().filter(Basket::cart_id.eq(cart.id)).first().await? else {
        return Ok(Json(json!({ "key": null })).into_response());
    };
    if basket.order_id.is_some() {
        return Ok(Json(json!({ "key": null })).into_response());
    }

    session.put(SESSION_BASKET, basket.id.to_string());
    let key = match operator::bind(basket.id).await {
        Ok(key) => key,
        Err(error) => {
            tracing::warn!(basket = %basket.id, %error, "InPost Pay binding key could not be issued");
            return Ok((StatusCode::BAD_GATEWAY, Json(json!({ "key": null }))).into_response());
        }
    };
    Ok(Json(json!({ "key": key }))
        .into_response()
        .with_header("cache-control", "no-store"))
}

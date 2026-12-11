use laravel::prelude::*;

use crate::config::InPostPay;
use crate::models::Basket;
use crate::placement::{self, OrderRequest};
use crate::refusal::Refusal;

/// `POST /v1/izi/order`: the basket's order, created once.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let config = laravel::config().section::<InPostPay>().clone();
    let order: OrderRequest = match super::body(&request) {
        Ok(order) => order,
        Err(refusal) => return Ok(refusal.into_response()),
    };

    Ok(match placement::place(&order, &config).await? {
        Ok(receipt) => (StatusCode::CREATED, Json(receipt)).into_response(),
        Err(refusal) => refusal.into_response(),
    })
}

/// `GET /v1/izi/order/{order}`: the order as it was placed, with its current status.
pub async fn show(Params(order): Params<String>) -> laravel::Result<Response> {
    let Ok(order_id) = order.parse::<u32>() else {
        return Ok(Refusal::not_found().into_response());
    };
    let receipt = Basket::query()
        .filter(Basket::order_id.eq(order_id))
        .first()
        .await?
        .and_then(|basket| basket.receipt);

    Ok(match receipt {
        Some(receipt) => Json(receipt).into_response(),
        None => Refusal::not_found().into_response(),
    })
}

use laravel::prelude::*;

use crate::payment::{self, OrderEvent};
use crate::refusal::Refusal;

/// `POST /v1/izi/order/{order}/event`: InPost's payment or status change of the order.
pub async fn store(Params(order): Params<String>, request: Request) -> laravel::Result<Response> {
    let Ok(order_id) = order.parse::<u32>() else {
        return Ok(Refusal::not_found().into_response());
    };
    let event: OrderEvent = match super::body(&request) {
        Ok(event) => event,
        Err(refusal) => return Ok(refusal.into_response()),
    };

    Ok(match payment::apply(order_id, &event).await? {
        Ok(response) => Json(response).into_response(),
        Err(refusal) => refusal.into_response(),
    })
}

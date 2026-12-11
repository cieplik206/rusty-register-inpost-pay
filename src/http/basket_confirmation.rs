use laravel::db;
use laravel::model::update;
use laravel::prelude::*;
use serde::Deserialize;

use super::{answer, open_basket, priced, shown};
use crate::config::InPostPay;
use crate::refusal::Refusal;

#[derive(Deserialize)]
pub struct Confirmation {
    status: String,
}

/// `POST /v1/izi/basket/{basket}/confirmation`: the customer accepted (`SUCCESS`) or declined
/// (`REJECT`) the binding in the app.
pub async fn store(Params(basket): Params<String>, request: Request) -> laravel::Result<Response> {
    let config = laravel::config().section::<InPostPay>().clone();
    let confirmation: Confirmation = match super::body(&request) {
        Ok(confirmation) => confirmation,
        Err(refusal) => return Ok(refusal.into_response()),
    };

    answer(
        StatusCode::OK,
        db::transaction(async |_| {
            let bound = match confirmation.status.as_str() {
                "SUCCESS" => true,
                "REJECT" => false,
                _ => return Err(Refusal::invalid("status must be SUCCESS or REJECT.").into()),
            };
            let mut basket = open_basket(&basket).await?;
            update!(basket { bound: bound }).await?;
            let (_, quote) = priced(&basket, &config).await?;
            tracing::info!(basket = %basket.id, bound, "InPost Pay basket binding confirmed");

            shown(&mut basket, &quote, &config).await
        })
        .await,
    )
}

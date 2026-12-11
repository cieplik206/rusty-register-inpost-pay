use laravel::db;
use laravel::prelude::*;

use super::{answer, open_basket, priced, shown};
use crate::config::InPostPay;

/// `GET /v1/izi/basket/{basket}`: the basket as the shop prices it now.
pub async fn show(Params(basket): Params<String>) -> laravel::Result<Response> {
    let config = laravel::config().section::<InPostPay>().clone();

    answer(
        StatusCode::OK,
        db::transaction(async |_| {
            let mut basket = open_basket(&basket).await?;
            let (_, quote) = priced(&basket, &config).await?;

            shown(&mut basket, &quote, &config).await
        })
        .await,
    )
}

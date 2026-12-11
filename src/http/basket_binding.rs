use laravel::db;
use laravel::model::update;
use laravel::prelude::*;
use serde_json::json;

use super::{answer, open_basket};

/// `DELETE /v1/izi/basket/{basket}/binding`: the app let go of the basket.
pub async fn destroy(Params(basket): Params<String>) -> laravel::Result<Response> {
    answer(
        StatusCode::OK,
        db::transaction(async |_| {
            let mut basket = open_basket(&basket).await?;
            update!(basket {
                bound: false,
                synced_hash: None::<String>
            })
            .await?;
            tracing::info!(basket = %basket.id, "InPost Pay basket unbound by the app");

            Ok(json!({}))
        })
        .await,
    )
}

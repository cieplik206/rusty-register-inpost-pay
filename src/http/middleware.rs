use laravel::http::{Next, Request, Response, middleware};
use laravel::prelude::*;
use serde_json::json;

use crate::config::InPostPay;
use crate::signature::{self, Signed};

/// Admits a Merchant API call only while InPost Pay is active and the call carries InPost's
/// signature of its exact body.
#[middleware]
pub async fn verify_signature(mut request: Request, next: Next) -> laravel::Result<Response> {
    let config = laravel::config().section::<InPostPay>().clone();
    if !config.is_active() {
        return Ok((
            StatusCode::NOT_FOUND,
            Json(json!({ "error_code": "NOT_FOUND", "error_message": "Not found" })),
        )
            .into_response());
    }

    request.load_input().await?;
    let body = request.content().cloned().unwrap_or_default();
    let header = |name: &str| request.header(name).unwrap_or_default().to_owned();
    let (signature, timestamp, version, key_hash) = (
        header("x-signature"),
        header("x-signature-timestamp"),
        header("x-public-key-ver"),
        header("x-public-key-hash"),
    );
    let signed = Signed {
        body: &body,
        signature: &signature,
        timestamp: &timestamp,
        version: &version,
        key_hash: &key_hash,
    };

    if let Err(rejection) = signature::verify(&config, &signed).await {
        tracing::warn!(
            path = request.path(),
            ?rejection,
            "InPost Pay call with an invalid signature"
        );

        return Ok((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error_code": "INVALID_SIGNATURE", "error_message": rejection.describe() })),
        )
            .into_response());
    }

    Ok(next.run(request).await)
}

//! The merchant's calls to InPost: OAuth client credentials, then the basket binding, basket
//! updates and the signing keys callbacks are verified with.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use laravel::http::client::{self, PendingRequest};
use laravel::prelude::*;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use serde::Deserialize;
use serde_json::Value;

use crate::config::InPostPay;

/// Tokens by token endpoint and client, until shortly before they expire.
static TOKENS: Mutex<Option<HashMap<String, (String, Timestamp)>>> = Mutex::new(None);

#[derive(Deserialize)]
struct Token {
    access_token: String,
    #[serde(default)]
    expires_in: i64,
}

/// A signing key of the merchant, as `GET /v1/izi/signing-keys/public/{version}` gives it.
#[derive(Clone, Debug, Deserialize)]
pub struct SigningKey {
    pub merchant_external_id: String,
    pub public_key: PublicKey,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PublicKey {
    pub public_key_base64: String,
    pub version: String,
}

#[derive(Deserialize)]
struct Binding {
    basket_binding_api_key: String,
}

fn settings() -> InPostPay {
    laravel::config().section::<InPostPay>().clone()
}

async fn token(config: &InPostPay) -> laravel::Result<String> {
    let cache_key = format!("{}|{}", config.token_url(), config.client_id);
    let now = laravel::now().timestamp();

    let cached = TOKENS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|tokens| tokens.get(&cache_key).cloned());
    if let Some((token, expires_at)) = cached
        && expires_at > now
    {
        return Ok(token);
    }

    // InPost answers `invalid_scope` to a client credentials grant that names a scope.
    let token: Token = client::post(config.token_url())
        .form([
            ("grant_type", "client_credentials"),
            ("client_id", config.client_id.as_str()),
            ("client_secret", config.client_secret.as_str()),
        ])
        .timeout(8.seconds())
        .ensure_successful()
        .await?
        .json()?;

    if token.access_token.is_empty() {
        return Err(laravel::Error::msg("InPost Pay issued an empty access token"));
    }

    let lifetime = (token.expires_in - 30).clamp(0, 3600);
    let expires_at = now.checked_add(lifetime.seconds()).unwrap_or(now);
    TOKENS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(HashMap::new)
        .insert(cache_key, (token.access_token.clone(), expires_at));

    Ok(token.access_token)
}

async fn api(config: &InPostPay) -> laravel::Result<PendingRequest> {
    Ok(client::base_url(config.api_url())
        .token(&token(config).await?)
        .accept_json()
        .timeout(8.seconds())
        .ensure_successful())
}

/// `PUT /v2/izi/basket/{id}/binding`: the key the widget binds the basket with. InPost gives
/// the same key for the same basket.
pub async fn bind(basket: Uuid) -> laravel::Result<String> {
    let config = settings();
    let binding: Binding = api(&config)
        .await?
        .put("/v2/izi/basket/{basket}/binding")
        .url_parameters([("basket", basket.to_string())])
        .await?
        .json()?;

    if binding.basket_binding_api_key.is_empty() {
        return Err(laravel::Error::msg("InPost Pay returned an empty binding key"));
    }

    Ok(binding.basket_binding_api_key)
}

/// `PUT /v2/izi/basket/{id}`: the basket as the shop prices it now.
pub async fn update_basket(basket: Uuid, details: &Value) -> laravel::Result<()> {
    let config = settings();
    api(&config)
        .await?
        .put("/v2/izi/basket/{basket}")
        .url_parameters([("basket", basket.to_string())])
        .json(details)
        .await?;

    Ok(())
}

/// `DELETE /v1/izi/basket/{id}/binding`: the app lets go of the basket.
pub async fn unbind(basket: Uuid) -> laravel::Result<()> {
    let config = settings();
    api(&config)
        .await?
        .delete("/v1/izi/basket/{basket}/binding")
        .url_parameters([("basket", basket.to_string())])
        .await?;

    Ok(())
}

/// `GET /v1/izi/signing-keys/public/{version}`.
pub async fn signing_key(config: &InPostPay, version: &str) -> laravel::Result<SigningKey> {
    Ok(api(config)
        .await?
        .get("/v1/izi/signing-keys/public/{version}")
        .url_parameters([("version", version)])
        .await?
        .json()?)
}

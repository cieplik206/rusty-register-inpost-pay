use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::http::Method;
use laravel::http::client;
use laravel::testing::prelude::*;

use crate::support::{MERCHANT, Signer, app};

/// InPost rotates the key behind a version the shop has cached: the next call names the new key's
/// hash, and the shop fetches the key again rather than refusing it.
#[laravel::test(app = app)]
async fn a_rotated_key_is_fetched_again(app: Application) -> laravel::Result<()> {
    let fetched = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&fetched);
    let _http = client::fake()
        .with(
            "login.operator.test/token",
            json!({ "access_token": "token-test", "expires_in": 300 }),
        )
        .with(
            "operator.test/v1/izi/signing-keys/public/rotating",
            move |_: &client::Request| {
                let public = if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                    Signer::INPOST.public
                } else {
                    Signer::OTHER_MERCHANT.public
                };
                client::response().json(json!({
                    "merchant_external_id": MERCHANT,
                    "public_key": { "public_key_base64": public.trim(), "version": "rotating" },
                }))
            },
        )
        .prevent_stray_requests();
    let before = Signer {
        version: "rotating",
        ..Signer::INPOST
    };
    let after = Signer {
        key: Signer::OTHER_MERCHANT.key,
        public: Signer::OTHER_MERCHANT.public,
        ..before
    };
    let path = "/v1/izi/basket/0190c2a0-0000-7000-8000-000000000000";

    before.call(&app, Method::GET, path, None).await.assert_not_found();
    before.call(&app, Method::GET, path, None).await.assert_not_found();
    assert_eq!(fetched.load(Ordering::SeqCst), 1, "the key is cached");

    after.call(&app, Method::GET, path, None).await.assert_not_found();
    assert_eq!(fetched.load(Ordering::SeqCst), 2, "the rotated key is fetched");
    before.call(&app, Method::GET, path, None).await.assert_unauthorized();

    Ok(())
}

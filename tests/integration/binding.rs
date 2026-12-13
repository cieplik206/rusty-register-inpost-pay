use laravel::http::Method;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use rusty_register::models::checkout::{Cart, CartItem};
use rusty_register::models::product::ProductImage;
use rusty_register::support::storage;

use crate::support::{self, Signer, app, confirm, disabled_app, fresh};

fn item_id(browser: &TestResponse) -> u64 {
    browser.json()["data"]["items"][0]["id"].as_u64().expect("a cart item")
}

#[laravel::test(app = app)]
async fn the_cart_page_shows_the_widget(app: Application) -> laravel::Result<()> {
    let product = support::product("123.00", 10).await?;
    let browser = support::shopper(&app, &product, 1).await;

    app.get("/checkout/cart")
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .assert_see("<inpost-izi-button")
        .assert_see("widget-client-test")
        .assert_see("/vendor/inpost-pay/widget.js");

    Ok(())
}

#[laravel::test(app = app)]
async fn a_bound_cart_is_the_basket_inpost_reads(app: Application) -> laravel::Result<()> {
    let (http, _operator) = support::operator();
    let product = support::product("123.00", 10).await?;
    let browser = support::shopper(&app, &product, 2).await;

    let (key, basket) = support::bind(&app, &browser).await;
    key.assert_header_contains("cache-control", "no-store")
        .assert_json(json!({ "key": format!("binding-{}", basket.id) }));
    http.assert_sent(|request| {
        request.method() == Method::PUT
            && request
                .url()
                .ends_with(&format!("/v2/izi/basket/{}/binding", basket.id))
    });
    assert!(
        !basket.bound,
        "a key is not a binding until the customer confirms it in the app"
    );

    let confirmed = confirm(&app, &basket).await;
    confirmed.assert_json(json!({
        "summary": {
            "basket_final_price": { "net": 200.0, "gross": 246.0, "vat": 46.0 },
            "currency": "PLN",
            "payment_type": [],
        },
        "delivery": [
            { "delivery_type": "APM", "delivery_price": { "gross": 0.0 } },
            { "delivery_type": "COURIER", "delivery_price": { "net": 13.0, "gross": 15.99, "vat": 2.99 } },
        ],
        "products": [{ "product_id": product.sku, "quantity": { "quantity": 2 } }],
        "consents": [{ "consent_id": "terms", "consent_version": support::TERMS_VERSION, "requirement_type": "REQUIRED_ALWAYS" }],
    }));
    assert!(confirmed.json()["products"][0].get("product_image").is_none());
    assert!(fresh(&basket).await.bound);

    support::get(&app, &format!("/v1/izi/basket/{}", basket.id))
        .await
        .assert_ok()
        .assert_json(json!({ "summary": { "basket_final_price": { "gross": 246.0 } } }));

    Ok(())
}

#[laravel::test(app = app)]
async fn a_quantity_changed_in_the_shop_reaches_inpost(app: Application) -> laravel::Result<()> {
    let (_http, operator) = support::operator();
    let product = support::product("123.00", 10).await?;
    storage::fake_remote_default_disk(|path| format!("https://media.example.test/{path}"));
    for (position, path) in [(2u32, "back.jpg"), (1, "front.jpg")] {
        create!(ProductImage {
            product_id: product.id,
            path: path,
            position: position,
        })
        .await?;
    }
    let browser = support::shopper(&app, &product, 2).await;
    let (_, basket) = support::bind(&app, &browser).await;
    let image = "https://media.example.test/front.jpg";
    confirm(&app, &basket)
        .await
        .assert_json_path("products.0.product_image", image);
    support::get(&app, &format!("/v1/izi/basket/{}", basket.id))
        .await
        .assert_ok()
        .assert_json_path("products.0.product_image", image);

    app.put("/api/checkout/cart")
        .with_cookies_from(&browser)
        .json(json!({ "qty": { item_id(&browser).to_string(): 3 } }))
        .await
        .assert_ok();

    let sent = operator
        .basket(&basket.id.to_string())
        .expect("the basket was sent to InPost");
    assert_eq!(sent["products"][0]["quantity"]["quantity"], 3);
    assert_eq!(sent["products"][0]["product_image"], image);
    assert_eq!(sent["summary"]["basket_final_price"]["gross"], 369.0);

    let updates = operator.updates(&basket.id.to_string());
    app.put("/api/checkout/cart")
        .with_cookies_from(&browser)
        .json(json!({ "qty": { item_id(&browser).to_string(): 3 } }))
        .await
        .assert_ok();
    assert_eq!(
        operator.updates(&basket.id.to_string()),
        updates,
        "an unchanged basket is not sent again"
    );

    Ok(())
}

#[laravel::test(app = app)]
async fn a_quantity_changed_in_the_app_changes_the_cart(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let product = support::product("123.00", 10).await?;
    let browser = support::shopper(&app, &product, 2).await;
    let (_, basket) = support::bind(&app, &browser).await;
    confirm(&app, &basket).await;
    let event = json!({
        "event_id": "event-quantity-1",
        "event_type": "PRODUCTS_QUANTITY",
        "quantity_event_data": [{ "product_id": product.sku, "quantity": { "quantity": 1 } }],
    });

    let changed = support::post(&app, &format!("/v1/izi/basket/{}/event", basket.id), event.clone()).await;
    changed
        .assert_ok()
        .assert_json(json!({ "summary": { "basket_final_price": { "gross": 123.0 } } }));
    let item = CartItem::query()
        .filter(CartItem::cart_id.eq(basket.cart_id))
        .first()
        .await?
        .expect("the item");
    assert_eq!(item.quantity, 1);

    support::post(&app, &format!("/v1/izi/basket/{}/event", basket.id), event)
        .await
        .assert_ok()
        .assert_json(changed.json());

    let emptied = json!({
        "event_id": "event-quantity-2",
        "event_type": "PRODUCTS_QUANTITY",
        "quantity_event_data": [{ "product_id": product.sku, "quantity": { "quantity": 0 } }],
    });
    support::post(&app, &format!("/v1/izi/basket/{}/event", basket.id), emptied)
        .await
        .assert_ok()
        .assert_json(json!({ "products": [] }));
    assert!(!fresh(&basket).await.bound);

    Ok(())
}

#[laravel::test(app = app)]
async fn inpost_and_the_shop_can_each_unbind(app: Application) -> laravel::Result<()> {
    let (http, _operator) = support::operator();
    let product = support::product("123.00", 10).await?;
    let browser = support::shopper(&app, &product, 1).await;
    let (_, basket) = support::bind(&app, &browser).await;
    confirm(&app, &basket).await;

    Signer::INPOST
        .call(
            &app,
            Method::DELETE,
            &format!("/v1/izi/basket/{}/binding", basket.id),
            None,
        )
        .await
        .assert_ok();
    assert!(!fresh(&basket).await.bound);

    confirm(&app, &basket).await;
    app.delete("/api/checkout/cart")
        .with_cookies_from(&browser)
        .json(json!({ "cart_item_id": item_id(&browser) }))
        .await
        .assert_ok();

    http.assert_sent(|request| {
        request.method() == Method::DELETE
            && request
                .url()
                .ends_with(&format!("/v1/izi/basket/{}/binding", basket.id))
    });
    assert!(!fresh(&basket).await.bound);

    Ok(())
}

#[laravel::test(app = app)]
async fn a_basket_is_only_read_for_inpost_and_its_own_browser(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let product = support::product("123.00", 10).await?;
    let browser = support::shopper(&app, &product, 1).await;
    let (_, basket) = support::bind(&app, &browser).await;
    let path = format!("/v1/izi/basket/{}", basket.id);

    support::get(&app, "/v1/izi/basket/0190c2a0-0000-7000-8000-000000000000")
        .await
        .assert_not_found();
    support::get(&app, "/v1/izi/basket/not-a-basket")
        .await
        .assert_not_found();
    Signer::OTHER_MERCHANT
        .call(&app, Method::GET, &path, None)
        .await
        .assert_unauthorized();
    Signer::FORGER
        .call(&app, Method::GET, &path, None)
        .await
        .assert_unauthorized();
    app.get(format!("/inpost-pay{path}")).await.assert_unauthorized();

    let stranger = support::shopper(&app, &product, 1).await;
    let (_, theirs) = support::bind(&app, &stranger).await;
    assert_ne!(theirs.id, basket.id, "another browser binds its own cart");
    assert_eq!(Cart::query().get().await?.len(), 2);

    Ok(())
}

#[laravel::test(app = disabled_app)]
async fn switched_off_the_shop_shows_and_answers_nothing(app: Application) -> laravel::Result<()> {
    let (http, _operator) = support::operator();
    let product = support::product("123.00", 10).await?;
    let browser = support::shopper(&app, &product, 1).await;

    app.get("/checkout/cart")
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .assert_dont_see("inpost-izi-button")
        .assert_dont_see("inpost-pay-settings");
    app.post("/inpost-pay/key")
        .with_cookies_from(&browser)
        .json(json!({}))
        .await
        .assert_not_found();
    support::get(&app, "/v1/izi/basket/0190c2a0-0000-7000-8000-000000000000")
        .await
        .assert_not_found();
    app.get("/inpost-pay/finish").await.assert_not_found();
    http.assert_nothing_sent();

    Ok(())
}

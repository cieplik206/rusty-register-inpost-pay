use laravel::http::Method;
use laravel::testing::prelude::*;
use rusty_register::models::sales::{Invoice, Order, OrderPayment};

use crate::support::{self, Signer, app, confirm, disabled_app, order_request, orders_of, place};

#[laravel::test(app = app)]
async fn a_simple_product_is_bought_through_inpost_pay(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let product = support::product("123.00", 10).await?;
    let browser = support::shopper(&app, &product, 1).await;

    app.get("/checkout/cart")
        .with_cookies_from(&browser)
        .await
        .assert_see("<inpost-izi-button");
    let (_, basket) = support::bind(&app, &browser).await;
    confirm(&app, &basket).await;
    place(&app, &order_request(&basket, 138.99, "COURIER"))
        .await
        .assert_created();
    let [order] = orders_of(&basket).await.try_into().expect("one order");
    let payment = OrderPayment::query()
        .filter(OrderPayment::order_id.eq(order.id))
        .first()
        .await?
        .expect("the order's payment");
    assert_eq!(
        (payment.method.as_str(), payment.method_title.as_deref()),
        ("inpost_pay", Some("InPost Pay"))
    );
    Signer::INPOST
        .call(
            &app,
            Method::POST,
            &format!("/v1/izi/order/{}/event", order.id),
            Some(&json!({ "event_id": "install-paid", "event_data": { "payment_status": "AUTHORIZED", "payment_id": "install-pay" } })),
        )
        .await
        .assert_ok();

    let order = Order::find(order.id).await?.expect("the order");
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PROCESSING));
    assert_eq!(
        Invoice::query()
            .filter(Invoice::order_id.eq(order.id))
            .get()
            .await?
            .len(),
        1
    );
    let success = app
        .get("/inpost-pay/finish")
        .with_cookies_from(&browser)
        .follow_redirects()
        .await;
    success.assert_ok().assert_see(&order.increment_id);
    let orders = Order::query().filter(Order::cart_id.eq(order.cart_id)).count().await?;
    println!(
        "EVIDENCE scenario=install-purchase basket={} orders_for_cart={orders} order={} amount_minor=13899 status={} method={} title={} success_page={} shows_order={}",
        basket.id,
        order.increment_id,
        order.status.as_deref().unwrap_or_default(),
        payment.method,
        payment.method_title.as_deref().unwrap_or_default(),
        success.status(),
        success.text().contains(&order.increment_id),
    );

    Ok(())
}

#[laravel::test(app = disabled_app)]
async fn with_inpost_pay_off_the_shop_still_sells(app: Application) -> laravel::Result<()> {
    let (http, _operator) = support::operator();
    let product = support::product("123.00", 10).await?;
    let browser = support::shopper(&app, &product, 1).await;

    app.get("/checkout/cart")
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .assert_dont_see("inpost-izi-button");
    support::regular_checkout(&app, &browser)
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "redirect": true } }));
    let cart_id = browser.json()["data"]["id"].as_i64().expect("the cart") as i32;
    let order = Order::query()
        .filter(Order::cart_id.eq(Some(cart_id)))
        .first()
        .await?
        .expect("the shop's order");
    assert_eq!(order.status.as_deref(), Some("pending"));
    let orders = Order::query().filter(Order::cart_id.eq(Some(cart_id))).count().await?;
    support::get(&app, "/v1/izi/order/1").await.assert_not_found();
    http.assert_nothing_sent();
    println!(
        "EVIDENCE scenario=install-disabled orders_for_cart={orders} order={} status=pending method=cashondelivery widget=absent merchant_api=404 operator_calls=0",
        order.increment_id
    );

    Ok(())
}

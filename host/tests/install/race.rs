//! Calls that race on a committed database, as a running shop serves them: the per-test
//! transaction of the other suites would serialize them.

use laravel::Application;
use laravel::http::Method;
use laravel::testing::prelude::*;
use rusty_register::models::sales::{Invoice, Order, OrderPayment, OrderTransaction};
use rusty_register_inpost_pay::models::Attempt;

use crate::support::{self, Signer, confirm, order_request, orders_of, place};

/// The shop on its own database, migrated and seeded by the test itself and never rolled back.
fn committed_app() -> Application {
    let database = std::env::var("RACE_DATABASE_URL")
        .unwrap_or_else(|_| String::from("postgres://postgres@127.0.0.1:5432/inpost_pay_host_race"));

    app::testing::base()
        .with_envs(support::INPOST_PAY_ENV)
        .with_env("DATABASE_URL", database)
        .create()
}

#[laravel::test(app = committed_app)]
async fn racing_calls_make_one_order_and_one_payment(app: Application) -> laravel::Result<()> {
    app.command("migrate:fresh --force").await.assert_successful();
    app.command("bagisto:seed --currency PLN").await.assert_successful();
    support::store().await?;
    let (_http, _operator) = support::operator();

    for round in 0..3 {
        let product = support::product("123.00", 10).await?;
        let browser = support::shopper(&app, &product, 1).await;
        let (_, basket) = support::bind(&app, &browser).await;
        confirm(&app, &basket).await;
        let order = order_request(&basket, 138.99, "COURIER");

        let (first, second, third) = tokio::join!(place(&app, &order), place(&app, &order), place(&app, &order));
        for response in [&first, &second, &third] {
            response.assert_created();
            assert_eq!(response.json(), first.json());
        }
        let [placed] = orders_of(&basket)
            .await
            .try_into()
            .expect("one order for three racing placements");
        let attempts = Attempt::query().filter(Attempt::basket_id.eq(basket.id)).get().await?;
        assert_eq!(attempts.len(), 1);
        println!(
            "EVIDENCE scenario=race-placements round={round} basket={} order={} amount_minor=13899",
            basket.id, placed.increment_id
        );
    }

    for round in 0..6 {
        let product = support::product("123.00", 10).await?;
        let browser = support::shopper(&app, &product, 1).await;
        let (_, basket) = support::bind(&app, &browser).await;
        confirm(&app, &basket).await;
        assert!(support::prepare_checkout(&app, &browser).await.is_none());

        let order = order_request(&basket, 138.99, "COURIER");
        // InPost's call starts after the shop's has run this far, to overlap at different steps.
        let head_start = [0, 800, 3200, 6400, 12800, 51200][round];
        let (shop, inpost) = tokio::join!(support::place_shop_order(&app, &browser), async {
            for _ in 0..head_start {
                tokio::task::yield_now().await;
            }
            place(&app, &order).await
        });
        let [order] = orders_of(&basket).await.try_into().expect("one order for the cart");
        let winner = if inpost.status().as_u16() == 201 {
            "inpost"
        } else {
            "shop"
        };
        assert!(
            inpost.status().as_u16() == 201 || shop.status().is_success(),
            "one side ordered: inpost {} / shop {}",
            inpost.status(),
            shop.status(),
        );
        let orders = Order::query().filter(Order::cart_id.eq(order.cart_id)).count().await?;
        let method = OrderPayment::query()
            .filter(OrderPayment::order_id.eq(order.id))
            .first()
            .await?
            .map(|payment| payment.method)
            .unwrap_or_default();
        println!(
            "EVIDENCE scenario=race-shop-checkout round={round} head_start={head_start} basket={} orders_for_cart={orders} order={} status={} method={method} winner={winner}\n  shop   -> {} {}\n  inpost -> {} {}",
            basket.id,
            order.increment_id,
            order.status.as_deref().unwrap_or_default(),
            shop.status(),
            shop.text(),
            inpost.status(),
            inpost.text(),
        );
    }

    let product = support::product("123.00", 10).await?;
    let browser = support::shopper(&app, &product, 1).await;
    let (_, basket) = support::bind(&app, &browser).await;
    confirm(&app, &basket).await;
    place(&app, &order_request(&basket, 138.99, "COURIER"))
        .await
        .assert_created();
    let [order] = orders_of(&basket).await.try_into().expect("one order");
    let paid = |event: &str| json!({ "event_id": event, "event_data": { "payment_status": "AUTHORIZED", "payment_id": "race-pay" } });
    let path = format!("/v1/izi/order/{}/event", order.id);
    let (first, second) = tokio::join!(
        Signer::INPOST.call(&app, Method::POST, &path, Some(&paid("race-paid-1"))),
        Signer::INPOST.call(&app, Method::POST, &path, Some(&paid("race-paid-2"))),
    );
    first.assert_ok();
    second.assert_ok();
    let transactions = OrderTransaction::query()
        .filter(OrderTransaction::order_id.eq(order.id))
        .get()
        .await?;
    let invoices = Invoice::query().filter(Invoice::order_id.eq(order.id)).get().await?;
    assert_eq!((transactions.len(), invoices.len()), (1, 1));
    println!(
        "EVIDENCE scenario=race-authorized basket={} order={} transaction={} invoices=1",
        basket.id, order.increment_id, transactions[0].transaction_id
    );

    Ok(())
}

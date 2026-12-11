use laravel::http::Method;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use rusty_register::models::sales::{Invoice, Order, OrderComment, OrderTransaction};
use rusty_register_inpost_pay::models::Basket;
use serde_json::Value;

use crate::placement::evidence;
use crate::support::{self, Signer, app, confirm, fresh, order_request, orders_of};

/// A placed InPost Pay order of one product at 123.00 by courier: 138.99.
async fn placed(app: &Application) -> (Basket, Order) {
    let product = support::product("123.00", 10).await.unwrap();
    let browser = support::shopper(app, &product, 1).await;
    let (_, basket) = support::bind(app, &browser).await;
    confirm(app, &basket).await;
    support::post(app, "/v1/izi/order", order_request(&basket, 138.99, "COURIER"))
        .await
        .assert_created();
    let [order] = orders_of(&basket).await.try_into().expect("one order");

    (fresh(&basket).await, order)
}

fn event(id: &str, data: Value) -> Value {
    json!({ "event_id": id, "event_data_time": "2026-12-10T10:00:00.000Z", "event_data": data })
}

fn authorized(id: &str, payment_id: &str) -> Value {
    event(
        id,
        json!({ "payment_status": "AUTHORIZED", "payment_id": payment_id, "payment_reference": "ref-1", "payment_type": "CARD" }),
    )
}

fn rejected(id: &str) -> Value {
    event(id, json!({ "order_status": "ORDER_REJECTED" }))
}

async fn send(app: &Application, signer: Signer, order: &Order, body: &Value) -> TestResponse {
    signer
        .call(
            app,
            Method::POST,
            &format!("/v1/izi/order/{}/event", order.id),
            Some(body),
        )
        .await
}

/// What a payment callback can change: the order's state, its transactions and invoices, and the
/// payment the basket is linked to.
#[derive(Debug, PartialEq)]
struct Ledger {
    status: Option<String>,
    transactions: Vec<(String, i64)>,
    invoices: usize,
    payment_id: Option<String>,
}

async fn ledger(order: &Order, basket: &Basket) -> Ledger {
    let order = Order::find(order.id).await.unwrap().expect("the order");
    let transactions = OrderTransaction::query()
        .filter(OrderTransaction::order_id.eq(order.id))
        .get()
        .await
        .unwrap()
        .into_iter()
        .map(|transaction| {
            let amount = rusty_register_inpost_pay::money::cents(&transaction.amount.unwrap_or_default());
            (transaction.transaction_id, amount)
        })
        .collect();
    let invoices = Invoice::query()
        .filter(Invoice::order_id.eq(order.id))
        .get()
        .await
        .unwrap()
        .len();

    Ledger {
        status: order.status,
        transactions,
        invoices,
        payment_id: fresh(basket).await.payment_id,
    }
}

#[laravel::test(app = app)]
async fn an_authorized_payment_is_recorded_once(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let (basket, order) = placed(&app).await;

    let paid = send(&app, Signer::INPOST, &order, &authorized("event-paid-1", "pay-1")).await;
    paid.assert_ok()
        .assert_json(json!({ "order_merchant_status_description": "Opłacone", "delivery_references_list": [] }));
    let after = ledger(&order, &basket).await;
    assert_eq!(
        after,
        Ledger {
            status: Some(String::from(Order::STATUS_PROCESSING)),
            transactions: vec![(String::from("pay-1"), 13899)],
            invoices: 1,
            payment_id: Some(String::from("pay-1")),
        }
    );

    send(&app, Signer::INPOST, &order, &authorized("event-paid-1", "pay-1"))
        .await
        .assert_ok()
        .assert_json(paid.json());
    send(&app, Signer::INPOST, &order, &authorized("event-paid-2", "pay-1"))
        .await
        .assert_ok()
        .assert_json(json!({ "order_merchant_status_description": "Opłacone" }));
    assert_eq!(ledger(&order, &basket).await, after);

    support::get(&app, &format!("/v1/izi/order/{}", order.id))
        .await
        .assert_ok()
        .assert_json(json!({ "order_details": { "order_merchant_status_description": "Opłacone" } }));
    evidence(
        "authorized-twice",
        &basket,
        Some(&order),
        13899,
        "processing; 1 transaction pay-1; 1 invoice",
    );

    Ok(())
}

#[laravel::test(app = app)]
async fn a_rejected_order_is_canceled(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let (basket, order) = placed(&app).await;

    send(&app, Signer::INPOST, &order, &rejected("event-rejected-1"))
        .await
        .assert_ok()
        .assert_json(json!({ "order_merchant_status_description": "Anulowane" }));
    send(&app, Signer::INPOST, &order, &rejected("event-rejected-1"))
        .await
        .assert_ok();

    let after = ledger(&order, &basket).await;
    assert_eq!(after.status.as_deref(), Some(Order::STATUS_CANCELED));
    assert!(after.transactions.is_empty());
    assert_eq!(after.invoices, 0);
    evidence(
        "order-rejected",
        &basket,
        Some(&order),
        13899,
        "canceled; 0 transactions; 0 invoices",
    );

    Ok(())
}

#[laravel::test(app = app)]
async fn a_payment_after_the_order_was_canceled_is_flagged_not_booked(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let (basket, order) = placed(&app).await;
    send(&app, Signer::INPOST, &order, &rejected("event-rejected-2"))
        .await
        .assert_ok();

    send(&app, Signer::INPOST, &order, &authorized("event-late-paid", "pay-late"))
        .await
        .assert_ok()
        .assert_json(json!({ "order_merchant_status_description": "Anulowane" }));

    let after = ledger(&order, &basket).await;
    assert_eq!(after.status.as_deref(), Some(Order::STATUS_CANCELED));
    assert!(after.transactions.is_empty());
    assert_eq!(after.invoices, 0);
    assert_eq!(after.payment_id.as_deref(), Some("pay-late"));
    let comments = OrderComment::query()
        .filter(OrderComment::order_id.eq(order.id))
        .get()
        .await?;
    assert!(
        comments.iter().any(|comment| comment.comment.contains("pay-late")),
        "the payment to refund is noted"
    );
    evidence(
        "authorized-after-cancel",
        &basket,
        Some(&order),
        13899,
        "canceled; refund noted; 0 transactions",
    );

    Ok(())
}

#[laravel::test(app = app)]
async fn a_paid_order_is_not_rejected(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let (basket, order) = placed(&app).await;
    send(&app, Signer::INPOST, &order, &authorized("event-paid-3", "pay-3"))
        .await
        .assert_ok();
    let paid = ledger(&order, &basket).await;

    send(&app, Signer::INPOST, &order, &rejected("event-rejected-3"))
        .await
        .assert_status(409)
        .assert_json(json!({ "error_code": "ORDER_PAID" }));
    assert_eq!(ledger(&order, &basket).await, paid);

    Ok(())
}

#[laravel::test(app = app)]
async fn callbacks_that_are_not_inpost_for_this_order_change_nothing(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let (basket, order) = placed(&app).await;
    let (other_basket, other_order) = placed(&app).await;
    let untouched = ledger(&order, &basket).await;
    let body = authorized("event-paid-4", "pay-4");

    send(&app, Signer::OTHER_MERCHANT, &order, &body)
        .await
        .assert_unauthorized();
    send(&app, Signer::FORGER, &order, &body).await.assert_unauthorized();
    send(&app, Signer::INPOST.signed_ago(241), &order, &body)
        .await
        .assert_unauthorized();
    send(&app, Signer::INPOST.signed_ago(-241), &order, &body)
        .await
        .assert_unauthorized();
    let signed = Signer::INPOST.headers(&body.to_string());
    let mut tampered = app
        .post(format!("{}/v1/izi/order/{}/event", support::PREFIX, order.id))
        .header("content-type", "application/json")
        .body(authorized("event-paid-4", "pay-attacker").to_string());
    for (name, value) in signed {
        tampered = tampered.header(name, value);
    }
    tampered.await.assert_unauthorized();
    assert_eq!(
        ledger(&order, &basket).await,
        untouched,
        "unauthenticated callbacks change nothing"
    );

    send(&app, Signer::INPOST, &order, &body).await.assert_ok();
    let paid = ledger(&order, &basket).await;
    send(&app, Signer::INPOST, &order, &authorized("event-paid-5", "pay-other"))
        .await
        .assert_status(409)
        .assert_json(json!({ "error_code": "PAYMENT_CONFLICT" }));
    assert_eq!(
        ledger(&order, &basket).await,
        paid,
        "a second payment id changes nothing"
    );

    let other_untouched = ledger(&other_order, &other_basket).await;
    send(&app, Signer::INPOST, &other_order, &body)
        .await
        .assert_status(409)
        .assert_json(json!({ "error_code": "EVENT_CONFLICT" }));
    send(&app, Signer::INPOST, &other_order, &authorized("event-paid-6", "pay-4"))
        .await
        .assert_status(409);
    assert_eq!(
        ledger(&other_order, &other_basket).await,
        other_untouched,
        "another order's payment id changes nothing"
    );

    let missing = Order {
        id: u32::MAX,
        ..order.clone()
    };
    send(&app, Signer::INPOST, &missing, &authorized("event-paid-7", "pay-7"))
        .await
        .assert_not_found();
    evidence(
        "rejected-callbacks",
        &basket,
        Some(&order),
        13899,
        "unchanged: 401/409/404",
    );

    Ok(())
}

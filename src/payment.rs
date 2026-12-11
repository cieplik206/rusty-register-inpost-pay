//! `POST /v1/izi/order/{id}/event`: InPost's payment and order status for a placed order.
//! `AUTHORIZED` pays it once (one invoice, one transaction per payment id); `ORDER_REJECTED`
//! cancels it while unpaid. Each event id is applied once and its repeats get the same answer.

use laravel::db;
use laravel::event::Event as DispatchEvent;
use laravel::model::{create, update};
use rusty_register::models::sales::{Order, OrderComment, OrderItem, OrderTransaction};
use rusty_register::sales::invoices::{self, NewInvoice, NewInvoiceItems};
use rusty_register::sales::orders;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::models::{Basket, Event};
use crate::placement::{AWAITING_PAYMENT, PAYMENT_METHOD};
use crate::refusal::Refusal;

pub const PAID: &str = "Opłacone";
pub const CANCELED: &str = "Anulowane";

#[derive(Clone, Debug, Deserialize)]
pub struct OrderEvent {
    pub event_id: String,
    #[serde(default)]
    pub event_data_time: Option<String>,
    pub event_data: EventData,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct EventData {
    #[serde(default)]
    pub payment_status: Option<String>,
    #[serde(default)]
    pub order_status: Option<String>,
    #[serde(default)]
    pub payment_id: Option<String>,
    #[serde(default)]
    pub payment_reference: Option<String>,
    #[serde(default)]
    pub payment_type: Option<String>,
}

/// An InPost Pay order was paid.
#[derive(Clone, Debug, DispatchEvent)]
pub struct InPostPayOrderPaid {
    pub order_id: u32,
    pub payment_id: String,
}

/// Applies the event under the basket's and the order's row locks.
pub async fn apply(order_id: u32, event: &OrderEvent) -> laravel::Result<Result<Value, Refusal>> {
    if event.event_id.trim().is_empty() || event.event_id.len() > 128 {
        return Ok(Err(Refusal::invalid("event_id is required.")));
    }

    db::transaction(async |_| {
        let Some(mut basket) = Basket::query()
            .filter(Basket::order_id.eq(order_id))
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(Err(Refusal::not_found()));
        };
        if let Some(seen) = Event::find(event.event_id.clone()).await? {
            if seen.order_id == Some(order_id) {
                return Ok(Ok(seen.response));
            }
            return Ok(Err(Refusal::conflict("EVENT_CONFLICT", "The event id belongs to another order.")));
        }

        let Some(order) = Order::query()
            .filter(Order::id.eq(order_id))
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(Err(Refusal::not_found()));
        };

        let description = match settle(&mut basket, order, &event.event_data).await? {
            Ok(description) => description,
            Err(refusal) => {
                tracing::info!(order = order_id, event = %event.event_id, reason = refusal.code, "InPost Pay event refused");
                return Ok(Err(refusal));
            }
        };

        let mut receipt = basket.receipt.clone().unwrap_or_else(|| json!({}));
        receipt["order_details"]["order_merchant_status_description"] = json!(description);
        update!(basket { receipt: Some(receipt) }).await?;

        let response = json!({
            "order_merchant_status_description": description,
            "delivery_references_list": [],
        });
        create!(Event {
            event_id: event.event_id.clone(),
            basket_id: basket.id,
            order_id: order_id,
            response: response.clone(),
        })
        .await?;

        Ok(Ok(response))
    })
    .await
}

async fn settle(basket: &mut Basket, mut order: Order, data: &EventData) -> laravel::Result<Result<String, Refusal>> {
    let status = order.status.clone().unwrap_or_default();

    if data.payment_status.as_deref() == Some("AUTHORIZED") {
        let Some(payment_id) = data.payment_id.clone().filter(|id| !id.trim().is_empty()) else {
            return Ok(Err(Refusal::invalid(
                "An authorized payment needs event_data.payment_id.",
            )));
        };

        // The unique index refuses it too; this answers InPost instead of failing the call.
        let paid_elsewhere = Basket::query()
            .filter(Basket::payment_id.eq(Some(payment_id.clone())))
            .filter(Basket::id.ne(basket.id))
            .first()
            .await?
            .is_some();
        if paid_elsewhere {
            return Ok(Err(Refusal::conflict(
                "PAYMENT_CONFLICT",
                "The payment belongs to another order.",
            )));
        }

        if let Some(paid_with) = &basket.payment_id {
            if *paid_with != payment_id {
                return Ok(Err(Refusal::conflict(
                    "PAYMENT_CONFLICT",
                    "The order is already paid with another payment.",
                )));
            }
        } else if status == Order::STATUS_CANCELED {
            // The money arrived for an order already canceled: keep the payment for a refund
            // and leave the order, its stock and invoices as they are.
            create!(OrderComment {
                order_id: order.id,
                comment: format!("InPost Pay: płatność {payment_id} wpłynęła po anulowaniu zamówienia; wymaga zwrotu."),
            })
            .await?;
            update!(basket {
                payment_id: Some(payment_id.clone())
            })
            .await?;
            tracing::warn!(
                order = order.id,
                "InPost Pay payment authorized after the order was canceled"
            );
        } else if status != Order::STATUS_PENDING_PAYMENT {
            return Ok(Err(Refusal::conflict(
                "ORDER_STATE",
                "The order no longer awaits payment.",
            )));
        } else {
            pay(&mut order, &payment_id, data).await?;
            update!(basket {
                payment_id: Some(payment_id.clone())
            })
            .await?;
            InPostPayOrderPaid {
                order_id: order.id,
                payment_id,
            }
            .dispatch()
            .await?;
        }

        let canceled =
            Order::find(order.id).await?.and_then(|order| order.status).as_deref() == Some(Order::STATUS_CANCELED);
        return Ok(Ok(if canceled { CANCELED } else { PAID }.to_owned()));
    }

    if data.order_status.as_deref() == Some("ORDER_REJECTED") {
        if basket.payment_id.is_some() {
            return Ok(Err(Refusal::conflict("ORDER_PAID", "A paid order cannot be rejected.")));
        }
        if status != Order::STATUS_CANCELED && !orders::cancel(&order).await? {
            return Ok(Err(Refusal::conflict("ORDER_STATE", "The order cannot be canceled.")));
        }
        tracing::info!(order = order.id, "InPost Pay order rejected and canceled");

        return Ok(Ok(CANCELED.to_owned()));
    }

    let current = basket
        .receipt
        .as_ref()
        .and_then(|receipt| receipt["order_details"]["order_merchant_status_description"].as_str())
        .unwrap_or(AWAITING_PAYMENT)
        .to_owned();

    Ok(Ok(current))
}

/// Invoices the order in full and records InPost's payment against the invoice.
async fn pay(order: &mut Order, payment_id: &str, data: &EventData) -> laravel::Result<()> {
    let items: Vec<OrderItem> = order.items().get().await?;
    let items: Vec<(u32, i32)> = items
        .iter()
        .filter(|item| item.qty_to_invoice() > 0)
        .map(|item| (item.id, item.qty_to_invoice()))
        .collect();

    let invoice = invoices::create(
        NewInvoice {
            order_id: order.id,
            invoice: NewInvoiceItems { items },
        },
        None,
        None,
    )
    .await?;

    create!(OrderTransaction {
        transaction_id: payment_id.to_owned(),
        status: Some("paid".to_owned()),
        r#type: data.payment_type.clone().or_else(|| Some(PAYMENT_METHOD.to_owned())),
        payment_method: Some(PAYMENT_METHOD.to_owned()),
        order_id: order.id,
        invoice_id: invoice.id,
        amount: order.base_grand_total.clone(),
        data: Some(json!({ "payment_reference": data.payment_reference })),
    })
    .await?;

    update!(order {
        status: Some(Order::STATUS_PROCESSING.to_owned())
    })
    .await?;
    tracing::info!(order = order.id, invoice = invoice.id, "InPost Pay payment authorized");

    Ok(())
}

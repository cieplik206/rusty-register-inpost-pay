//! Keeps InPost's copy of a bound basket in step with the shop cart, lets go of baskets whose
//! cart is gone or ordered in the shop, and keeps the regular checkout from ordering a cart
//! InPost Pay already ordered.

use laravel::event::{Event, listener};
use laravel::model::update;
use laravel::queue::{Queueable, job};
use laravel::str::Uuid;
use ring::digest::{SHA256, digest};
use rusty_register::checkout::events::{CartDestroyed, CartTotalsCollected};
use rusty_register::events::{OrderSaved, OrderSaving};
use rusty_register::models::checkout::Cart as CartModel;

use crate::basket::{self, Quote};
use crate::config::InPostPay;
use crate::models::Basket;
use crate::operator;

fn is_active() -> bool {
    laravel::config().section::<InPostPay>().is_active()
}

/// The fingerprint of what InPost was last shown, without the delivery date that moves daily.
pub fn fingerprint(quote: &Quote, config: &InPostPay) -> String {
    let shown = serde_json::json!({ "quote": quote, "consents": config.all_consents() });

    hex::encode(digest(&SHA256, shown.to_string().as_bytes()).as_ref())
}

async fn bound_basket(cart_id: u32) -> laravel::Result<Option<Basket>> {
    Basket::query()
        .filter(Basket::cart_id.eq(cart_id))
        .filter(Basket::bound.eq(true))
        .filter(Basket::order_id.is_null())
        .first()
        .await
}

/// A cart total changed after commit: push the basket to InPost if the app holds it.
#[listener]
pub async fn cart_totals_collected(event: Event<CartTotalsCollected>) -> laravel::Result<()> {
    if !is_active() {
        return Ok(());
    }
    if let Some(basket) = bound_basket(event.cart.id).await? {
        SyncBasket {
            basket_id: basket.id.to_string(),
        }
        .dispatch()
        .await?;
    }

    Ok(())
}

#[listener]
pub async fn cart_destroyed(event: Event<CartDestroyed>) -> laravel::Result<()> {
    unbind_cart(event.cart_id).await
}

/// The regular checkout ordered the cart: the app's basket can no longer be ordered.
#[listener]
pub async fn order_saved(event: Event<OrderSaved>) -> laravel::Result<()> {
    match event.order.cart_id.and_then(|cart_id| u32::try_from(cart_id).ok()) {
        Some(cart_id) => unbind_cart(cart_id).await,
        None => Ok(()),
    }
}

async fn unbind_cart(cart_id: u32) -> laravel::Result<()> {
    if !is_active() {
        return Ok(());
    }
    if let Some(basket) = bound_basket(cart_id).await? {
        UnbindBasket {
            basket_id: basket.id.to_string(),
        }
        .dispatch()
        .await?;
    }

    Ok(())
}

/// Inside the transaction of every order the core creates: waits for the cart's basket row,
/// which InPost Pay's placement holds while it orders the cart, and refuses a second order of a
/// cart InPost Pay already ordered.
#[listener(at_dispatch)]
pub async fn guard_cart_order(event: Event<OrderSaving>) -> laravel::Result<()> {
    let Some(cart_id) = event.data["cart_id"].as_u64().and_then(|id| u32::try_from(id).ok()) else {
        return Ok(());
    };
    let basket = Basket::query()
        .filter(Basket::cart_id.eq(cart_id))
        .lock_for_update()
        .first()
        .await?;

    // A checkout that read the cart before InPost Pay ordered it gets an answer, not a failure.
    match basket.and_then(|basket| basket.order_id) {
        Some(_) => Err(laravel::abort_with(
            409,
            "This cart was already ordered through InPost Pay.",
        )),
        None => Ok(()),
    }
}

#[derive(Queueable)]
pub struct SyncBasket {
    pub basket_id: String,
}

#[job]
impl SyncBasket {
    async fn handle(self) -> laravel::Result<()> {
        let config = laravel::config().section::<InPostPay>().clone();
        let Ok(id) = self.basket_id.parse::<Uuid>() else {
            return Ok(());
        };
        let Some(mut basket) = Basket::find(id).await? else {
            return Ok(());
        };
        if !config.is_active() || !basket.bound || basket.order_id.is_some() {
            return Ok(());
        }
        let Some(cart) = CartModel::find(basket.cart_id).await? else {
            return Ok(());
        };
        let Ok(quote) = basket::quote(&cart, &config).await? else {
            return Ok(());
        };

        let (config, _) = crate::documents::for_cart(cart.id, &config).await?;
        let fingerprint = fingerprint(&quote, &config);
        if basket.synced_hash.as_deref() == Some(fingerprint.as_str()) {
            return Ok(());
        }

        operator::update_basket(basket.id, &quote.details(&config)).await?;
        update!(basket {
            synced_hash: Some(fingerprint)
        })
        .await?;
        tracing::info!(basket = %basket.id, "InPost Pay basket updated");

        Ok(())
    }
}

#[derive(Queueable)]
pub struct UnbindBasket {
    pub basket_id: String,
}

#[job]
impl UnbindBasket {
    async fn handle(self) -> laravel::Result<()> {
        let Ok(id) = self.basket_id.parse::<Uuid>() else {
            return Ok(());
        };
        let Some(mut basket) = Basket::find(id).await? else {
            return Ok(());
        };
        if !basket.bound || basket.order_id.is_some() {
            return Ok(());
        }

        operator::unbind(basket.id).await?;
        update!(basket {
            bound: false,
            synced_hash: None::<String>
        })
        .await?;
        tracing::info!(basket = %basket.id, "InPost Pay basket unbound");

        Ok(())
    }
}

use laravel::prelude::*;
use laravel::str::Uuid;
use rusty_register::support::routes;

use super::binding_key::SESSION_BASKET;
use crate::config::InPostPay;
use crate::models::Basket;

/// The query the success page carries when it shows an InPost Pay order.
pub const SUCCESS_MARKER: &str = "inpost_pay=1";

async fn ordered_basket(session: &Session) -> laravel::Result<Option<Basket>> {
    let Some(id) = session
        .get::<String>(SESSION_BASKET)
        .and_then(|id| id.parse::<Uuid>().ok())
    else {
        return Ok(None);
    };

    Ok(Basket::find(id).await?.filter(|basket| basket.order_id.is_some()))
}

/// Where this browser goes once the app placed its basket's order.
pub async fn ordered_url(session: &Session) -> laravel::Result<Option<String>> {
    Ok(match ordered_basket(session).await? {
        Some(_) => Some(route!(show)?),
        None => None,
    })
}

/// `GET /inpost-pay/finish`: the shop's success page for the order this browser's basket became
/// in the app, or the cart while there is none. Only the browser that bound the basket gets it.
pub async fn show(session: Session) -> laravel::Result<Response> {
    if !laravel::config().section::<InPostPay>().is_active() {
        laravel::abort!(404);
    }

    let Some(basket) = ordered_basket(&session).await? else {
        return Ok(routes::redirect("shop.checkout.cart.index")?.into_response());
    };
    session.flash("order_id", basket.order_id);
    tracing::info!(basket = %basket.id, order = ?basket.order_id, "InPost Pay customer returned to the shop");

    let success = routes::url("shop.checkout.onepage.success", vec![])?;

    Ok(Redirect::to(format!("{success}?{SUCCESS_MARKER}")).into_response())
}

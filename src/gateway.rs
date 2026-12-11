//! `inpost_pay` in the core's payment method registry, so the cart's payment and the order carry
//! the method's code and title. Checkout never offers it: an InPost Pay purchase starts from the
//! widget and the order is placed by InPost's `POST /v1/izi/order`.

use laravel::prelude::*;
use rusty_register::checkout::cart::Cart;
use rusty_register::models::sales::Order;
use rusty_register::payment::gateways::{Gateway, GatewayFuture, Listing};

use crate::http::finish;
use crate::placement::PAYMENT_METHOD;

pub const TITLE: &str = "InPost Pay";

pub struct InPostPayGateway;

impl Gateway for InPostPayGateway {
    fn code(&self) -> &str {
        PAYMENT_METHOD
    }

    fn is_available<'a>(&'a self, _cart: &'a Cart) -> GatewayFuture<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    fn listing(&self) -> GatewayFuture<'_, Listing> {
        Box::pin(async {
            Ok(Listing {
                title: TITLE.to_owned(),
                ..Listing::default()
            })
        })
    }

    fn checkout_redirect<'a>(&'a self, _order: &'a Order) -> GatewayFuture<'a, String> {
        Box::pin(async { route!(finish::show) })
    }
}

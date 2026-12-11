//! Widget 2.0 on the storefront: the button in the cart summary and the thank-you widget on the
//! success page of an InPost Pay order, added through the theme's render events so no core
//! template is replaced.

use std::sync::Once;

use laravel::prelude::*;
use laravel::url;
use rusty_register::support::core;
use rusty_register::support::theme::{RenderTemplate, listen_render};
use serde_json::json;

use crate::basket::CURRENCY;
use crate::config::InPostPay;
use crate::http::finish::{self, SUCCESS_MARKER};

/// The theme's render listeners live as long as the process, so they are added once.
static LISTENERS: Once = Once::new();

pub fn listen() {
    LISTENERS.call_once(|| {
        listen_render("bagisto.shop.checkout.cart.summary.proceed_to_checkout.after", |_| {
            cart_page()
                .map(|_| {
                    vec![RenderTemplate::Html(
                        r#"<div class="mt-4 w-full" data-inpost-pay><inpost-izi-button variation="primary" binding_place="BASKET_SUMMARY"></inpost-izi-button></div>"#.to_owned(),
                    )]
                })
                .unwrap_or_default()
        });
        listen_render("bagisto.shop.checkout.cart.header.after", |_| {
            cart_page()
                .map(|config| vec![RenderTemplate::Html(scripts(&config, false))])
                .unwrap_or_default()
        });
        listen_render("bagisto.shop.checkout.success.continue-shopping.after", |_| {
            thank_you_page()
                .map(|config| {
                    vec![RenderTemplate::Html(format!(
                        "<inpost-thank-you></inpost-thank-you>{}",
                        scripts(&config, true)
                    ))]
                })
                .unwrap_or_default()
        });
    });
}

fn active() -> Option<InPostPay> {
    let config = laravel::config().section::<InPostPay>().clone();

    config.is_active().then_some(config)
}

fn cart_page() -> Option<InPostPay> {
    let core = core::try_current()?;

    (core.current_currency_code() == CURRENCY).then(active).flatten()
}

fn thank_you_page() -> Option<InPostPay> {
    let core = core::try_current()?;
    let (key, _) = SUCCESS_MARKER.split_once('=')?;

    core.request().query.contains_key(key).then(active).flatten()
}

fn scripts(config: &InPostPay, thank_you: bool) -> String {
    let settings = json!({
        "merchantClientId": config.merchant_client_id,
        "apiBaseUrl": config.widget_api_url(),
        "language": "pl",
        "keyUrl": route!(crate::http::binding_key::store).unwrap_or_default(),
        "finishUrl": route!(finish::show).unwrap_or_default(),
        "thankYou": thank_you,
    })
    .to_string()
    .replace('<', "\\u003c");

    format!(
        r#"<script type="application/json" id="inpost-pay-settings">{settings}</script><script src="{library}" defer></script><script src="{bootstrap}" defer></script>"#,
        library = attribute(config.widget_script_url()),
        bootstrap = attribute(&url::vendor_asset("inpost-pay", "widget.js")),
    )
}

fn attribute(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;")
}

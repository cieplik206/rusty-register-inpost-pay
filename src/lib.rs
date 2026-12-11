//! InPost Pay (Basket App, Widget 2.0) for Rusty Register stores.
//!
//! Register [`InPostPayServiceProvider`] after the core's provider. It adds the Merchant API
//! InPost calls, the widget on the cart and success pages, the plugin's tables and the
//! listeners that keep InPost's basket in step with the cart. It stays off until configured;
//! see the README.

// The core's checkout futures nest deeper than rustc's default layout query depth.
#![recursion_limit = "256"]

pub mod basket;
pub mod config;
mod documents;
pub mod gateway;
pub mod http;
pub mod models;
pub mod money;
pub mod operator;
pub mod payment;
pub mod placement;
pub mod refusal;
pub mod signature;
pub mod sync;
mod widget;

use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

pub use config::{Consent, DeliveryType, InPostPay, Requirement};
pub use payment::InPostPayOrderPaid;
pub use placement::InPostPayOrderPlaced;

laravel::db::migrations!(fn migrations = "database/migrations");

pub struct InPostPayServiceProvider;

impl ServiceProvider for InPostPayServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        app.migrations().add(migrations());
        rusty_register::payment::gateways::register(app, Arc::new(gateway::InPostPayGateway));

        let prefix = app.config().section::<InPostPay>().merchant_api_prefix.clone();
        app.routing()
            .routes(move |route| http::merchant_routes(route, &prefix))
            .web(http::shop_routes)
            .assets("inpost-pay", laravel::embed!("public"));

        widget::listen();
    }
}

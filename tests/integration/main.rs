//! The plugin through its provider, the core and PostgreSQL, with InPost faked at the
//! HTTP client.

#![recursion_limit = "256"]

use laravel::foundation::ApplicationBuilder;
use rusty_register_inpost_pay::InPostPayServiceProvider;

mod binding;
mod payment;
mod placement;
mod signing_keys;
mod support;

/// The core's test application with only this plugin added.
pub fn host() -> ApplicationBuilder {
    let database = std::env::var("TEST_DATABASE_URL")
        .unwrap_or_else(|_| String::from("postgres://postgres@127.0.0.1:5432/inpost_pay_testing"));

    rusty_register::testing::configure()
        .with_providers(|providers| {
            providers.add(InPostPayServiceProvider);
        })
        .with_env("DATABASE_URL", database)
}

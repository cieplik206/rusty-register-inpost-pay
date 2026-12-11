//! A shop on Rusty Register with InPost Pay: the core's provider, then the plugin's.

#![recursion_limit = "256"]

pub mod testing;

use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use rusty_register::RustyRegisterServiceProvider;
use rusty_register_inpost_pay::InPostPayServiceProvider;

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_providers(|providers| {
            providers.add(RustyRegisterServiceProvider);
            providers.add(InPostPayServiceProvider);
        })
        .with_seeders(|seeders, _| {
            seeders.discover("rusty_register");
        })
        .with_routing(|routing, _| {
            routing.channels(rusty_register::channels).health("/up");
        })
}

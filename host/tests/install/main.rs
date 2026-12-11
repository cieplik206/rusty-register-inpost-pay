//! The installed shop: the core and only this plugin, with its published views, migrated
//! from an empty database.

#![recursion_limit = "256"]

use laravel::foundation::ApplicationBuilder;

mod purchase;
mod race;
mod support;

pub fn host() -> ApplicationBuilder {
    app::testing::configure()
}

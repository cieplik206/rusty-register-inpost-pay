use laravel::foundation::ApplicationBuilder;

/// The shop's test application: its published views, a database refreshed per test and seeded
/// once with the store.
pub fn configure() -> ApplicationBuilder {
    base().refresh_database().seed_once(rusty_register::seeders::bagisto)
}

/// The shop in the testing environment, on `TEST_DATABASE_URL` and its own rows.
pub fn base() -> ApplicationBuilder {
    let database = std::env::var("TEST_DATABASE_URL")
        .unwrap_or_else(|_| String::from("postgres://postgres@127.0.0.1:5432/inpost_pay_host_testing"));

    crate::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DATABASE_URL", database)
        .with_envs([
            ("APP_DEBUG", "true"),
            ("CACHE_STORE", "memory"),
            ("MAIL_MAILER", "log"),
            ("QUEUE_CONNECTION", "sync"),
            ("SEARCH_ENGINE", "database"),
            ("SESSION_DRIVER", "memory"),
            ("BROADCAST_CONNECTION", "discard"),
        ])
}

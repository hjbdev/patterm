//! `#[laravel::test]` calls `app::testing::create`.
use laravel::Application;
use laravel::foundation::ApplicationBuilder;

pub fn create() -> Application {
    configure().create()
}

pub fn configure() -> ApplicationBuilder {
    crate::configure().for_testing(env!("CARGO_MANIFEST_DIR")).with_envs([("APP_ENV", "testing"), ("CACHE_STORE", "memory"), ("SESSION_DRIVER", "memory"), ("QUEUE_CONNECTION", "sync")])
}

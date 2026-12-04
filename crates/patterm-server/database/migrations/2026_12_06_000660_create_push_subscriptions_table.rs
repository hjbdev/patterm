//! Web Push subscriptions, as the TypeScript schema has them (migration
//! 023), except `auth`: the authentication secret is sealed by the vault
//! under `push_subscriptions/<id>/auth`, since with the endpoint it lets
//! anyone push to the device. The importer seals TypeScript's plain values.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table push_subscriptions (
            id text primary key,
            endpoint text not null unique,
            p256dh text not null,
            auth blob not null,
            label text not null default '',
            created_at text not null,
            last_success_at text,
            failure_count integer not null default 0
        ) strict",
    )
    .statement()
    .await?;
    Ok(())
}

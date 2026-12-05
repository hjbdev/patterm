use laravel::db::AnyTransaction;

/// Browser sign-in sessions, managed by Laravel's `database` session driver.
/// The name avoids the imported `sessions` table, which holds Patterm agents,
/// not browsers. The row only stores the session payload and its identity;
/// the password itself stays in `server-access.json`. `last_activity` is an
/// RFC 3339 instant, as Laravel's SQLite driver writes it.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table owner_sessions (
            id text primary key,
            user_id text,
            ip_address text,
            user_agent text,
            payload text not null,
            last_activity text not null
        ) strict",
    )
    .statement()
    .await?;
    tx.query(
        "create index owner_sessions_last_activity on owner_sessions (last_activity)",
    )
    .statement()
    .await?;
    Ok(())
}

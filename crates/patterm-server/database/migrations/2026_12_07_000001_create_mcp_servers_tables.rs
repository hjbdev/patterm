use laravel::db::AnyTransaction;

/// The user's external MCP servers, which reach every harness, and their
/// OAuth state, in the TypeScript server's final shape (migrations 025 and
/// 072) so the importer copies rows unchanged. JSON columns may hold
/// secrets (environment, headers, client secret, tokens).
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table mcp_servers (
            id text primary key,
            name text not null unique,
            transport text not null check (transport in ('stdio', 'http')),
            command text,
            args text not null default '[]',
            env text not null default '{}',
            url text,
            headers text not null default '{}',
            auth text not null default 'none' check (auth in ('none', 'oauth')),
            oauth_client_id text,
            oauth_client_secret text,
            oauth_scopes text,
            -- Kept for the importer; every enabled server reaches every harness.
            harnesses text not null default '[\"claude\",\"codex\",\"opencode\",\"amp\"]',
            enabled integer not null default 1,
            created_at text not null,
            updated_at text not null,
            delivery text not null default 'codemode' check (delivery in ('codemode', 'direct'))
        ) strict",
    )
    .statement()
    .await?;
    // Tokens belong to one server entry, not its URL, so two entries for the
    // same service can sign in to different accounts.
    tx.query(
        "create table mcp_server_credentials (
            server_id text primary key references mcp_servers(id) on delete cascade,
            redirect_uri text,
            client_information text,
            tokens text,
            discovery_state text,
            updated_at text not null
        ) strict",
    )
    .statement()
    .await?;
    Ok(())
}

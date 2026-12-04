use laravel::db::AnyTransaction;

/// MCP servers' secrets, sealed by the vault (CONVENTIONS, "Sealed
/// values"): `mcp_servers.env`, `.headers` and `.oauth_client_secret`, and
/// every `mcp_server_credentials` value but the redirect URI, become BLOBs.
/// A null `env` or `headers` is an empty map, so a server without secrets
/// needs no vault key.
///
/// The M8 importer seals TypeScript's rows. A Rust install from before
/// this migration holding secrets in plain text is refused, never wiped:
/// the migration can't reach the vault, and dropping them would lose a
/// sign-in or a server's environment without saying so.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    let plaintext: Option<i64> = tx
        .query(
            "select (select count(*) from mcp_servers
                       where env <> '{}' or headers <> '{}' or oauth_client_secret is not null)
                  + (select count(*) from mcp_server_credentials)",
        )
        .scalar()
        .await?;
    let plaintext = plaintext.unwrap_or(0);
    if plaintext > 0 {
        return Err(laravel::Error::msg(format!(
            "{plaintext} MCP server rows hold secrets in plain text from an earlier Rust build. \
             Remove those servers from app.db, or import the data directory again with \
             `patterm-server import`, which seals them."
        )));
    }
    for statement in [
        "drop table mcp_server_credentials",
        "create table mcp_servers_sealed (
            id text primary key,
            name text not null unique,
            transport text not null check (transport in ('stdio', 'http')),
            command text,
            args text not null default '[]',
            env blob,
            url text,
            headers blob,
            auth text not null default 'none' check (auth in ('none', 'oauth')),
            oauth_client_id text,
            oauth_client_secret blob,
            oauth_scopes text,
            -- Kept for the importer; every enabled server reaches every harness.
            harnesses text not null default '[\"claude\",\"codex\",\"opencode\",\"amp\"]',
            enabled integer not null default 1,
            created_at text not null,
            updated_at text not null,
            delivery text not null default 'codemode' check (delivery in ('codemode', 'direct'))
        ) strict",
        "insert into mcp_servers_sealed
           (id, name, transport, command, args, env, url, headers, auth, oauth_client_id,
            oauth_client_secret, oauth_scopes, harnesses, enabled, created_at, updated_at, delivery)
         select id, name, transport, command, args, null, url, null, auth, oauth_client_id,
            null, oauth_scopes, harnesses, enabled, created_at, updated_at, delivery
         from mcp_servers",
        "drop table mcp_servers",
        "alter table mcp_servers_sealed rename to mcp_servers",
        // Tokens belong to one server entry, not its URL, so two entries for
        // the same service can sign in to different accounts.
        "create table mcp_server_credentials (
            server_id text primary key references mcp_servers(id) on delete cascade,
            redirect_uri text,
            client_information blob,
            tokens blob,
            discovery_state blob,
            updated_at text not null
        ) strict",
    ] {
        tx.query(statement).statement().await?;
    }
    Ok(())
}

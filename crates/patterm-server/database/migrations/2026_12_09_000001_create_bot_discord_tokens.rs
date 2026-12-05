use laravel::db::AnyTransaction;

/// Each bot's Discord token, sealed by the vault under
/// `bot_discord_tokens/<bot_id>/token`. The plaintext `discord-tokens.json`
/// the TypeScript server kept is only an import source; the Rust server
/// never writes or reads it.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table bot_discord_tokens (
            bot_id text primary key,
            token blob not null,
            updated_at text not null
        ) strict",
    )
    .statement()
    .await?;
    Ok(())
}

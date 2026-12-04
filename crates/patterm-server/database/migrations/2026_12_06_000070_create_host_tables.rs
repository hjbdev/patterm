use laravel::db::AnyTransaction;

/// This host's identity and its paired hosts, as the TypeScript server's
/// `2026_10_06_000041_add_hosts` made them, made STRICT.
///
/// - `host_identity`: one row. The ID never changes; the name is the
///   owner's label and the prefix of addresses such as `workstation:process_7`.
/// - `paired_hosts`: hosts this one dials, with the credential each issued.
///   Unlike TypeScript's text column, `credential` is sealed by the vault
///   with AAD `paired_hosts/<host_id>/credential`.
/// - `peer_grants`: hosts that dial this one. Only the lower-case SHA-256
///   hex of each credential is kept; revoked grants stay for the record.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table host_identity (
            singleton integer primary key check (singleton = 1),
            host_id text not null,
            name text not null,
            created_at text not null,
            updated_at text not null
        ) strict",
    )
    .statement()
    .await?;
    tx.query(
        "create table paired_hosts (
            host_id text primary key,
            name text not null,
            url text not null,
            credential blob not null,
            show_agents integer not null default 1,
            created_at text not null,
            updated_at text not null,
            last_connected_at text,
            last_error text
        ) strict",
    )
    .statement()
    .await?;
    tx.query(
        "create table peer_grants (
            id text primary key,
            host_id text not null,
            name text not null,
            token_hash text not null unique,
            show_agents integer not null default 1,
            created_at text not null,
            last_used_at text,
            revoked_at text
        ) strict",
    )
    .statement()
    .await?;
    tx.query("create index peer_grants_host_idx on peer_grants(host_id) where revoked_at is null")
        .statement()
        .await?;
    Ok(())
}

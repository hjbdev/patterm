use laravel::db::AnyTransaction;

/// Usage that history.db doesn't hold: the newest quota window each harness
/// reported through an Integrated session, each change in a window's usage
/// (kept about five weeks, for pace and attribution), and the tokens auto
/// summaries spent. Schemas as in the TypeScript server.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table harness_rate_limits (
            harness text not null,
            label text not null,
            used_percent real not null,
            resets_at text,
            observed_at text not null,
            primary key (harness, label)
        )",
    )
    .statement()
    .await?;
    tx.query(
        "create table harness_rate_limit_readings (
            harness text not null,
            label text not null,
            used_percent real not null,
            observed_at text not null,
            primary key (harness, label, observed_at)
        )",
    )
    .statement()
    .await?;
    tx.query(
        "create table auto_summary_usage (
            id integer primary key,
            project_id text references projects(id) on delete set null,
            provider text not null,
            model text not null,
            occurred_at text not null,
            input_tokens integer not null,
            cache_read_tokens integer not null,
            cache_write_tokens integer not null,
            cache_write_1h_tokens integer not null,
            output_tokens integer not null,
            reasoning_tokens integer not null,
            cost_usd real
        )",
    )
    .statement()
    .await?;
    tx.query("create index auto_summary_usage_occurred_at on auto_summary_usage(occurred_at)")
        .statement()
        .await?;
    Ok(())
}

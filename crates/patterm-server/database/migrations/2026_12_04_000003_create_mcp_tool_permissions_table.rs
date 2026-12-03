use laravel::db::AnyTransaction;

/// The owner's saved code-mode policy for a tool, by MCP server (`patterm`
/// for Patterm's own) and tool name. A tool without a row has its default.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table mcp_tool_permissions (
            server_key text not null,
            tool_name text not null,
            policy text not null check (policy in ('allow', 'ask', 'deny')),
            updated_at text not null,
            primary key (server_key, tool_name)
        ) strict",
    )
    .statement()
    .await?;
    Ok(())
}

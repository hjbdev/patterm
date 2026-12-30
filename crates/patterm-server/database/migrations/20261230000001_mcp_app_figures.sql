-- Sandboxed HTML MCP Apps captured when an external MCP tool with
-- `_meta.ui.resourceUri` runs while figures are enabled. Native Rune figures
-- remain in `native_figures` and `native_figure_templates`.

create table mcp_app_figures (
    sha256 text primary key,
    payload_json text not null,
    created_at text not null
) strict;

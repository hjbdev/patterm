import type { Migration } from '../../app/Database/Migration';

export default {
  name: '2026_11_29_000072_add_mcp_code_mode',
  up(schema) {
    schema.sql("alter table mcp_servers add column delivery text not null default 'codemode' check (delivery in ('codemode', 'direct'))");
    schema.sql(`create table if not exists mcp_tool_permissions (
      server_key text not null,
      tool_name text not null,
      policy text not null check (policy in ('allow', 'ask', 'deny')),
      updated_at text not null,
      primary key (server_key, tool_name)
    )`);
  },
  down(schema) {
    schema.sql('drop table if exists mcp_tool_permissions');
    schema.sql('alter table mcp_servers drop column delivery');
  }
} satisfies Migration;

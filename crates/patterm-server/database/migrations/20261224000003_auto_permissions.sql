-- Forward-only decision log for built-in Patterm Auto mode (central permission approver).
-- Pruned in application code to at most 2,000 rows and 14 days.
create table if not exists auto_permission_decisions (
  id text primary key,
  created_at text not null,
  process_id text not null,
  session_id text,
  harness text not null,
  request_id text not null,
  mode text not null,
  decision text not null,
  reason text not null,
  source text not null,
  action_summary text not null,
  tool_kind text,
  latency_ms integer,
  probabilities_json text,
  user_reply text,
  user_replied_at text
);

create index if not exists idx_auto_permission_decisions_created_at
  on auto_permission_decisions(created_at desc);

create index if not exists idx_auto_permission_decisions_process_request
  on auto_permission_decisions(process_id, request_id, created_at desc);

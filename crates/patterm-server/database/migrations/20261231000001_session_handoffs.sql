-- Cross-harness session handoff lineage and divider metadata.
alter table sessions add column handoff_from_session_id text;
alter table sessions add column handoff_from_conversation_id text;
alter table sessions add column handoff_meta text;

create index if not exists idx_sessions_handoff_from_session
  on sessions(handoff_from_session_id);
create index if not exists idx_sessions_handoff_from_conversation
  on sessions(handoff_from_conversation_id);

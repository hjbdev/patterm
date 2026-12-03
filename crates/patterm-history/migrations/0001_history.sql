-- The history database: imported agent conversations, their usage and
-- embeddings, and a keyword index over them.
--
-- Message payloads (text, metadata and both tool summaries) are zstd frames
-- made with a trained dictionary, or plain text when that would not be
-- smaller. history_text(value, dict_id) reads either; every connection
-- registers it.

-- Rows name their dictionary, so an ID always means the same bytes.
create table history_dictionaries (
  id integer primary key autoincrement,
  dictionary blob not null,
  created_at text not null
);
create trigger history_dictionaries_immutable before update on history_dictionaries begin
  select raise(abort, 'history dictionaries are immutable');
end;

create table conversation_import_batches (
  id text primary key,
  trigger text not null,
  provider text,
  source_id text,
  project_id text,
  started_at text not null,
  finished_at text,
  status text not null,
  files_seen integer not null default 0,
  files_imported integer not null default 0,
  conversations_imported integer not null default 0,
  messages_imported integer not null default 0,
  skipped_count integer not null default 0,
  error_count integer not null default 0
);

create table conversation_import_files (
  id text primary key,
  source_id text,
  batch_id text,
  provider text not null,
  path text not null,
  source_kind text not null,
  size_bytes integer,
  mtime_ms integer,
  content_hash text,
  parser_version text not null,
  status text not null,
  warning text,
  error text,
  last_imported_at text,
  metadata text not null default '{}',
  unique(provider, path)
);
create index idx_conversation_import_files_source_state
  on conversation_import_files (source_id, status, parser_version, mtime_ms);

create table conversation_import_watermarks (
  id text primary key,
  source_id text not null,
  provider text not null,
  source_path text not null,
  parser_version text not null,
  watermark_kind text not null,
  value_ms integer,
  metadata text not null default '{}',
  last_batch_id text,
  created_at text not null,
  updated_at text not null,
  unique(source_id, watermark_kind)
);

create table conversation_deletions (
  id text primary key,
  provider text not null,
  provider_conversation_id text not null,
  source_file_id text,
  deleted_at text not null,
  reason text,
  unique(provider, provider_conversation_id)
);

-- doc_id is the conversation's keyword document. Headers and messages share
-- one rowid space in the index, so headers count up from 2^52 and messages
-- from 1. AUTOINCREMENT keeps both from reusing a deleted row's ID.
create table conversations (
  doc_id integer primary key autoincrement,
  id text not null unique,
  provider text not null,
  provider_conversation_id text,
  project_id text,
  session_id text,
  process_id text,
  worktree_id text,
  source_file_id text,
  title text,
  cwd text,
  provider_version text,
  started_at text,
  updated_at text,
  ended_at text,
  status text not null,
  link_confidence real,
  link_reason text,
  metadata text not null default '{}',
  created_at text not null,
  imported_at text not null,
  session_title text,
  -- The metadata's keys and values one per line, as the index reads them.
  search_metadata text not null default ''
);
insert into sqlite_sequence (name, seq) values ('conversations', 4503599627370496);
create unique index conversations_provider_external_unique
  on conversations(provider, provider_conversation_id) where provider_conversation_id is not null;
create index idx_conversations_project_updated on conversations(project_id, updated_at desc);
create index idx_conversations_session on conversations(session_id);
create index idx_conversations_source_file on conversations(source_file_id);

-- Payloads come last so reads of the other columns stay off overflow pages.
create table conversation_messages (
  doc_id integer primary key autoincrement,
  id text not null unique,
  conversation_id text not null references conversations(id) on delete cascade,
  provider_message_id text,
  parent_provider_message_id text,
  turn_id text,
  seq integer not null,
  role text not null,
  kind text not null,
  tool_name text,
  tool_status text,
  redaction_count integer not null default 0,
  token_count integer,
  provider_created_at text,
  created_at text not null,
  -- Null until the database has a dictionary, when every payload is text.
  dict_id integer references history_dictionaries(id),
  text blob not null,
  tool_input_summary blob,
  tool_output_summary blob,
  metadata blob not null
);
-- The quiet-reply overlay's candidates; NO_REPLY is always stored as text.
create index idx_conversation_messages_quiet on conversation_messages(doc_id) where text = 'NO_REPLY';
create unique index conversation_messages_provider_unique
  on conversation_messages(conversation_id, provider_message_id) where provider_message_id is not null;
create unique index conversation_messages_seq_unique on conversation_messages(conversation_id, seq);
create index idx_conversation_messages_created on conversation_messages(provider_created_at);
create index idx_conversation_messages_tool on conversation_messages(tool_name);

-- What the keyword index holds for each header and message. Titles prefer
-- the session's title; message bodies include raw tool output. OpenCode
-- backing transcripts, kept only for their usage, are left out.
create view history_search_documents (rowid, kind, owner_id, conversation_id, project_id, title, body) as
select c.doc_id, 'conversation', c.id, c.id, c.project_id,
  coalesce(nullif(concat_ws(char(10), nullif(c.session_title, ''), nullif(c.title, '')), ''), c.provider || ' conversation'),
  concat_ws(char(10), nullif(c.provider, ''), nullif(c.provider_conversation_id, ''), nullif(c.cwd, ''),
    nullif(c.provider_version, ''), nullif(c.status, ''), nullif(c.link_reason, ''), nullif(c.search_metadata, ''))
from conversations c where c.link_reason is not 'opencode backing transcript'
union all
select m.doc_id, 'conversation_message', m.id, m.conversation_id, c.project_id,
  c.provider || ' ' || m.role || coalesce(': ' || nullif(coalesce(c.session_title, c.title), ''), ''),
  concat_ws(char(10), nullif(m.role, ''), nullif(m.kind, ''), nullif(history_text(m.text, m.dict_id), ''),
    nullif(m.tool_name, ''), nullif(m.tool_status, ''), nullif(history_text(m.tool_input_summary, m.dict_id), ''),
    nullif(history_text(m.tool_output_summary, m.dict_id), ''))
from conversation_messages m join conversations c on c.id = m.conversation_id
where c.link_reason is not 'opencode backing transcript';

-- The index keeps no copy of the text: snippets and integrity checks read
-- the view. Only the writer changes it, in the same transaction as the rows.
create virtual table conversation_history_fts using fts5(
  kind, owner_id, conversation_id unindexed, project_id unindexed, title, body,
  tokenize = 'porter unicode61',
  content = 'history_search_documents', content_rowid = 'rowid'
);

create table conversation_media (
  id integer primary key,
  conversation_id text not null references conversations(id) on delete cascade,
  message_seq integer,
  kind text not null,
  mime text not null,
  sha256 text not null,
  size_bytes integer not null,
  name text,
  occurred_at text,
  source_path text not null,
  locator text not null
);
create index idx_conversation_media_conversation on conversation_media(conversation_id);
create index idx_conversation_media_sha256 on conversation_media(sha256);

create table conversation_skill_uses (
  id integer primary key,
  conversation_id text not null references conversations(id) on delete cascade,
  provider text not null,
  skill text not null,
  invoked_by text not null,
  occurred_at text,
  subagent integer not null default 0
);
create index idx_conversation_skill_uses_conversation on conversation_skill_uses(conversation_id);
create index idx_conversation_skill_uses_occurred on conversation_skill_uses(occurred_at);

create table conversation_usage (
  id integer primary key,
  conversation_id text not null references conversations(id) on delete cascade,
  provider text not null,
  model text,
  occurred_at text,
  input_tokens integer not null default 0,
  cache_read_tokens integer not null default 0,
  cache_write_tokens integer not null default 0,
  cache_write_1h_tokens integer not null default 0,
  output_tokens integer not null default 0,
  reasoning_tokens integer not null default 0,
  cost_usd real,
  subagent integer not null default 0,
  claude_session_id text
);
create index idx_conversation_usage_conversation on conversation_usage(conversation_id);
create index idx_conversation_usage_occurred on conversation_usage(occurred_at);
create index idx_conversation_usage_claude_session on conversation_usage(claude_session_id) where claude_session_id is not null;

create table provider_rate_limits (
  provider text not null,
  limit_key text not null,
  label text not null,
  used_percent real not null,
  window_minutes integer,
  resets_at text,
  observed_at text not null,
  primary key (provider, limit_key)
);

create table provider_rate_limit_readings (
  provider text not null,
  label text not null,
  used_percent real not null,
  observed_at text not null,
  primary key (provider, label, observed_at)
);

create table summary_prose_sources (
  conversation_id text primary key references conversations(id) on delete cascade,
  revision integer not null,
  message_count integer not null,
  total_bytes integer not null,
  content_hash text not null
);
create table summary_prose (
  conversation_id text not null references conversations(id) on delete cascade,
  position integer not null,
  message_id text not null references conversation_messages(id) on delete cascade,
  label text not null,
  text_bytes integer not null,
  message_hash text not null,
  prefix_hash text not null,
  primary key (conversation_id, position)
);
create index idx_summary_prose_message on summary_prose(message_id);

create table history_embedding_queue (
  conversation_id text primary key,
  generation integer not null default 1,
  marked_at text not null default (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  attempts integer not null default 0,
  retry_after text,
  last_error text
);

-- Keyed by passage content, so a reimport that recreates message rows reuses
-- vectors without inference.
create table history_embedding_vectors (
  model_key text not null,
  content_hash text not null,
  vector blob not null,
  primary key (model_key, content_hash)
) without rowid;

create table history_embedding_passages (
  id integer primary key,
  conversation_id text not null references conversations(id) on delete cascade,
  message_id text not null references conversation_messages(id) on delete cascade,
  seq integer not null,
  chunk integer not null,
  model_key text not null,
  content_hash text not null
);
create index idx_history_embedding_passages_conversation on history_embedding_passages(conversation_id);
create index idx_history_embedding_passages_message on history_embedding_passages(message_id);
create index idx_history_embedding_passages_hash on history_embedding_passages(model_key, content_hash);

create table history_embedding_state (
  conversation_id text primary key references conversations(id) on delete cascade,
  model_key text not null,
  passage_count integer not null,
  indexed_at text not null
);

-- Message writes mark their conversation for re-embedding in the same
-- transaction.
create trigger history_embedding_message_insert after insert on conversation_messages begin
  insert into history_embedding_queue (conversation_id) values (new.conversation_id)
  on conflict(conversation_id) do update set generation = generation + 1,
    marked_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), attempts = 0, retry_after = null, last_error = null;
end;
create trigger history_embedding_message_delete after delete on conversation_messages begin
  insert into history_embedding_queue (conversation_id) values (old.conversation_id)
  on conflict(conversation_id) do update set generation = generation + 1,
    marked_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), attempts = 0, retry_after = null, last_error = null;
end;
create trigger history_embedding_message_update after update of text, role, kind, seq on conversation_messages begin
  insert into history_embedding_queue (conversation_id) values (new.conversation_id)
  on conflict(conversation_id) do update set generation = generation + 1,
    marked_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), attempts = 0, retry_after = null, last_error = null;
end;

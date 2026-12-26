-- Sandboxed agent workspaces (Sprites): immutable session placement,
-- write-only sealed provider tokens, persisted sandbox ownership/lifecycle,
-- anti-cascade guards against stranding undeleted Sprites, and explicit
-- change retrieval records.

alter table sessions add column placement text not null default 'local'
    check (placement in ('local', 'sandbox'));

alter table sessions add column sandbox_id text;

create index sessions_sandbox_id on sessions (sandbox_id)
    where sandbox_id is not null;

create trigger sessions_placement_immutable
before update of placement, sandbox_id on sessions
when old.placement != new.placement
  or (old.sandbox_id is not null and old.sandbox_id is not new.sandbox_id)
begin
    select raise(abort, 'session placement and sandbox_id are immutable');
end;

-- Write-only sealed sandbox provider credentials (e.g. 'sprites'), bound via
-- Vault::seal_field("sandbox_provider_tokens", provider, "token", plaintext).
create table sandbox_provider_tokens (
    provider text primary key,
    token blob not null,
    updated_at text not null
) strict;

-- Persisted sandbox workspace ownership and lifecycle state. Every remote
-- Sprite created by Patterm is recorded before or immediately upon creation
-- so restarts, failures, and cancellations never orphan remote resources.
--
-- Foreign keys intentionally use ON DELETE RESTRICT (project) and soft refs
-- (session/process) plus a BEFORE DELETE trigger so deleting a project,
-- session, or process can NEVER cascade-delete a record for an undeleted or
-- cleanup-unverified remote Sprite.
create table sandboxes (
    id text primary key,
    project_id text not null references projects(id) on delete restrict,
    session_id text not null,
    process_id text not null,
    worktree_id text references worktrees(id) on delete set null,
    harness text not null check (harness in ('codex', 'claude')),
    provider text not null default 'sprites' check (provider in ('sprites')),
    sprite_name text not null unique,
    sprite_id text,
    sprite_created integer not null default 0,
    state text not null check (state in (
        'provisioning', 'ready', 'cancelling', 'cancelled',
        'destroying', 'destroyed', 'failed'
    )),
    phase text not null check (phase in (
        'queued', 'creating-sprite', 'bootstrapping', 'syncing-source',
        'starting-agent', 'ready', 'cancelling', 'destroying',
        'destroyed', 'failed', 'cancelled'
    )),
    status_message text,
    error text,
    source_kind text not null check (source_kind in ('empty', 'git-bundle')),
    source_path text not null,
    base_commit text,
    remote_dir text not null,
    host_cwd text not null,
    remote_codex_bin text,
    remote_daemon_bin text,
    cleanup_verified integer not null default 0,
    cleanup_verified_at text,
    created_at text not null,
    ready_at text,
    destroyed_at text,
    updated_at text not null
) strict;

create index sandboxes_project_created on sandboxes (project_id, created_at desc);
create index sandboxes_session on sandboxes (session_id);
create index sandboxes_process on sandboxes (process_id);
create index sandboxes_state on sandboxes (state);

-- Never permit deleting a sandbox record while a remote Sprite was created
-- and its deletion has not been verified (404 confirmed).
create trigger sandboxes_prevent_unverified_delete
before delete on sandboxes
when old.sprite_created != 0 and (old.state != 'destroyed' or old.cleanup_verified = 0)
begin
    select raise(abort, 'cannot delete sandbox record before remote Sprite cleanup is verified');
end;

-- Explicit owner-triggered change retrievals captured from a sandbox.
create table sandbox_retrievals (
    id text primary key,
    sandbox_id text not null references sandboxes(id) on delete cascade,
    source_kind text not null check (source_kind in ('empty', 'git-bundle')),
    retrieved_at text not null,
    remote_head text,
    remote_branch text,
    base_commit text,
    changed_files_json text not null default '[]',
    patch_path text,
    patch_bytes integer not null default 0,
    patch_sha256 text,
    bundle_path text,
    bundle_bytes integer not null default 0,
    archive_path text,
    archive_bytes integer not null default 0,
    archive_sha256 text,
    clean_apply_verified integer
) strict;

create index sandbox_retrievals_sandbox on sandbox_retrievals (sandbox_id, retrieved_at desc);

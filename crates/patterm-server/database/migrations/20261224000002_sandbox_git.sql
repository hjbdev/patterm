-- Sandboxed Git bring-forward state: immutable assigned branch per Git-backed
-- sandbox (`patterm/sb-<id>`), host import/push/PR audit state, and captured
-- retrieval commit metadata + review-only publish request defaults.

alter table sandboxes add column assigned_branch text;
alter table sandboxes add column imported_commit text;
alter table sandboxes add column imported_retrieval_id text;
alter table sandboxes add column imported_at text;
alter table sandboxes add column pushed_commit text;
alter table sandboxes add column pushed_retrieval_id text;
alter table sandboxes add column pushed_at text;
alter table sandboxes add column pr_provider text;
alter table sandboxes add column pr_url text;
alter table sandboxes add column pr_number text;
alter table sandboxes add column pr_title text;
alter table sandboxes add column pr_base_branch text;
alter table sandboxes add column pr_head_branch text;
alter table sandboxes add column pr_commit_sha text;
alter table sandboxes add column pr_draft integer not null default 0;
alter table sandboxes add column pr_opened_at text;
alter table sandboxes add column pr_reference_id text;

-- Backfill pre-existing Git-backed sandbox rows with their deterministic
-- immutable assigned branch (`patterm/sb-<id_suffix>`).
update sandboxes
set assigned_branch = 'patterm/sb-' || case
    when id like 'sandbox_%' then substr(id, 9)
    else id
end
where source_kind = 'git-bundle' and assigned_branch is null;

create trigger sandboxes_assigned_branch_immutable
before update of assigned_branch on sandboxes
when old.assigned_branch is not null and old.assigned_branch is not new.assigned_branch
begin
    select raise(abort, 'sandbox assigned_branch is immutable');
end;

alter table sandbox_retrievals add column commit_count integer not null default 0;
alter table sandbox_retrievals add column commits_json text not null default '[]';
alter table sandbox_retrievals add column combined_patch_path text;
alter table sandbox_retrievals add column combined_patch_bytes integer not null default 0;
alter table sandbox_retrievals add column combined_patch_sha256 text;
alter table sandbox_retrievals add column base_is_ancestor integer not null default 1;
alter table sandbox_retrievals add column publish_request_json text;
alter table sandbox_retrievals add column publish_request_dismissed integer not null default 0;
alter table sandbox_retrievals add column publish_request_error text;

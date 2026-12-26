-- Preserve prompt texts queued during sandbox provisioning when provisioning
-- fails, is cancelled, or is interrupted by a restart, so the owner can copy
-- or restore them after reload with zero auto-replay.

alter table sandboxes add column failed_prompts_json text not null default '[]';

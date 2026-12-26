-- Preserve prompt texts queued during sandbox provisioning/operation when
-- provisioning fails, is cancelled, is interrupted by a restart, or the
-- sandbox is destroyed, keeping confirmed-unsent (`held`) prompts strictly
-- separate from delivery-unconfirmed (`unconfirmed`) prompts with zero
-- auto-replay.

alter table sandboxes add column failed_prompts_json text not null default '[]';
alter table sandboxes add column unconfirmed_prompts_json text not null default '[]';

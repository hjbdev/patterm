-- Bot Chat v2 (bot_messages) & Psychoscript Automations (automations, automation_runs).
-- Clean slate for bot_messages; existing routines & routine_runs are copied into
-- automations & automation_runs and disabled on the legacy routines table so
-- migrated jobs execute only once through the unified automations scheduler.

create table bot_messages (
    id text primary key,
    bot_id text not null,
    role text not null,
    channel text not null,
    text text not null default '',
    metadata text not null default '{}',
    session_id text,
    turn_started_at text,
    created_at text not null
) strict;

create index bot_messages_bot_timeline
    on bot_messages (bot_id, created_at desc, id desc);

create table automations (
    id text primary key,
    project_id text references projects(id) on delete cascade,
    name text not null,
    status text not null default 'active',
    trigger_json text not null,
    timezone text not null,
    expires_at text,
    action_type text not null,
    action_json text not null,
    target_json text not null,
    script_hash text,
    approved_capabilities text not null default '[]',
    state_json text,
    run_count integer not null default 0,
    consecutive_failures integer not null default 0,
    next_run_at text,
    last_run_at text,
    last_outcome text,
    last_output text,
    created_by_type text not null,
    created_by_id text,
    created_by_process_id text,
    created_by_remote_name text,
    created_by_remote_process_id text,
    created_at text not null,
    updated_at text not null
) strict;

create index automations_due
    on automations (status, next_run_at);

create table automation_runs (
    id text primary key,
    automation_id text not null references automations(id) on delete cascade,
    scheduled_for text not null,
    started_at text,
    reported_at text,
    finished_at text,
    duration_ms integer,
    project_id text,
    session_id text,
    process_id text,
    status text not null,
    outcome text,
    output text,
    state_changed integer not null default 0,
    report_status text,
    excerpt text,
    report text,
    created_at text not null
) strict;

create index automation_runs_automation
    on automation_runs (automation_id, scheduled_for desc);

create index automation_runs_process
    on automation_runs (process_id);

-- Migrate existing routines -> automations.
insert or ignore into automations (
    id,
    project_id,
    name,
    status,
    trigger_json,
    timezone,
    expires_at,
    action_type,
    action_json,
    target_json,
    script_hash,
    approved_capabilities,
    state_json,
    run_count,
    consecutive_failures,
    next_run_at,
    last_run_at,
    last_outcome,
    last_output,
    created_by_type,
    created_by_id,
    created_by_process_id,
    created_by_remote_name,
    created_by_remote_process_id,
    created_at,
    updated_at
)
select
    r.id,
    r.project_id,
    r.name,
    case
        when r.enabled != 0 then 'active'
        when r.run_at is not null and r.run_at != ''
            and exists(
                select 1 from routine_runs rr
                where rr.routine_id = r.id and rr.status in ('reported', 'failed', 'skipped')
            ) then 'done'
        else 'paused'
    end,
    case
        when r.run_at is not null and r.run_at != '' then
            json_object('type', 'at', 'at', r.run_at)
        else
            json_object(
                'type', 'cron',
                'cron',
                case
                    when length(r.time) = 5 and substr(r.time, 3, 1) = ':' then
                        cast(substr(r.time, 4, 2) as integer) || ' ' ||
                        cast(substr(r.time, 1, 2) as integer) || ' * * ' ||
                        coalesce(
                            nullif(
                                (select group_concat(value, ',') from json_each(r.days)),
                                ''
                            ),
                            '*'
                        )
                    else '0 9 * * *'
                end
            )
    end,
    r.timezone,
    null,
    'prompt',
    json_object('type', 'prompt', 'prompt', r.prompt),
    json_object(
        'type', 'spawn_agent',
        'harness', r.harness,
        'preset', r.preset,
        'model', r.model,
        'reasoning', r.reasoning,
        'service_tier', r.service_tier,
        'worktree_id', r.worktree_id,
        'delivery', r.delivery,
        'delivery_bot_id', r.delivery_bot_id
    ),
    null,
    '[]',
    null,
    (select count(*) from routine_runs rr where rr.routine_id = r.id),
    0,
    case when r.enabled != 0 then r.next_run_at else null end,
    (select max(coalesce(rr.started_at, rr.created_at)) from routine_runs rr where rr.routine_id = r.id),
    (
        select case rr.status
            when 'reported' then 'fired'
            when 'failed' then 'failed'
            when 'skipped' then 'skipped'
            else null
        end
        from routine_runs rr
        where rr.routine_id = r.id
        order by rr.scheduled_for desc, rr.created_at desc
        limit 1
    ),
    (
        select coalesce(rr.report, rr.excerpt)
        from routine_runs rr
        where rr.routine_id = r.id
        order by rr.scheduled_for desc, rr.created_at desc
        limit 1
    ),
    r.created_by_type,
    r.created_by_id,
    null,
    r.created_by_remote_name,
    r.created_by_remote_process_id,
    r.created_at,
    r.updated_at
from routines r;

insert or ignore into automation_runs (
    id,
    automation_id,
    scheduled_for,
    started_at,
    reported_at,
    finished_at,
    duration_ms,
    project_id,
    session_id,
    process_id,
    status,
    outcome,
    output,
    state_changed,
    report_status,
    excerpt,
    report,
    created_at
)
select
    rr.id,
    rr.routine_id,
    rr.scheduled_for,
    rr.started_at,
    rr.reported_at,
    rr.finished_at,
    null,
    rr.project_id,
    rr.session_id,
    rr.process_id,
    rr.status,
    case rr.status
        when 'reported' then 'fired'
        when 'failed' then 'failed'
        when 'skipped' then 'skipped'
        else null
    end,
    coalesce(rr.report, rr.excerpt),
    0,
    rr.report_status,
    rr.excerpt,
    rr.report,
    rr.created_at
from routine_runs rr
where exists(select 1 from automations a where a.id = rr.routine_id);

-- Prevent migrated routines from running again under the legacy table.
update routines set enabled = 0, next_run_at = null;

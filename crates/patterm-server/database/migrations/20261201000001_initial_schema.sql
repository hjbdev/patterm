-- Patterm initial SQLite schema (squashed baseline).

create table settings (
            key text primary key,
            value text not null,
            updated_at text not null
        ) strict;

create table projects (
            id text primary key,
            name text not null,
            path text not null,
            kind text not null default 'workspace',
            logo text,
            context_revision integer not null default 0,
            created_at text not null,
            updated_at text not null,
            snoozed_until text) strict;

create table worktrees (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            repo_path text not null,
            worktree_path text not null,
            branch text,
            created_by text not null,
            created_at text not null
        ) strict;

create index worktrees_project on worktrees (project_id, created_at);

create trigger context_revision_worktrees_insert after insert on worktrees begin
           update projects set context_revision = context_revision + 1 where id = new.project_id;
         end;

create trigger context_revision_worktrees_update after update on worktrees begin
           update projects set context_revision = context_revision + 1 where id = new.project_id;
         end;

create trigger context_revision_worktrees_delete after delete on worktrees begin
           update projects set context_revision = context_revision + 1 where id = old.project_id;
         end;

create table processes (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            parent_process_id text,
            kind text not null,
            name text not null,
            status text not null,
            activity text not null default 'idle',
            cwd text,
            argv text not null default '[]',
            pty_process_id text,
            auto_restart integer not null default 0,
            exited_at text,
            exit_code integer,
            created_at text not null,
            updated_at text not null,
            worktree_id text references worktrees(id) on delete set null, asking text, turn_started_at text, background_tasks integer not null default 0, close_requested_at text, close_request_summary text, goal_status text, cache_compaction text, cache_idle_since text, cache_compaction_notice text, status_label_id text, status_label_set_at text, status_label_set_by text, snoozed_at text, snooze_reminder text, auto_summary text, auto_summary_at text, auto_summary_provider text, auto_summary_model text, auto_summary_coverage text, auto_status text) strict;

create index processes_project on processes (project_id, status);

create index processes_parent on processes (parent_process_id);

create index processes_pty on processes (pty_process_id);

create table sessions (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            process_id text,
            harness text,
            session_role text not null,
            bot_id text,
            cwd text,
            worktree_id text,
            mcp_identity text,
            display_name text,
            auto_title text,
            last_title text,
            title text generated always as (coalesce(display_name, auto_title, last_title)) virtual,
            started_at text not null,
            exited_at text,
            exit_code integer,
            resume_id text, resume_status text not null default 'unknown', resumed_from_session_id text
           references sessions(id) on delete set null, interface_mode text not null default 'integrated'
           check (interface_mode in ('tui', 'integrated')), model text, reasoning text, service_tier text, title_set_by_user integer not null default 0, last_summary text, created_by_actor text, runtime_state text) strict;

create unique index sessions_mcp_identity_unique on sessions (mcp_identity)
         where mcp_identity is not null;

create index sessions_process_id on sessions (process_id);

create index sessions_project_started on sessions (project_id, started_at);

create index sessions_bot_id on sessions (bot_id, started_at);

create index sessions_resume_id on sessions (harness, resume_id)
           where resume_id is not null;

create table timeline_events (
    id text primary key,
    event_type text not null,
    project_id text references projects(id) on delete cascade,
    session_id text references sessions(id) on delete set null,
    process_id text references processes(id) on delete set null,
    actor_type text not null,
    actor_id text,
    metadata text not null default '{}',
    created_at text not null
) strict;

create table mcp_tool_permissions (
            server_key text not null,
            tool_name text not null,
            policy text not null check (policy in ('allow', 'ask', 'deny')),
            updated_at text not null,
            primary key (server_key, tool_name)
        ) strict;

create table session_worktrees (
            session_id text not null references sessions(id) on delete cascade,
            worktree_id text not null references worktrees(id) on delete cascade,
            created_at text not null,
            primary key (session_id, worktree_id)
        ) strict;

create index session_worktrees_worktree on session_worktrees (worktree_id);

create trigger context_revision_session_worktrees_insert after insert on session_worktrees begin
           update projects set context_revision = context_revision + 1
           where id = (select project_id from sessions where id = new.session_id);
         end;

create trigger context_revision_session_worktrees_update after update on session_worktrees begin
           update projects set context_revision = context_revision + 1
           where id = (select project_id from sessions where id = new.session_id);
         end;

create trigger context_revision_session_worktrees_delete after delete on session_worktrees begin
           update projects set context_revision = context_revision + 1
           where id = (select project_id from sessions where id = old.session_id);
         end;

create table runtime_timers (id text primary key, record text not null) strict;

create table integrated_submissions (
            process_id text not null,
            message_id text not null,
            payload_hash text not null,
            state text not null check (state in ('accepted', 'uncertain', 'forgotten')),
            result text,
            error text,
            created_at text not null,
            primary key (process_id, message_id)
        ) strict;

create index idx_integrated_submissions_process_created
           on integrated_submissions (process_id, created_at);

create table integrated_held_prompts (
            seq integer primary key autoincrement,
            process_id text not null,
            message_id text not null,
            payload text not null,
            payload_hash text,
            turn_kind text not null,
            error text,
            state text not null default 'held' check (state in ('held', 'unconfirmed')),
            created_at text not null,
            unique (process_id, message_id)
        ) strict;

create table opencode_pending_prompts (
            session_id text not null,
            message_id text not null,
            process_id text not null,
            text text not null,
            files integer not null default 0,
            state text not null default 'pending' check (state in ('uncertain', 'pending', 'dropped')),
            created_at text not null,
            primary key (session_id, message_id)
        ) strict;

create index idx_opencode_pending_prompts_process on opencode_pending_prompts (process_id);

create table todos (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            title text not null,
            notes text not null default '',
            status text not null default 'open'
              check (status in ('backlog', 'open', 'in_progress', 'completed')),
            priority text not null default 'medium' check (priority in ('low', 'medium', 'high')),
            revision integer not null default 1,
            created_at text not null,
            updated_at text not null,
            completed_at text,
            created_by_actor text not null
        ) strict;

create index todos_project_status on todos (project_id, status, updated_at);

create trigger context_revision_todos_insert after insert on todos begin update projects set context_revision = context_revision + 1 where id = new.project_id; end;

create trigger context_revision_todos_update after update on todos begin update projects set context_revision = context_revision + 1 where id = new.project_id; end;

create trigger context_revision_todos_delete after delete on todos begin update projects set context_revision = context_revision + 1 where id = old.project_id; end;

create table todo_dependencies (
            todo_id text not null references todos(id) on delete cascade,
            blocker_id text not null references todos(id) on delete cascade,
            primary key (todo_id, blocker_id),
            check (todo_id != blocker_id)
        ) strict;

create index todo_dependencies_blocker on todo_dependencies (blocker_id);

create trigger context_revision_todo_dependencies_insert after insert on todo_dependencies begin update projects set context_revision = context_revision + 1 where id = (select project_id from todos where id = new.todo_id); end;

create trigger context_revision_todo_dependencies_update after update on todo_dependencies begin update projects set context_revision = context_revision + 1 where id = (select project_id from todos where id = new.todo_id); end;

create trigger context_revision_todo_dependencies_delete after delete on todo_dependencies begin update projects set context_revision = context_revision + 1 where id = (select project_id from todos where id = old.todo_id); end;

create table todo_assignments (
            todo_id text not null references todos(id) on delete cascade,
            assignee_id text not null,
            session_id text references sessions(id) on delete cascade,
            primary key (todo_id, assignee_id),
            check ((assignee_id = 'user' and session_id is null)
              or (session_id is not null and assignee_id = session_id))
        ) strict;

create index todo_assignments_session on todo_assignments (session_id);

create trigger context_revision_todo_assignments_insert after insert on todo_assignments begin update projects set context_revision = context_revision + 1 where id = (select project_id from todos where id = new.todo_id); end;

create trigger context_revision_todo_assignments_update after update on todo_assignments begin update projects set context_revision = context_revision + 1 where id = (select project_id from todos where id = new.todo_id); end;

create trigger context_revision_todo_assignments_delete after delete on todo_assignments begin update projects set context_revision = context_revision + 1 where id = (select project_id from todos where id = old.todo_id); end;

create table todo_leases (
            todo_id text primary key references todos(id) on delete cascade,
            holder_actor text not null,
            holder_session_id text references sessions(id) on delete cascade,
            token text not null,
            expires_at integer not null
        ) strict;

create index todo_leases_session on todo_leases (holder_session_id);

create trigger context_revision_todo_leases_insert after insert on todo_leases begin update projects set context_revision = context_revision + 1 where id = (select project_id from todos where id = new.todo_id); end;

create trigger context_revision_todo_leases_update after update on todo_leases begin update projects set context_revision = context_revision + 1 where id = (select project_id from todos where id = new.todo_id); end;

create trigger context_revision_todo_leases_delete after delete on todo_leases begin update projects set context_revision = context_revision + 1 where id = (select project_id from todos where id = old.todo_id); end;

create table scratchpads (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            title text not null,
            body text not null default '',
            status text not null default 'active' check (status in ('active', 'archived')),
            revision integer not null default 1,
            created_at text not null,
            updated_at text not null,
            created_by_actor text not null
        ) strict;

create index scratchpads_project_status on scratchpads (project_id, status, updated_at);

create trigger context_revision_scratchpads_insert after insert on scratchpads begin update projects set context_revision = context_revision + 1 where id = new.project_id; end;

create trigger context_revision_scratchpads_update after update on scratchpads begin update projects set context_revision = context_revision + 1 where id = new.project_id; end;

create trigger context_revision_scratchpads_delete after delete on scratchpads begin update projects set context_revision = context_revision + 1 where id = old.project_id; end;

create table session_scratchpads (
            session_id text not null references sessions(id) on delete cascade,
            scratchpad_id text not null references scratchpads(id) on delete cascade,
            primary key (session_id, scratchpad_id)
        ) strict;

create trigger context_revision_session_scratchpads_insert after insert on session_scratchpads begin update projects set context_revision = context_revision + 1 where id = (select project_id from sessions where id = new.session_id); end;

create trigger context_revision_session_scratchpads_update after update on session_scratchpads begin update projects set context_revision = context_revision + 1 where id = (select project_id from sessions where id = new.session_id); end;

create trigger context_revision_session_scratchpads_delete after delete on session_scratchpads begin update projects set context_revision = context_revision + 1 where id = (select project_id from sessions where id = old.session_id); end;

create table external_references (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            url text not null,
            provider text not null,
            resource_type text not null,
            external_id text,
            identifier text,
            title text,
            revision integer not null default 1,
            created_at text not null,
            updated_at text not null,
            unique (project_id, url)
        ) strict;

create trigger context_revision_external_references_insert after insert on external_references begin update projects set context_revision = context_revision + 1 where id = new.project_id; end;

create trigger context_revision_external_references_update after update on external_references begin update projects set context_revision = context_revision + 1 where id = new.project_id; end;

create trigger context_revision_external_references_delete after delete on external_references begin update projects set context_revision = context_revision + 1 where id = old.project_id; end;

create table todo_references (
            todo_id text not null references todos(id) on delete cascade,
            reference_id text not null references external_references(id) on delete cascade,
            primary key (todo_id, reference_id)
        ) strict;

create trigger context_revision_todo_references_insert after insert on todo_references begin update projects set context_revision = context_revision + 1 where id = (select project_id from todos where id = new.todo_id); end;

create trigger context_revision_todo_references_update after update on todo_references begin update projects set context_revision = context_revision + 1 where id = (select project_id from todos where id = new.todo_id); end;

create trigger context_revision_todo_references_delete after delete on todo_references begin update projects set context_revision = context_revision + 1 where id = (select project_id from todos where id = old.todo_id); end;

create table scratchpad_references (
            scratchpad_id text not null references scratchpads(id) on delete cascade,
            reference_id text not null references external_references(id) on delete cascade,
            primary key (scratchpad_id, reference_id)
        ) strict;

create trigger context_revision_scratchpad_references_insert after insert on scratchpad_references begin update projects set context_revision = context_revision + 1 where id = (select project_id from scratchpads where id = new.scratchpad_id); end;

create trigger context_revision_scratchpad_references_update after update on scratchpad_references begin update projects set context_revision = context_revision + 1 where id = (select project_id from scratchpads where id = new.scratchpad_id); end;

create trigger context_revision_scratchpad_references_delete after delete on scratchpad_references begin update projects set context_revision = context_revision + 1 where id = (select project_id from scratchpads where id = old.scratchpad_id); end;

create table session_references (
            session_id text not null references sessions(id) on delete cascade,
            reference_id text not null references external_references(id) on delete cascade,
            primary key (session_id, reference_id)
        ) strict;

create trigger context_revision_session_references_insert after insert on session_references begin update projects set context_revision = context_revision + 1 where id = (select project_id from sessions where id = new.session_id); end;

create trigger context_revision_session_references_update after update on session_references begin update projects set context_revision = context_revision + 1 where id = (select project_id from sessions where id = new.session_id); end;

create trigger context_revision_session_references_delete after delete on session_references begin update projects set context_revision = context_revision + 1 where id = (select project_id from sessions where id = old.session_id); end;

create table decisions (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            session_id text references sessions(id) on delete set null,
            created_by_actor text not null,
            phase text not null,
            decision text not null,
            why text not null,
            evidence text not null,
            result text not null,
            supersedes_id text references decisions(id),
            created_at text not null
        ) strict;

create index decisions_project_session_created on decisions (project_id, session_id, created_at);

create index decisions_project_created on decisions (project_id, created_at);

create trigger context_revision_decisions_insert after insert on decisions begin update projects set context_revision = context_revision + 1 where id = new.project_id; end;

create trigger context_revision_decisions_update after update on decisions begin update projects set context_revision = context_revision + 1 where id = new.project_id; end;

create table assistant_memory (
            id text primary key,
            text text not null,
            importance text not null check (importance in ('low', 'medium', 'high')),
            project_id text,
            fact_at text not null,
            recorded_at text not null,
            revision integer not null,
            status text not null check (status in ('active', 'replaced', 'forgotten')),
            replaced_by text references assistant_memory(id),
            bot_id text,
            author_role text not null default 'assistant',
            author_name text,
            author_session_id text,
            author_harness text,
            evidence text
        ) strict;

create index idx_assistant_memory_status on assistant_memory (status, revision);

create table memory_review_marks (
            conversation_id text primary key,
            seq integer not null,
            reviewed_at text not null
        ) strict;

create virtual table app_artifacts_fts using fts5(
            kind, owner_id, project_id unindexed, title, body,
            tokenize = 'porter unicode61'
        );

create table app_artifacts_fts_rows (
            kind text not null,
            owner_id text not null,
            fts_rowid integer not null,
            primary key (kind, owner_id, fts_rowid)
        ) strict;

create index idx_app_artifacts_fts_rows_owner on app_artifacts_fts_rows (owner_id);

create table figure_templates (
            name text not null,
            version integer not null,
            description text not null default '',
            html text not null,
            schema_json text not null,
            example_json text not null,
            sha256 text not null,
            published_by_role text not null,
            published_by_name text,
            published_by_session_id text,
            published_at text not null,
            primary key (name, version)
        ) strict;

create table rendered_figures (
            sha256 text primary key,
            payload_json text not null,
            created_at text not null
        ) strict;

create table session_secrets (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            session_id text not null references sessions(id) on delete cascade,
            name text not null,
            kind text not null check (kind in ('api_key', 'login')),
            purpose text not null default '',
            status text not null check (status in ('requested', 'ready')),
            allowed_hosts text not null default '[]',
            uses text not null default '[]',
            injection text,
            ciphertext blob,
            created_at text not null,
            updated_at text not null,
            expires_at text,
            unique (session_id, name)
        ) strict;

create index session_secrets_project_idx on session_secrets (project_id, status);

create table host_identity (
            singleton integer primary key check (singleton = 1),
            host_id text not null,
            name text not null,
            created_at text not null,
            updated_at text not null
        ) strict;

create table paired_hosts (
            host_id text primary key,
            name text not null,
            url text not null,
            credential blob not null,
            show_agents integer not null default 1,
            created_at text not null,
            updated_at text not null,
            last_connected_at text,
            last_error text
        ) strict;

create table peer_grants (
            id text primary key,
            host_id text not null,
            name text not null,
            token_hash text not null unique,
            show_agents integer not null default 1,
            created_at text not null,
            last_used_at text,
            revoked_at text
        ) strict;

create index peer_grants_host_idx on peer_grants(host_id) where revoked_at is null;

create table project_links (
            host_id text not null,
            project_id text not null references projects(id) on delete cascade,
            remote_project_id text not null,
            remote_project_name text not null,
            created_at text not null,
            primary key (host_id, project_id),
            unique (host_id, remote_project_id)
        ) strict;

create table peer_messages (
            id text not null,
            direction text not null check (direction in ('out', 'in')),
            host_id text not null,
            project_id text references projects(id) on delete set null,
            from_process_id text not null,
            to_process_id text not null,
            body text not null,
            status text not null check (status in ('queued', 'delivered', 'uncertain', 'bounced')),
            error text,
            attempts integer not null default 0,
            created_at text not null,
            updated_at text not null,
            primary key (id, direction)
        ) strict;

create index peer_messages_queue_idx on peer_messages(host_id, created_at)
         where direction = 'out' and status = 'queued';

create table harness_installations (
            id text primary key,
            harness text not null unique,
            executable_path text not null,
            version text,
            status text not null check (status in ('available', 'missing', 'broken')),
            discovered_at text not null,
            last_checked_at text not null
        ) strict;

create table notifications (
            id text primary key,
            project_id text references projects(id) on delete cascade,
            process_id text references processes(id) on delete cascade,
            session_id text references sessions(id) on delete set null,
            source text not null
              check (source in ('mcp', 'terminal', 'integrated', 'runtime', 'system')),
            kind text not null
              check (kind in ('attention', 'permission', 'turn_finished', 'bell', 'message', 'failure')),
            urgency text not null check (urgency in ('low', 'normal', 'high')),
            delivery text not null check (delivery in ('in_app', 'all')),
            audience text not null default 'user' check (audience in ('user', 'parent')),
            routed_to_process_id text,
            title text not null,
            body text not null default '',
            dedupe_key text,
            occurrences integer not null default 1,
            created_at text not null,
            updated_at text not null,
            read_at text,
            resolved_at text,
            held integer not null default 0
        ) strict;

create index idx_notifications_project_open on notifications (project_id, resolved_at, created_at);

create index idx_notifications_process_open on notifications (process_id, resolved_at);

create table conversation_import_sources (
            id text primary key,
            provider text not null,
            source_kind text not null,
            path text not null,
            enabled integer not null default 0,
            watch_enabled integer not null default 0,
            created_at text not null,
            updated_at text not null,
            unique (provider, path)
        ) strict;

create table harness_rate_limits (
            harness text not null,
            label text not null,
            used_percent real not null,
            resets_at text,
            observed_at text not null,
            primary key (harness, label)
        );

create table harness_rate_limit_readings (
            harness text not null,
            label text not null,
            used_percent real not null,
            observed_at text not null,
            primary key (harness, label, observed_at)
        );

create table auto_summary_usage (
            id integer primary key,
            project_id text references projects(id) on delete set null,
            provider text not null,
            model text not null,
            occurred_at text not null,
            input_tokens integer not null,
            cache_read_tokens integer not null,
            cache_write_tokens integer not null,
            cache_write_1h_tokens integer not null,
            output_tokens integer not null,
            reasoning_tokens integer not null,
            cost_usd real
        );

create index auto_summary_usage_occurred_at on auto_summary_usage(occurred_at);

create table routines (
            id text primary key,
            project_id text references projects(id) on delete cascade,
            name text not null,
            enabled integer not null default 1,
            days text not null,
            time text not null,
            timezone text not null,
            prompt text not null default '',
            harness text not null,
            preset text,
            model text,
            reasoning text,
            service_tier text,
            delivery text not null default 'notification',
            created_by_type text not null,
            created_by_id text,
            next_run_at text,
            created_at text not null,
            updated_at text not null,
            run_at text,
            worktree_id text references worktrees(id) on delete set null,
            created_by_remote_name text,
            created_by_remote_process_id text,
            delivery_bot_id text
        ) strict;

create index routines_next_run on routines (enabled, next_run_at);

create table routine_runs (
            id text primary key,
            routine_id text not null references routines(id) on delete cascade,
            scheduled_for text not null,
            started_at text,
            reported_at text,
            finished_at text,
            project_id text,
            session_id text,
            process_id text,
            status text not null,
            report_status text,
            excerpt text,
            created_at text not null,
            report text
        ) strict;

create index routine_runs_routine on routine_runs (routine_id, scheduled_for desc);

create index routine_runs_process on routine_runs (process_id);

create table push_subscriptions (
            id text primary key,
            endpoint text not null unique,
            p256dh text not null,
            auth blob not null,
            label text not null default '',
            created_at text not null,
            last_success_at text,
            failure_count integer not null default 0
        ) strict;

create table auto_summary_enrollments (
            process_id text primary key references processes(id) on delete cascade
        ) strict;

create table auto_summary_memory (
            project_id text not null references projects(id) on delete cascade,
            provider text not null,
            native_id text not null,
            position integer not null default 0,
            byte_offset integer not null default 0,
            prefix_hash text not null default '',
            message_hash text not null default '',
            recap text not null default '{}',
            origin text not null default 'beginning',
            stale integer not null default 0,
            paused integer not null default 0,
            rebuild_end integer,
            revision integer not null default 0,
            updated_at text,
            primary key (project_id, provider, native_id)
        ) strict;

create table mcp_servers (
            id text primary key,
            name text not null unique,
            transport text not null check (transport in ('stdio', 'http')),
            command text,
            args text not null default '[]',
            env blob,
            url text,
            headers blob,
            auth text not null default 'none' check (auth in ('none', 'oauth')),
            oauth_client_id text,
            oauth_client_secret blob,
            oauth_scopes text,
            enabled integer not null default 1,
            created_at text not null,
            updated_at text not null,
            delivery text not null default 'codemode' check (delivery in ('codemode', 'direct'))
        ) strict;

create table mcp_server_credentials (
            server_id text primary key references mcp_servers(id) on delete cascade,
            redirect_uri text,
            client_information blob,
            tokens blob,
            discovery_state blob,
            updated_at text not null
        ) strict;

create table assistant_inbox (
            seq integer primary key autoincrement,
            id text not null unique,
            bot_id text not null default 'assistant',
            kind text not null
              check (kind in ('notification', 'agent_message', 'report', 'timer', 'agent_notice')),
            source_process_id text,
            source_scope text,
            title text not null default '',
            body text not null,
            dedupe_key text,
            occurrences integer not null default 1,
            created_at text not null,
            updated_at text not null,
            digest_id text,
            dispatch_started_at text,
            delivered_at text,
            delivery text check (delivery in ('delivered', 'uncertain')),
            source_scopes text) strict;

create unique index idx_assistant_inbox_pending_dedupe
           on assistant_inbox (bot_id, source_scope, dedupe_key)
           where dedupe_key is not null and digest_id is null;

create index idx_assistant_inbox_digest on assistant_inbox (digest_id, seq);

create index idx_assistant_inbox_pending on assistant_inbox (bot_id, delivered_at, seq);

create table bot_discord_tokens (
            bot_id text primary key,
            token blob not null,
            updated_at text not null
        ) strict;

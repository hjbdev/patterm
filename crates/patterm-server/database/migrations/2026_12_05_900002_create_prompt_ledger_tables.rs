//! The prompt ledger, as the TypeScript schema had it.
//!
//! - `integrated_submissions`: each prompt sent with a client message ID,
//!   so a retry is answered rather than sent twice. A row is written as
//!   `uncertain` before the native call and becomes `accepted` once the
//!   agent takes it.
//! - `integrated_held_prompts`: prompts an agent couldn't take because a
//!   turn that accepts no input (such as Codex compaction) was running.
//!   Each is sent, oldest first, once that turn ends. An `unconfirmed` one
//!   may have reached the agent and is never sent again.
//! - `opencode_pending_prompts`: prompts OpenCode accepted into its inbox
//!   that its transcript hasn't shown yet, by native session, so a resumed
//!   agent still settles them.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    for statement in [
        "create table integrated_submissions (
            process_id text not null,
            message_id text not null,
            payload_hash text not null,
            state text not null check (state in ('accepted', 'uncertain', 'forgotten')),
            result text,
            error text,
            created_at text not null,
            primary key (process_id, message_id)
        ) strict",
        "create index idx_integrated_submissions_process_created
           on integrated_submissions (process_id, created_at)",
        "create table integrated_held_prompts (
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
        ) strict",
        "create table opencode_pending_prompts (
            session_id text not null,
            message_id text not null,
            process_id text not null,
            text text not null,
            files integer not null default 0,
            state text not null default 'pending' check (state in ('uncertain', 'pending', 'dropped')),
            created_at text not null,
            primary key (session_id, message_id)
        ) strict",
        "create index idx_opencode_pending_prompts_process on opencode_pending_prompts (process_id)",
    ] {
        tx.query(statement).statement().await?;
    }
    Ok(())
}

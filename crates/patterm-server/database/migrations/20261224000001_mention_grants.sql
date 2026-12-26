-- Threads of other projects the owner mentioned to an agent. They're kept by
-- session, and a resumed session is followed through resumed_from_session_id,
-- so a grant outlives restarts and changed process IDs.
create table mention_grants (
    session_id text not null references sessions(id) on delete cascade,
    target_session_id text not null references sessions(id) on delete cascade,
    -- The agent has messaged the thread, which may now reply.
    messaged integer not null default 0,
    created_at text not null,
    primary key (session_id, target_session_id)
) strict, without rowid;

create index mention_grants_target on mention_grants (target_session_id);
create index sessions_resumed_from on sessions (resumed_from_session_id)
    where resumed_from_session_id is not null;

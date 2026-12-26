-- The feed: short posts from agents about what changed, and questions the
-- user answers there. The author's name and harness are kept from posting
-- time, so a post still reads correctly after its session is deleted.
create table feed_posts (
    id text primary key,
    project_id text not null references projects(id) on delete cascade,
    session_id text references sessions(id) on delete set null,
    author_name text not null,
    author_harness text,
    kind text not null check (kind in ('change', 'fix', 'routine', 'question')),
    -- An issue key or other short reference, such as DRV-251.
    label text,
    body text not null,
    -- A JSON array of image hashes in <data>/feed-images.
    images text not null default '[]',
    -- A question the user has neither answered nor dismissed.
    waiting integer not null default 0,
    created_at text not null
) strict;

create index feed_posts_created on feed_posts (created_at);
create index feed_posts_waiting on feed_posts (created_at) where waiting = 1;

create table feed_replies (
    id text primary key,
    post_id text not null references feed_posts(id) on delete cascade,
    author text not null check (author in ('user', 'agent')),
    body text not null,
    images text not null default '[]',
    created_at text not null
) strict;

create index feed_replies_post on feed_replies (post_id, created_at);

-- Native Rune figures: PsychoScript pages agents store for Rune's sandboxed
-- @rune/ui renderer, and the saved templates they can fill with data. The
-- legacy HTML figure tables remain intact for Vue.

create table native_figures (
    sha256 text primary key,
    payload_json text not null,
    created_at text not null
) strict;

create table native_figure_templates (
    name text not null,
    version integer not null,
    description text not null default '',
    script text not null,
    schema_json text not null,
    example_json text not null,
    sha256 text not null,
    published_by_role text not null,
    published_by_name text,
    published_by_session_id text,
    published_at text not null,
    primary key (name, version)
) strict;

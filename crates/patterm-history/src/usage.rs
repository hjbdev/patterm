//! Token usage, quota readings and skill uses recorded from transcripts, for
//! the server's usage summary and quota attribution.

use sqlx::FromRow;

use crate::{Reader, Result};

/// Usage summed by local day, provider, model and project.
#[derive(Clone, Debug, FromRow)]
pub struct UsageGroup {
    pub day: String,
    pub provider: String,
    pub model: Option<String>,
    pub project_id: Option<String>,
    pub input_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub cache_write_1h_tokens: i64,
    pub output_tokens: i64,
    pub reasoning_tokens: i64,
    pub responses: i64,
    /// What the harness itself reported, which only OpenCode does.
    pub reported_cost: Option<f64>,
}

/// A quota window as a transcript last reported it.
#[derive(Clone, Debug, FromRow)]
pub struct RateLimit {
    pub harness: String,
    pub label: String,
    pub used_percent: f64,
    pub resets_at: Option<String>,
    pub observed_at: String,
}

/// A change in a quota window's usage.
#[derive(Clone, Debug, FromRow)]
pub struct RateLimitReading {
    pub harness: String,
    pub label: String,
    pub used_percent: f64,
    pub observed_at: String,
}

/// A skill's uses, counted together across harnesses.
#[derive(Clone, Debug, FromRow)]
pub struct SkillUses {
    pub name: String,
    pub agent_uses: i64,
    pub user_uses: i64,
    /// Comma-separated.
    pub providers: String,
    pub last_used_at: Option<String>,
}

/// One response's tokens.
#[derive(Clone, Debug, FromRow)]
pub struct UsageRow {
    pub conversation_id: String,
    pub provider: String,
    pub model: Option<String>,
    pub occurred_at: String,
    pub input_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub cache_write_1h_tokens: i64,
    pub output_tokens: i64,
}

/// A conversation as quota attribution names it, with the thread it
/// continues: Codex subagents and reviews name their parent thread, OpenCode
/// subagents their parent session.
#[derive(Clone, Debug, FromRow)]
pub struct ThreadRow {
    pub id: String,
    pub provider: String,
    pub provider_conversation_id: Option<String>,
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub title: Option<String>,
    pub parent_id: Option<String>,
}

const THREAD_COLUMNS: &str = "id, provider, provider_conversation_id, project_id, session_id,
    coalesce(session_title, title) as title,
    case provider when 'codex' then json_extract(metadata, '$.parentThreadId')
      when 'opencode' then json_extract(metadata, '$.parentId') end as parent_id";

impl Reader {
    /// Imports replace a conversation's usage rather than editing it, so a
    /// new highest ID signals a change.
    pub async fn usage_marker(&self) -> Result<i64> {
        Ok(
            sqlx::query_scalar("select coalesce(max(id), 0) from conversation_usage")
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Usage since `since`, by the server's local day. OpenCode's
    /// claude-agent responses are also in Claude Code's transcript, which has
    /// the real model and cache detail. That session's usage replaces
    /// OpenCode's rows up to its newest response in the session's own
    /// transcript, and counts as OpenCode usage in the OpenCode
    /// conversation's project.
    pub async fn usage_groups(&self, since: &str) -> Result<Vec<UsageGroup>> {
        // Without "materialized", SQLite rebuilds "replaced" inside the
        // exclusion check for every usage row.
        Ok(sqlx::query_as(
            "with replaced as materialized (
              select claude.id as conversation_id, linked.claude_id, linked.project_id,
                (select max(occurred_at) from conversation_usage
                  where conversation_usage.conversation_id = claude.id and subagent = 0) as covered_until
              from (
                select claude_session_id as claude_id, min(conversations.project_id) as project_id
                from conversation_usage join conversations on conversations.id = conversation_usage.conversation_id
                where claude_session_id is not null and conversations.provider = 'opencode'
                group by claude_session_id
              ) linked
              join conversations claude on claude.provider = 'claude' and claude.provider_conversation_id = linked.claude_id
              where exists (select 1 from conversation_usage where conversation_usage.conversation_id = claude.id)
            ),
            attributed as (
              select conversation_usage.*,
                case when replaced.conversation_id is null then conversation_usage.provider else 'opencode' end as owner,
                case when replaced.conversation_id is null then conversations.project_id
                  else coalesce(replaced.project_id, conversations.project_id) end as owner_project_id
              from conversation_usage join conversations on conversations.id = conversation_usage.conversation_id
              left join replaced on replaced.conversation_id = conversation_usage.conversation_id
              where occurred_at >= ?
                and not (claude_session_id is not null and exists (
                  select 1 from replaced where replaced.claude_id = conversation_usage.claude_session_id
                    and conversation_usage.occurred_at <= replaced.covered_until))
            )
            select date(occurred_at, 'localtime') as day, owner as provider, model, owner_project_id as project_id,
              sum(input_tokens) as input_tokens, sum(cache_read_tokens) as cache_read_tokens,
              sum(cache_write_tokens) as cache_write_tokens, sum(cache_write_1h_tokens) as cache_write_1h_tokens,
              sum(output_tokens) as output_tokens, sum(reasoning_tokens) as reasoning_tokens,
              count(*) as responses, sum(cost_usd) as reported_cost
            from attributed
            group by day, owner, model, owner_project_id",
        )
        .bind(since)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Each quota window as transcripts last reported it.
    pub async fn rate_limits(&self) -> Result<Vec<RateLimit>> {
        Ok(sqlx::query_as(
            "select provider as harness, label, used_percent, resets_at, observed_at from provider_rate_limits",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn rate_limit_readings(&self, since: &str) -> Result<Vec<RateLimitReading>> {
        Ok(sqlx::query_as(
            "select provider as harness, label, used_percent, observed_at
             from provider_rate_limit_readings where observed_at >= ?",
        )
        .bind(since)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Skills used since `since`, the most used first.
    pub async fn skill_uses(&self, since: &str) -> Result<Vec<SkillUses>> {
        Ok(sqlx::query_as(
            "select skill as name, sum(invoked_by = 'agent') as agent_uses, sum(invoked_by = 'user') as user_uses,
               group_concat(distinct provider) as providers, max(occurred_at) as last_used_at
             from conversation_skill_uses where occurred_at >= ?
             group by skill order by count(*) desc, skill",
        )
        .bind(since)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Every response from these providers between two instants, inclusive.
    pub async fn usage_rows(
        &self,
        providers: &[&str],
        from: &str,
        to: &str,
    ) -> Result<Vec<UsageRow>> {
        Ok(sqlx::query_as(
            "select conversation_id, provider, model, occurred_at, input_tokens, cache_read_tokens,
               cache_write_tokens, cache_write_1h_tokens, output_tokens
             from conversation_usage
             where occurred_at >= ? and occurred_at <= ? and provider in (select value from json_each(?))",
        )
        .bind(from)
        .bind(to)
        .bind(serde_json::to_string(providers).unwrap_or_default())
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn thread_rows(&self, ids: &[String]) -> Result<Vec<ThreadRow>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "select {THREAD_COLUMNS} from conversations where id in (select value from json_each(?))"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(serde_json::to_string(ids).unwrap_or_default())
            .fetch_all(&self.pool)
            .await?)
    }

    /// A conversation by its harness's own ID.
    pub async fn thread_by_native_id(
        &self,
        provider: &str,
        native_id: &str,
    ) -> Result<Option<ThreadRow>> {
        let sql = format!(
            "select {THREAD_COLUMNS} from conversations where provider = ? and provider_conversation_id = ?"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(provider)
            .bind(native_id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// The OpenCode conversation that ran a Claude Code session.
    pub async fn opencode_conversation_for_claude(
        &self,
        claude_session_id: &str,
    ) -> Result<Option<String>> {
        Ok(sqlx::query_scalar(
            "select conversation_id from conversation_usage
             where claude_session_id = ? and provider = 'opencode' limit 1",
        )
        .bind(claude_session_id)
        .fetch_optional(&self.pool)
        .await?)
    }
}

//! Finished turns held for a bot. An agent finishing a turn never starts one
//! for a bot with digests on: the notice waits here and goes along with the
//! next prompt the bot gets, whoever sends it.
//!
//! The list is stored, so a restart keeps it. It has one entry per agent and
//! keeps only the latest few, so a long quiet spell costs no more to read than
//! a short one.

use patterm_protocol::bots::{FINISHED_TURNS_CLOSE, FINISHED_TURNS_OPEN};
use patterm_protocol::notifications::NotificationRecord;
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

use super::inbox;
use super::relay::{DIGEST_LIMIT, notification_source, one_line};
use crate::database::Database;
use crate::error::AppResult;
use crate::settings::{read_raw, read_raw_in, write_raw_in};

const TEXT_LIMIT: usize = 120;

/// Oldest first. `more` counts the turns of agents the list no longer names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Held {
    agents: Vec<Agent>,
    more: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Agent {
    process_id: String,
    /// The project it was in, checked again when the bot is told.
    scope: String,
    name: String,
    body: String,
    turns: u64,
    latest_at: String,
}

impl Held {
    fn add(&mut self, mut agent: Agent) {
        if let Some(at) = self
            .agents
            .iter()
            .position(|held| held.process_id == agent.process_id)
        {
            agent.turns += self.agents.remove(at).turns;
        }
        self.agents.push(agent);
        if self.agents.len() > DIGEST_LIMIT {
            self.more += self.agents.remove(0).turns;
        }
    }

    /// Newest first, marked so readers can tell it from the sender's words.
    fn lines(&self) -> String {
        let mut lines = vec![format!(
            "{FINISHED_TURNS_OPEN} since your last turn. Patterm added this, not the sender; it needs no reply.]"
        )];
        lines.extend(self.agents.iter().rev().map(|agent| {
            let at = agent.latest_at.get(..16).unwrap_or(&agent.latest_at);
            let when = if agent.turns > 1 {
                format!("{} times, last at {at}Z", agent.turns)
            } else {
                format!("{at}Z")
            };
            format!(
                "- {} (process {}): {} ({when})",
                agent.name, agent.process_id, agent.body
            )
        }));
        if self.more > 0 {
            lines.push(format!("- and {} more", self.more));
        }
        lines.push(FINISHED_TURNS_CLOSE.to_owned());
        lines.join("\n")
    }
}

/// Finished turns taken for one prompt. They are gone from the list, so put
/// them back if the prompt definitely didn't reach the bot.
pub(crate) struct Taken {
    bot_id: String,
    held: Held,
}

impl Taken {
    /// `text` with the finished turns after it.
    pub(crate) fn append_to(&self, text: &mut String) {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&self.held.lines());
    }

    pub(crate) async fn put_back(self, db: &Database) {
        let bot_id = self.bot_id.clone();
        if let Err(error) = self.restore(db).await {
            tracing::warn!(%error, bot = %bot_id, "unsent finished turns could not be put back");
        }
    }

    async fn restore(self, db: &Database) -> AppResult<()> {
        let mut tx = db.begin().await?;
        let since = read(&mut tx, &self.bot_id).await?;
        let mut held = self.held;
        for agent in since.agents {
            held.add(agent);
        }
        held.more += since.more;
        write(&mut tx, &self.bot_id, &held).await?;
        tx.commit().await?;
        Ok(())
    }
}

pub(super) async fn hold(
    db: &Database,
    bot_id: &str,
    notification: &NotificationRecord,
    scope: &str,
) -> AppResult<()> {
    let Some(process_id) = notification.process_id.clone() else {
        return Ok(());
    };
    let mut tx = db.begin().await?;
    let mut held = read(&mut tx, bot_id).await?;
    held.add(Agent {
        process_id,
        scope: scope.to_owned(),
        name: one_line(&notification_source(notification), TEXT_LIMIT),
        body: one_line(&notification.body, TEXT_LIMIT),
        turns: 1,
        latest_at: notification.updated_at.clone(),
    });
    write(&mut tx, bot_id, &held).await?;
    tx.commit().await?;
    Ok(())
}

/// Takes what the bot may still hear about; the rest is dropped. While Focus
/// is on, everything waits.
pub(crate) async fn take(db: &Database, bot_id: &str) -> AppResult<Option<Taken>> {
    // Most prompts have nothing to add, so only look before taking the writer.
    if read_raw(db, &key(bot_id))
        .await?
        .is_none_or(|json| parse(&json) == Held::default())
    {
        return Ok(None);
    }
    let mut tx = db.begin().await?;
    let Some(bot) = super::settings::bot_in(&mut tx, bot_id).await? else {
        return Ok(None);
    };
    if inbox::focused_in(&mut tx, bot_id).await? {
        return Ok(None);
    }
    let mut held = read(&mut tx, bot_id).await?;
    write(&mut tx, bot_id, &Held::default()).await?;
    let mut allowed = Vec::new();
    if bot.enabled && bot.digests {
        for agent in held.agents {
            if inbox::scope_allowed_in(&mut tx, &bot, &agent.scope).await? {
                allowed.push(agent);
            }
        }
    }
    tx.commit().await?;
    held.agents = allowed;
    Ok((!held.agents.is_empty()).then(|| Taken {
        bot_id: bot_id.to_owned(),
        held,
    }))
}

async fn read(tx: &mut SqliteConnection, bot_id: &str) -> AppResult<Held> {
    Ok(read_raw_in(tx, &key(bot_id))
        .await?
        .map(|json| parse(&json))
        .unwrap_or_default())
}

async fn write(tx: &mut SqliteConnection, bot_id: &str, held: &Held) -> AppResult<()> {
    write_raw_in(tx, &key(bot_id), &serde_json::to_string(held)?).await?;
    Ok(())
}

fn parse(json: &str) -> Held {
    serde_json::from_str(json).unwrap_or_default()
}

fn key(bot_id: &str) -> String {
    format!("bot.finished.v1:{bot_id}")
}

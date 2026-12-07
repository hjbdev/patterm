//! What tool listings depend on beyond the caller, read without the
//! database.
//!
//! A tool's availability is checked synchronously whenever a catalogue is
//! listed, so settings it depends on are read ahead of time: at start-up and
//! when the owner saves them. The tools themselves check live settings again
//! before acting.

use std::collections::HashSet;

use crate::bots::settings;
use crate::database::Database;
use crate::error::AppResult;

/// The settings a catalogue needs beyond the caller.
#[derive(Clone, Debug, Default)]
pub struct Availability {
    /// Bots whose Discord setting is on, whether or not they are connected.
    pub discord_bots: HashSet<String>,
}

impl Availability {
    /// Reads the settings tool availability depends on.
    pub async fn read(db: &Database) -> AppResult<Self> {
        let settings = settings::read(db).await?;
        Ok(Self {
            discord_bots: settings
                .bots
                .into_iter()
                .filter(|bot| bot.discord.enabled)
                .map(|bot| bot.id)
                .collect(),
        })
    }
}

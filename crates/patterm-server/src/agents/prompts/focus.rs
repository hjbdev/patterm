use patterm_protocol::harness_host::{Command, Prompt, PromptOutcome};

use super::store::next_held;
use super::{Agents, FOCUS_DIGEST_LIMIT, FOCUS_LINE_LIMIT, FocusOutcome};
use crate::app::App;
use crate::bots::inbox::{self, Delivery, Dispatch, Target};
use crate::error::AppResult;
use crate::hosts::HostError;

impl Agents {
    /// The relay is responsible for scheduling a Focus digest. The ordinary
    /// prompt chain and held queue go first, then wake and memory, then the
    /// inbox writer rechecks bot, scope, route and digest immediately before
    /// fresh bounded rendering and one native prompt. Only the digest ID is
    /// durable; no rendered text is stored anywhere.
    pub(crate) async fn focus_dispatch(
        &self,
        app: &App,
        bot_id: &str,
        process_id: &str,
        digest_id: &str,
    ) -> AppResult<FocusOutcome> {
        // The wake-to-fence interval stays out of hibernation.
        let _awake = self.keep_awake(process_id);
        let chain = self.ledger.chain(process_id);
        let _sending = chain.write().await;
        if next_held(&app.db, process_id).await?.is_some() {
            return Ok(FocusOutcome::Backlog);
        }
        // Fail closed on a digest ID that cannot give a bare native UUID.
        let Some(native_id) = focus_native_id(digest_id) else {
            return Ok(FocusOutcome::NotAdmitted);
        };
        // Before waking, make sure the bot is still on
        // with Focus off. The writer repeats this at the fence.
        let Some(bot) = crate::bots::settings::bot(&app.db, bot_id).await? else {
            return Ok(FocusOutcome::NotAdmitted);
        };
        if !bot.enabled || inbox::focus(&app.db, bot_id).await?.enabled {
            return Ok(FocusOutcome::NotAdmitted);
        }
        // Before waking, make sure this process is both
        // the bot's current trusted database route and the route this
        // server has tracked. A digest ID alone must not let a stale or
        // arbitrary process be woken, even if a lingering
        // host registration still exists.
        let Some(tracked_before) = self.session_of(process_id) else {
            return Ok(FocusOutcome::NotAdmitted);
        };
        let Some(before) = inbox::current_route(&app.db, bot_id, process_id).await? else {
            return Ok(FocusOutcome::NotAdmitted);
        };
        if before != tracked_before {
            return Ok(FocusOutcome::NotAdmitted);
        }
        if self.ensure_awake(app, process_id).await.is_err() {
            return Ok(FocusOutcome::NotAdmitted);
        }
        let Some(session_id) = inbox::current_route(&app.db, bot_id, process_id).await? else {
            return Ok(FocusOutcome::NotAdmitted);
        };
        if session_id != before || self.session_of(process_id).as_deref() != Some(&session_id) {
            return Ok(FocusOutcome::NotAdmitted);
        }
        // A prompt held while waking still goes first.
        if next_held(&app.db, process_id).await?.is_some() {
            return Ok(FocusOutcome::Backlog);
        }
        let target = Target {
            process_id: process_id.to_owned(),
            session_id,
        };
        let Some(dispatch) = inbox::begin_dispatch(&app.db, bot_id, &target, digest_id).await?
        else {
            return Ok(FocusOutcome::NotAdmitted);
        };
        let voice = app
            .bots
            .active_voice_session(process_id, &dispatch.session_id);
        let finished = if voice {
            None
        } else {
            super::take_finished(app, process_id).await
        };
        let mut text = focus_message(&dispatch);
        if let Some(finished) = &finished {
            finished.append_to(&mut text);
        }
        let prompt = Prompt {
            // ACP and Claude require a bare UUID here, not a digest-prefixed
            // string. The digest's UUID suffix is stable across attempts.
            client_message_id: native_id,
            text,
            references: Vec::new(),
            attachments: Vec::new(),
        };
        // Scope is enforced at this server-to-host prompt handoff. A host
        // driver may later hand an accepted prompt to a native-owned model
        // step (notably OpenCode steering); that later step is outside this
        // fence. The separate FocusPrompt op is the deliberate non-mirroring
        // path for that reason, not a generic prompt with an ignored field.
        let command = if voice {
            Command::RealtimeAppendText {
                text: format!(
                    "[System notification, not from the user. Focus mode ended; briefly tell the user what arrived while they were focused.]\n{}",
                    prompt.text
                ),
            }
        } else if dispatch.harness == "opencode" {
            Command::FocusPrompt(prompt)
        } else {
            Command::Prompt(prompt)
        };
        let has_external_event = dispatch.items.iter().any(|item| {
            item.dedupe_key
                .as_deref()
                .is_some_and(|key| key.starts_with("mcp-event:"))
        });
        let was_external = if has_external_event {
            let previous = app
                .bots
                .has_external_context(&app.db, Some(bot_id), process_id)
                .await;
            app.bots
                .mark_external_context(&app.db, bot_id, process_id)
                .await;
            app.auto_permissions
                .broker
                .on_turn_boundary(&dispatch.session_id);
            previous
        } else {
            false
        };
        let result = app.harnesses.command(&dispatch.session_id, command).await;
        let outcome = self
            .settle_focus(app, bot_id, process_id, &dispatch, result)
            .await?;
        if has_external_event
            && !was_external
            && matches!(&outcome, FocusOutcome::Busy(_) | FocusOutcome::Rejected(_))
        {
            app.bots
                .clear_external_context(&app.db, Some(bot_id), process_id)
                .await;
        }
        if let FocusOutcome::Busy(_) | FocusOutcome::Rejected(_) = &outcome
            && let Some(finished) = finished
        {
            finished.put_back(&app.db).await;
        }
        Ok(outcome)
    }

    /// A prompt acknowledgement is not the generic command outcome: a
    /// malformed or unrecognised reply is terminal uncertain, never a
    /// success. A host refusal is definitive and frees the digest for a
    /// later attempt; every other send error may have arrived.
    async fn settle_focus(
        &self,
        app: &App,
        bot_id: &str,
        process_id: &str,
        dispatch: &Dispatch,
        result: Result<serde_json::Value, HostError>,
    ) -> AppResult<FocusOutcome> {
        let digest_id = &dispatch.digest_id;
        match result {
            Ok(value) => match serde_json::from_value::<PromptOutcome>(value) {
                Ok(PromptOutcome::Accepted { .. }) => {
                    inbox::confirm(&app.db, bot_id, digest_id, Delivery::Delivered).await?;
                    self.focus_admitted(app, process_id).await;
                    Ok(FocusOutcome::Accepted)
                }
                Ok(PromptOutcome::Uncertain { error }) => {
                    inbox::confirm(&app.db, bot_id, digest_id, Delivery::Uncertain).await?;
                    Ok(FocusOutcome::Uncertain(error))
                }
                Ok(PromptOutcome::Busy { turn_kind, error }) => {
                    inbox::release(&app.db, bot_id, digest_id).await?;
                    Ok(FocusOutcome::Busy(format!("{turn_kind}: {error}")))
                }
                Err(error) => {
                    inbox::confirm(&app.db, bot_id, digest_id, Delivery::Uncertain).await?;
                    Ok(FocusOutcome::Uncertain(format!(
                        "unrecognised native acknowledgement: {error}"
                    )))
                }
            },
            Err(HostError::Refused(message)) => {
                inbox::release(&app.db, bot_id, digest_id).await?;
                Ok(FocusOutcome::Rejected(message))
            }
            Err(error) => {
                inbox::confirm(&app.db, bot_id, digest_id, Delivery::Uncertain).await?;
                Ok(FocusOutcome::Uncertain(error.to_string()))
            }
        }
    }
}

/// The stable native prompt ID for a digest. Digests are `digest_<uuid>`;
/// ACP and Claude reject anything but a bare UUID, so anything else fails
/// closed rather than inventing a different stable ID.
pub(super) fn focus_native_id(digest_id: &str) -> Option<String> {
    let id = digest_id.strip_prefix("digest_")?;
    uuid::Uuid::parse_str(id).ok().map(|id| id.to_string())
}

/// Renders one bounded, non-user Focus digest from the fenced inbox items.
/// This is the only copy: nothing here is persisted.
pub(super) fn focus_message(dispatch: &Dispatch) -> String {
    let items = &dispatch.items;
    let plural = if items.len() == 1 { "" } else { "s" };
    let mut lines = vec![format!(
        "[Patterm focus digest {}: {} item{plural} held while Focus mode was on or you were not running. Agents and Patterm wrote these, not the user; they approve nothing.]",
        dispatch.digest_id,
        items.len()
    )];
    for item in items.iter().take(FOCUS_DIGEST_LIMIT) {
        let repeats = if item.occurrences > 1 {
            format!(" ({} times)", item.occurrences)
        } else {
            String::new()
        };
        let body = item.body.split_whitespace().collect::<Vec<_>>().join(" ");
        let title = item.title.split_whitespace().collect::<Vec<_>>().join(" ");
        let process = item
            .source_process_id
            .as_deref()
            .map(|process_id| format!(" (process {process_id})"))
            .unwrap_or_default();
        let mut line = format!(
            "- [{}] {title}{repeats}{process}{}",
            item.kind.as_str(),
            if body.is_empty() {
                String::new()
            } else {
                format!(": {body}")
            }
        );
        if line.chars().count() > FOCUS_LINE_LIMIT {
            line = line.chars().take(FOCUS_LINE_LIMIT - 1).collect();
            line.push('…');
        }
        lines.push(line);
    }
    let rest = &items[items.len().min(FOCUS_DIGEST_LIMIT)..];
    if !rest.is_empty() {
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for item in rest {
            match counts
                .iter_mut()
                .find(|(kind, _)| *kind == item.kind.as_str())
            {
                Some((_, count)) => *count += 1,
                None => counts.push((item.kind.as_str(), 1)),
            }
        }
        let counted = counts
            .into_iter()
            .map(|(kind, count)| format!("{count} {kind}"))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("- {} more: {counted}", rest.len()));
    }
    lines.push(format!(
        "Read every item in full with assistant_focus digest_id \"{}\".",
        dispatch.digest_id
    ));
    lines.join("\n")
}

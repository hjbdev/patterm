//! Bots (TypeScript `BotService`): each bot, the assistant included, runs as
//! one persistent Integrated session. `ensure` reuses the live session,
//! otherwise resumes the bot's latest conversation, otherwise starts a new
//! one. Bots come back on their own after a restart, unlike other agents.
//! Each bot's starts, restarts and stops run one at a time, so a bot never
//! ends up with two sessions.
//!
//! Each bot's conversation lives in its own hidden project, so agent scoping
//! keeps bots apart; bots work in user projects through their purview. The
//! assistant keeps the project and folder it had before it was a bot.
//!
//! Focus mode, digests and agent messages to bots come with the relay;
//! Discord comes from `discord`. Until Focus and voice arrive, a bot's
//! context leaves them out and its state says Focus isn't allowed and voice
//! isn't available.

pub mod discord;
mod handoff;
pub mod inbox;
pub mod messages;
pub mod presence;
pub mod relay;
pub mod settings;
pub mod socket;
pub mod voice;

pub use voice::realtime;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use axum::http::StatusCode;
use patterm_history::History;
use patterm_protocol::bots::{
    ASSISTANT_BOT_ID, Bot, BotEvent, BotFocusState, BotPurview, BotRelayState, BotState,
    BotVoiceState,
};
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::socket::ServerEvent;
use serde::Deserialize;
use tokio::sync::{OwnedRwLockReadGuard, RwLock as GateLock};

use crate::agents;
use crate::agents::context::{self, BOT_CONTEXT_BYTES, BotBrief, BotProjects};
use crate::agents::launch::{Resume, UnmaterialisedThread};
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events::{self, DataChanged};
use crate::memory::{ASSISTANT_PROJECT_ID, MemoryCaller, Role};
use crate::timers::Timers;
use crate::util::lock;
use handoff::Handoff;

/// The hidden project a bot's sessions belong to.
pub fn project_id(bot_id: &str) -> String {
    if bot_id == ASSISTANT_BOT_ID {
        ASSISTANT_PROJECT_ID.to_owned()
    } else {
        format!("project_bot_{}", safe(bot_id))
    }
}

/// The assistant's sessions keep their own role, which reaches every
/// project and manages projects.
fn role(bot_id: &str) -> &'static str {
    if bot_id == ASSISTANT_BOT_ID {
        "assistant"
    } else {
        "bot"
    }
}

fn safe(bot_id: &str) -> String {
    bot_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

#[derive(sqlx::FromRow)]
struct PreviousSession {
    session_id: String,
    resume_id: Option<String>,
}

/// The instruction digest of a session started before it was stored on the session.
#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Launch {
    process_id: String,
    instructions: String,
}

pub struct Bots {
    data_dir: PathBuf,
    /// Each bot's starts, restarts and stops, in order.
    queues: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// A fresh session's handoff, read by its launch context.
    handoffs: Mutex<HashMap<String, Handoff>>,
    history: RwLock<Option<Arc<History>>>,
    /// Held while a bot launches, so closing can wait for launches under
    /// way. Taken inside a bot's queue, never while waiting for one.
    gate: Arc<GateLock<()>>,
    state: Mutex<GateState>,
    /// Timers held on a bot's behalf: at start-up until a session adopts
    /// them, and pending output watches kept while a failed launch waits to
    /// be retried or explicitly stopped.
    held: Mutex<HashMap<String, Vec<String>>>,
    voice: voice::Voice,
    /// Fresh calls wait until startup's orphan-voice sweep settles.
    voice_ready: AtomicBool,
    voice_ready_changed: tokio::sync::Notify,
    presence: presence::Tracker,
}

/// Why bots may or may not launch. Each closer sets and clears only its own
/// flag.
#[derive(Debug, Default)]
struct GateState {
    ready: bool,
    quitting: bool,
    shutting_down: bool,
}

impl Bots {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            data_dir: data_dir.to_owned(),
            queues: Mutex::default(),
            handoffs: Mutex::default(),
            history: RwLock::default(),
            gate: Arc::default(),
            state: Mutex::default(),
            held: Mutex::default(),
            voice: voice::Voice::default(),
            voice_ready: AtomicBool::new(false),
            voice_ready_changed: tokio::sync::Notify::new(),
            presence: presence::Tracker::default(),
        }
    }

    /// Conversation history, for the handoff a fresh session gets.
    pub fn set_history(&self, history: Option<Arc<History>>) {
        *self.history.write().unwrap_or_else(PoisonError::into_inner) = history;
    }

    fn history(&self) -> Option<Arc<History>> {
        self.history
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Pauses every enabled bot's timers before timers start, so one that
    /// came due while Patterm was down waits for the session that adopts
    /// it. [`Bots::ready`] releases them as each bot comes back.
    pub async fn hold_at_start(&self, app: &App) -> AppResult<()> {
        for bot in settings::read(&app.db).await?.bots {
            if !bot.enabled {
                continue;
            }
            let held = hold_timers(&app.db, &app.timers, &bot.id).await?;
            lock(&self.held).insert(bot.id, held);
        }
        Ok(())
    }

    /// The installed CLIs are known, after agents were reconciled: bots
    /// come back. Sessions that survived the restart are reconciled with
    /// the settings as saved, so one turned off or changed meanwhile stops
    /// or restarts.
    pub fn ready(&self, app: &App) {
        lock(&self.state).ready = true;
        self.reconcile(app);
        // A server restart loses the in-memory call record while a native
        // Codex call can outlive it. Stop voice only; the agent sessions and
        // their conversations continue untouched. Fresh calls wait for this.
        self.voice_ready.store(false, Ordering::SeqCst);
        let sweep_app = app.clone();
        tokio::spawn(async move {
            // Admission opens only once every tracked stop has settled. The
            // driver waits up to its own close window for `realtime/closed`,
            // so a shorter outer timeout would admit a call while the old
            // native one is still closing.
            if let Err(error) = sweep_app.bots.stop_orphan_voice(&sweep_app).await {
                tracing::debug!(%error, "orphan voice calls could not be stopped");
            }
            sweep_app.bots.voice_ready.store(true, Ordering::SeqCst);
            sweep_app.bots.voice_ready_changed.notify_waiters();
        });
    }

    pub(super) async fn voice_ready(&self) {
        loop {
            let notified = self.voice_ready_changed.notified();
            if self.voice_ready.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }

    async fn stop_orphan_voice(&self, app: &App) -> AppResult<()> {
        let sessions: Vec<String> = sqlx::query_scalar(
            "select sessions.id from sessions
             join processes on processes.id = sessions.process_id
             where sessions.session_role in ('assistant', 'bot')
               and sessions.harness = 'codex' and sessions.exited_at is null
               and processes.status = 'running'",
        )
        .fetch_all(app.db.read())
        .await?;
        // Concurrently, so the sweep is bounded by one native close (the
        // driver's window), not one per session.
        let mut stops = Vec::with_capacity(sessions.len());
        for session_id in sessions {
            let stop_app = app.clone();
            stops.push(tokio::spawn(async move {
                if let Err(error) = stop_app
                    .harnesses
                    .command(
                        &session_id,
                        patterm_protocol::harness_host::Command::RealtimeStop,
                    )
                    .await
                {
                    tracing::debug!(%error, session = %session_id, "an orphan voice call was not stopped");
                }
            }));
        }
        for stop in stops {
            let _ = stop.await;
        }
        Ok(())
    }

    /// Quit: no bot launches from now on, and this returns once launches
    /// under way have settled.
    pub async fn quit(&self) {
        lock(&self.state).quitting = true;
        self.drain().await;
    }

    pub fn quit_failed(&self) {
        lock(&self.state).quitting = false;
    }

    /// The server is shutting down: no bot launches again.
    pub fn shut_down(&self) {
        lock(&self.state).shutting_down = true;
    }

    /// Waits for the launches under way.
    pub async fn drain(&self) {
        drop(self.gate.write().await);
    }

    async fn open(&self) -> AppResult<OwnedRwLockReadGuard<()>> {
        let gate = Arc::clone(&self.gate).read_owned().await;
        let state = lock(&self.state);
        if state.ready && !state.quitting && !state.shutting_down {
            Ok(gate)
        } else {
            Err(AppError::http(
                StatusCode::SERVICE_UNAVAILABLE,
                "Bots can't start while Patterm starts up or quits; try again shortly",
            ))
        }
    }

    /// Every configured bot's session.
    pub async fn list(&self, db: &Database) -> AppResult<Vec<BotState>> {
        let mut states = Vec::new();
        for bot in settings::read(db).await?.bots {
            states.push(state(db, &bot.id).await?);
        }
        Ok(states)
    }

    /// What clients show for `bot_id`.
    pub async fn relay_state(&self, db: &Database, bot_id: &str) -> AppResult<BotRelayState> {
        let bot = settings::bot(db, bot_id).await?;
        let session = current(db, bot_id).await?;
        let voice = self.voice_state(session.as_ref().map(|session| session.process_id.as_str()));
        let voice = BotVoiceState {
            available: self.voice_available_for(bot.as_ref(), session.as_ref()),
            active: voice.active,
        };
        relay_state(db, bot_id, bot.as_ref(), session.as_ref(), voice).await
    }

    pub async fn relay_states(&self, db: &Database) -> AppResult<Vec<BotRelayState>> {
        let mut states = Vec::new();
        let settings = settings::read(db).await?;
        for bot in &settings.bots {
            let session = current(db, &bot.id).await?;
            let voice =
                self.voice_state(session.as_ref().map(|session| session.process_id.as_str()));
            let voice = BotVoiceState {
                available: self.voice_available_for(Some(bot), session.as_ref()),
                active: voice.active,
            };
            states.push(relay_state(db, &bot.id, Some(bot), session.as_ref(), voice).await?);
        }
        Ok(states)
    }

    /// The live session's process, if the bot is running.
    pub async fn current_process(&self, db: &Database, bot_id: &str) -> AppResult<Option<String>> {
        Ok(current(db, bot_id).await?.map(|session| session.process_id))
    }

    /// The bot whose session, live or stopped, ran in `process_id`.
    pub async fn bot_for(&self, db: &Database, process_id: &str) -> AppResult<Option<String>> {
        Ok(sqlx::query_scalar(
            "select bot_id from sessions
             where process_id = ? and session_role in ('assistant', 'bot') and bot_id is not null
             order by started_at desc limit 1",
        )
        .bind(process_id)
        .fetch_optional(db.read())
        .await?)
    }

    /// The system context a bot's session launches with: its instructions,
    /// with a handoff when its conversation couldn't resume.
    pub async fn context(
        &self,
        db: &Database,
        bot_id: &str,
        harness: &str,
    ) -> AppResult<(String, Option<String>)> {
        let Some(mut bot) = settings::bot(db, bot_id).await? else {
            return Ok((String::new(), None));
        };
        if let Some(harness) = HarnessId::parse(harness) {
            bot.harness = harness;
        }
        let base = base_context(db, &bot).await?;
        let instructions = digest(&base);
        let handoff = lock(&self.handoffs).get(bot_id).cloned();
        let text = match handoff {
            Some(handoff) => handoff::append(&base, &handoff, max_context_bytes(bot.harness)),
            None => base,
        };
        Ok((text.trim().to_owned(), Some(instructions)))
    }

    /// Starts a bot that isn't running: on its latest conversation, or a new
    /// one when `fresh`. A running bot is left as it is. The work runs in a
    /// task of its own, so a caller that goes away can't leave it half done.
    pub async fn ensure(&self, app: &App, bot_id: &str, fresh: bool) -> AppResult<BotState> {
        let ensure_app = app.clone();
        let bot_id = bot_id.to_owned();
        detached(async move {
            ensure_app
                .bots
                .serial(
                    &bot_id,
                    ensure_app.bots.ensure_now(&ensure_app, &bot_id, fresh),
                )
                .await
        })
        .await
    }

    /// Restarts the bot whose session runs in `process_id`, unless that
    /// session has already been replaced.
    pub async fn restart_process(
        &self,
        app: &App,
        process_id: &str,
        fresh: bool,
    ) -> AppResult<BotState> {
        let bot_id = self
            .bot_for(&app.db, process_id)
            .await?
            .ok_or_else(|| refused("That process is not a bot"))?;
        let restart_app = app.clone();
        let process_id = process_id.to_owned();
        detached(async move {
            restart_app
                .bots
                .serial(
                    &bot_id,
                    restart_app
                        .bots
                        .restart_now(&restart_app, &bot_id, fresh, Some(&process_id)),
                )
                .await
        })
        .await
    }

    /// After the bots' settings change: stop removed and turned-off bots,
    /// restart running ones whose instructions changed, and start new and
    /// turned-on ones. Runs in its own task.
    pub fn reconcile(&self, app: &App) {
        let reconcile_app = app.clone();
        tokio::spawn(async move {
            if let Err(error) = reconcile_app.bots.reconcile_now(&reconcile_app).await {
                tracing::warn!(%error, "reconciling the bots failed");
            }
        });
    }

    async fn reconcile_now(&self, app: &App) -> AppResult<()> {
        self.reconcile_voice(app).await;
        let configured = settings::read(&app.db).await?;
        let enabled: Vec<String> = configured
            .bots
            .iter()
            .filter(|bot| bot.enabled)
            .map(|bot| bot.id.clone())
            .collect();
        // Bots that are live, or that still own a persisted output watch
        // after their native process ended by itself.
        let candidates: Vec<String> = sqlx::query_scalar(
            "select distinct sessions.bot_id from sessions
             join processes on processes.id = sessions.process_id
             where sessions.session_role in ('assistant', 'bot') and sessions.bot_id is not null
               and (
                 (sessions.exited_at is null and processes.status = 'running')
                 or sessions.process_id in (
                   select json_extract(record, '$.ownerProcessId')
                   from runtime_timers
                   where json_extract(record, '$.kind') = 'output'
                 )
               )",
        )
        .fetch_all(app.db.read())
        .await?;
        let queued: Vec<String> = lock(&self.queues).keys().cloned().collect();
        // A bot whose launch failed has no live row and no queued work, but
        // its held output watches still need an explicit stop to end.
        let retained: Vec<String> = lock(&self.held).keys().cloned().collect();
        let mut removed: Vec<String> = candidates
            .into_iter()
            .chain(queued)
            .chain(retained)
            .filter(|bot_id| !enabled.contains(bot_id))
            .collect();
        removed.sort();
        removed.dedup();
        for bot_id in removed {
            if let Err(error) = self.serial(&bot_id, self.stop_if_off(app, &bot_id)).await {
                tracing::warn!(%error, bot = bot_id, "a removed bot could not be stopped");
            }
        }
        for bot_id in &enabled {
            match self
                .serial(bot_id, self.restart_if_changed(app, bot_id))
                .await
            {
                Ok(Some(state)) => tracing::info!(
                    bot = bot_id,
                    to = state.process_id,
                    "a bot restarted for its new instructions"
                ),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%error, bot = bot_id, "a bot could not restart for its new instructions")
                }
            }
        }
        self.ensure_all(app).await
    }

    /// In the bot's queue: stops it unless a later save turned it back on.
    async fn stop_if_off(&self, app: &App, bot_id: &str) -> AppResult<()> {
        if settings::bot(&app.db, bot_id)
            .await?
            .is_some_and(|bot| bot.enabled)
        {
            return Ok(());
        }
        self.stop_all(app, bot_id).await
    }

    /// In the bot's queue: restarts its session on its conversation when
    /// the bot as saved now would launch with other instructions, such as
    /// new projects, name or brief. A session without a record, such as one
    /// another restart launched or one from before records were kept,
    /// launched with the bot's settings at that time, which are taken as
    /// the current ones.
    async fn restart_if_changed(&self, app: &App, bot_id: &str) -> AppResult<Option<BotState>> {
        let Some(bot) = settings::bot(&app.db, bot_id)
            .await?
            .filter(|bot| bot.enabled)
        else {
            return Ok(None);
        };
        if context_has_memory(&bot) {
            return Ok(None);
        }
        let Some(running) = current(&app.db, bot_id).await? else {
            return Ok(None);
        };
        if app.agents.session_of(&running.process_id).as_deref() != Some(&running.session_id) {
            return Ok(None);
        }
        let wanted = digest(&base_context(&app.db, &bot).await?);
        let launched_with = match running.instructions {
            Some(instructions) => instructions,
            None if running.harness.as_deref() == Some("codex") => {
                return self
                    .restart_now(app, bot_id, false, Some(&running.process_id))
                    .await
                    .map(Some);
            }
            None => match launch_record(&app.db, bot_id).await? {
                Some(launch) if launch.process_id == running.process_id => launch.instructions,
                _ => {
                    record_legacy_launch(app, bot_id, &running.process_id, &wanted).await?;
                    return Ok(None);
                }
            },
        };
        if launched_with == wanted {
            return Ok(None);
        }
        self.restart_now(app, bot_id, false, Some(&running.process_id))
            .await
            .map(Some)
    }

    /// Brings every enabled bot back. One that fails to start doesn't keep
    /// the others from starting. The assistant first starts when the user
    /// opens it, so a fresh install runs no assistant it never asked for.
    async fn ensure_all(&self, app: &App) -> AppResult<()> {
        let mut bots = Vec::new();
        for bot in settings::read(&app.db).await?.bots {
            if bot.enabled && (bot.id != ASSISTANT_BOT_ID || has_session(&app.db, &bot.id).await?) {
                bots.push(bot.id);
            }
        }
        for bot_id in &bots {
            let ensured = self
                .serial(bot_id, self.ensure_now(app, bot_id, false))
                .await;
            if let Err(error) = ensured {
                tracing::warn!(%error, bot = bot_id, "a bot could not start");
            }
        }
        Ok(())
    }

    /// If discovery already ran while this host start was pending, finish
    /// just this bot's startup now. Otherwise ready() will pick it up.
    pub(crate) async fn start_settled(&self, app: &App, bot_id: &str) {
        {
            let state = lock(&self.state);
            if !state.ready || state.quitting || state.shutting_down {
                return;
            }
        }
        let result = self
            .serial(bot_id, async {
                if settings::bot(&app.db, bot_id)
                    .await?
                    .is_some_and(|bot| bot.enabled)
                {
                    self.restart_if_changed(app, bot_id).await?;
                    self.ensure_now(app, bot_id, false).await?;
                }
                Ok(())
            })
            .await;
        if let Err(error) = result {
            tracing::warn!(%error, bot = bot_id, "could not finish bot startup");
        }
    }

    /// Runs `task` in `bot_id`'s queue.
    pub(crate) async fn serial<T>(
        &self,
        bot_id: &str,
        task: impl Future<Output = AppResult<T>>,
    ) -> AppResult<T> {
        let queue = Arc::clone(lock(&self.queues).entry(bot_id.to_owned()).or_default());
        let result = {
            let _turn = queue.lock().await;
            task.await
        };
        let mut queues = lock(&self.queues);
        // Only the map and this call hold it, so nobody waits behind.
        if Arc::strong_count(&queue) == 2 {
            queues.remove(bot_id);
        }
        result
    }

    /// `ensure`, in the bot's queue. Timers already held for it are
    /// released once it is up, or only its output watches once it fails.
    async fn ensure_now(&self, app: &App, bot_id: &str, fresh: bool) -> AppResult<BotState> {
        // A failed read leaves the startup holds untouched: a later request
        // can still retry once discovery is ready.
        let running = current(&app.db, bot_id).await?;
        if let Some(running) = running {
            // During boot a reserved row can precede the host route. Keep
            // the startup holds intact until the agent can receive callbacks.
            if app.agents.session_of(&running.process_id).as_deref() != Some(&running.session_id) {
                return Err(refused("This bot is still starting"));
            }
            // A reattached session may have started before its predecessor
            // was adopted. Its own timers belong to a live session, so only
            // its predecessors' are held.
            let mut held = self.take_held(bot_id);
            let result = async {
                held.extend(
                    hold_previous_timers(&app.db, &app.timers, bot_id, &running.process_id).await?,
                );
                adopt_previous(app, bot_id, &running.session_id, &running.process_id).await?;
                self.adopt_held(app, bot_id, &running.session_id, &running.process_id)
                    .await?;
                state(&app.db, bot_id).await
            }
            .await;
            if result.is_err() {
                // The session is still live, so a failure to adopt its
                // predecessors' timers must not freeze its own.
                let released = app
                    .timers
                    .release_owned(&held, std::slice::from_ref(&running.process_id))
                    .await?;
                held.retain(|id| !released.contains(id));
            }
            self.settle_held(&app.timers, bot_id, &held, result.is_ok())
                .await?;
            return result;
        }
        // A stopped bot is admitted before its startup holds are touched, so
        // a refused start (discovery still running) leaves an overdue timer
        // held for the next request.
        let bot = enabled_bot(&app.db, bot_id).await?;
        let _gate = self.open().await?;
        let mut held = self.take_held(bot_id);
        let result = async {
            held.extend(hold_timers(&app.db, &app.timers, bot_id).await?);
            self.launch(app, &bot, fresh).await
        }
        .await;
        self.settle_held(&app.timers, bot_id, &held, result.is_ok())
            .await?;
        result
    }

    /// Stops the bot's session and starts it again. `process_id`, when
    /// given, must still be the bot's session, so a stale request never
    /// replaces a newer one. If the launch fails, the bot's timers resume
    /// on the stopped session, as after any stop, except pending output
    /// watches, which wait for a retry.
    async fn restart_now(
        &self,
        app: &App,
        bot_id: &str,
        fresh: bool,
        process_id: Option<&str>,
    ) -> AppResult<BotState> {
        let bot = enabled_bot(&app.db, bot_id).await?;
        let running = current(&app.db, bot_id).await?;
        if process_id.is_some()
            && running.as_ref().map(|session| session.process_id.as_str()) != process_id
        {
            return Err(refused("This bot has already restarted"));
        }
        let _gate = self.open().await?;
        let mut held = hold_timers(&app.db, &app.timers, bot_id).await?;
        if let Some(running) = &running {
            self.stop_voice_process(app, &running.process_id).await;
        }
        if let Some(running) = &running
            && let Err(error) = stop(app, &running.process_id).await
        {
            // Only the holds taken for this attempt end on a failed stop.
            app.timers.release(&held).await?;
            return Err(error);
        }
        held.extend(self.take_held(bot_id));
        let result = self.launch(app, &bot, fresh).await;
        if let Ok(state) = &result {
            tracing::info!(
                bot = bot_id,
                from = running.as_ref().map(|session| session.process_id.as_str()),
                to = state.process_id,
                fresh,
                "a bot restarted"
            );
        }
        self.settle_held(&app.timers, bot_id, &held, result.is_ok())
            .await?;
        result
    }

    /// Releases a launch's held timers once its session is up. A failed
    /// launch releases them too, except output watches: those end with
    /// their owner, so they stay held for the retry that adopts them.
    async fn settle_held(
        &self,
        timers: &Timers,
        bot_id: &str,
        held: &[String],
        launched: bool,
    ) -> AppResult<()> {
        if held.is_empty() {
            return Ok(());
        }
        if launched {
            return timers.release(held).await;
        }
        let retained = timers.output_watch_ids(held);
        let release: Vec<String> = held
            .iter()
            .filter(|id| !retained.contains(id))
            .cloned()
            .collect();
        timers.release(&release).await?;
        if !retained.is_empty() {
            let mut map = lock(&self.held);
            let ids = map.entry(bot_id.to_owned()).or_default();
            for id in retained {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        Ok(())
    }

    /// Explicitly stopping a bot process discards its output watches.
    /// The bot queue orders this with retries that can adopt them.
    pub(crate) async fn release_stopped(&self, app: &App, process_id: &str) -> AppResult<()> {
        let Some(bot_id) = self.bot_for(&app.db, process_id).await? else {
            return Ok(());
        };
        self.serial(&bot_id, async {
            self.release_stopped_now(app, &bot_id, process_id).await
        })
        .await
    }

    async fn release_stopped_now(
        &self,
        app: &App,
        bot_id: &str,
        process_id: &str,
    ) -> AppResult<()> {
        let discarded = app
            .timers
            .discard_output_owned(app, &[process_id.to_owned()])
            .await?;
        let mut map = lock(&self.held);
        if let Some(ids) = map.get_mut(bot_id) {
            ids.retain(|id| !discarded.contains(id));
            if ids.is_empty() {
                map.remove(bot_id);
            }
        }
        Ok(())
    }

    fn take_held(&self, bot_id: &str) -> Vec<String> {
        lock(&self.held).remove(bot_id).unwrap_or_default()
    }

    /// Stops every running session of a bot that was removed or turned off.
    async fn stop_all(&self, app: &App, bot_id: &str) -> AppResult<()> {
        let running: Vec<String> = sqlx::query_scalar(
            "select sessions.process_id from sessions
             join processes on processes.id = sessions.process_id
             where sessions.session_role = ? and sessions.bot_id = ?
               and sessions.exited_at is null and processes.status = 'running'",
        )
        .bind(role(bot_id))
        .bind(bot_id)
        .fetch_all(app.db.read())
        .await?;
        for process_id in running {
            self.stop_voice_process(app, &process_id).await;
            stop(app, &process_id).await?;
        }
        // Turning the bot off ends its replacement attempt, regardless of
        // which of its stopped sessions still owns a watch. Output watches
        // go for good; any other hold resumes normally.
        let owners = sessions(&app.db, bot_id, None).await?;
        app.timers.discard_output_owned(app, &owners).await?;
        app.timers.release(&self.take_held(bot_id)).await?;
        crate::settings::remove_raw(&app.db, &launch_key(bot_id)).await?;
        emit(app, bot_id).await;
        Ok(())
    }

    async fn launch(&self, app: &App, bot: &Bot, fresh: bool) -> AppResult<BotState> {
        let cwd = self.ensure_project(&app.db, bot).await?;
        // A conversation resumes only in the CLI it was started with.
        let previous = if fresh {
            None
        } else {
            previous(&app.db, &bot.id, bot.harness).await?
        };
        let request = |resume: Option<Resume>| agents::start::Request {
            harness: Some(bot.harness),
            model: bot.model.clone(),
            reasoning: bot.reasoning.clone(),
            service_tier: bot.service_tier.clone(),
            project_id: project_id(&bot.id),
            cwd: Some(cwd.clone()),
            actor_id: Some("user".to_owned()),
            session_role: role(&bot.id).to_owned(),
            bot_id: Some(bot.id.clone()),
            name: Some(bot.name.clone()),
            resume,
            ..agents::start::Request::default()
        };
        // A bot nobody has messaged yet has nothing to resume.
        if let Some((previous, resume_id)) = previous.and_then(|previous| {
            let resume_id = previous.resume_id.clone()?;
            Some((previous, resume_id))
        }) && conversation_saved(bot.harness, &cwd, &resume_id)
        {
            let resumed = agents::start::start(
                app,
                request(Some(Resume {
                    resume_id: resume_id.clone(),
                    resumed_conversation_id: None,
                    source_session_id: Some(previous.session_id.clone()),
                    reconnect_mcp: false,
                    restore_saved_settings: false,
                    restart_activity_at: None,
                })),
            )
            .await;
            match resumed {
                Ok(launched) => return self.launched(app, &bot.id, launched).await,
                // Codex returned a thread ID before its first turn saved a
                // rollout. Nothing native exists to keep, so start fresh.
                Err(AppError::Internal(ref error))
                    if error.downcast_ref::<UnmaterialisedThread>().is_some() =>
                {
                    tracing::warn!(
                        bot = bot.id,
                        resume_id,
                        "a bot's Codex conversation was never saved; starting fresh"
                    );
                }
                // A failed instruction refresh is a failed Codex resume. Keep
                // the native conversation so the next attempt can retry it.
                Err(error) if bot.harness == HarnessId::Codex => return Err(error),
                // A conversation the CLI can no longer resume starts over
                // rather than leaving the bot down.
                Err(error) => {
                    tracing::warn!(%error, bot = bot.id, resume_id, "a bot's conversation could not resume");
                }
            }
        }
        let handoff = if fresh {
            None
        } else {
            let history = self.history();
            handoff::build(&app.db, &bot.id, &project_id(&bot.id), history.as_deref()).await?
        };
        if let Some(handoff) = handoff {
            lock(&self.handoffs).insert(bot.id.clone(), handoff);
        }
        let started = agents::start::start(app, request(None)).await;
        lock(&self.handoffs).remove(&bot.id);
        self.launched(app, &bot.id, started?).await
    }

    async fn launched(
        &self,
        app: &App,
        bot_id: &str,
        launched: agents::launch::Launched,
    ) -> AppResult<BotState> {
        adopt_previous(app, bot_id, &launched.session_id, &launched.process_id).await?;
        self.adopt_held(app, bot_id, &launched.session_id, &launched.process_id)
            .await?;
        emit(app, bot_id).await;
        app.bots_relay.launched(app, bot_id);
        state(&app.db, bot_id).await
    }

    /// Moves held prompts to a replacement once its host has acknowledged
    /// the same native thread, then sends them if it is idle. Predecessor
    /// prompt chains stay held across the writer transaction, so a drain in
    /// its native gap cannot re-insert a row behind the move.
    pub(crate) async fn adopt_held(
        &self,
        app: &App,
        bot_id: &str,
        session_id: &str,
        process_id: &str,
    ) -> AppResult<()> {
        let mut chains = Vec::new();
        for previous in sessions(&app.db, bot_id, Some(process_id)).await? {
            chains.push(app.agents.hold_send_chain(&previous).await);
        }
        app.agents.adopt_held(app, session_id, process_id).await?;
        let activity: Option<String> =
            sqlx::query_scalar("select activity from processes where id = ?")
                .bind(process_id)
                .fetch_optional(app.db.read())
                .await?;
        if matches!(activity.as_deref(), Some("idle" | "error")) {
            app.agents.flush_held(app, process_id, false);
        }
        drop(chains);
        Ok(())
    }

    /// The bot's hidden project and folder, kept where the TypeScript server
    /// kept them so native resume still finds the conversation.
    async fn ensure_project(&self, db: &Database, bot: &Bot) -> AppResult<String> {
        let assistant = bot.id == ASSISTANT_BOT_ID;
        let cwd = if assistant {
            self.data_dir.join("assistant")
        } else {
            self.data_dir.join("bots").join(safe(&bot.id))
        };
        {
            use std::os::unix::fs::DirBuilderExt as _;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&cwd)?;
        }
        let cwd = cwd.to_string_lossy().into_owned();
        let now = crate::time::now_iso();
        sqlx::query(
            "insert into projects (id, name, path, kind, created_at, updated_at) values (?, ?, ?, ?, ?, ?)
             on conflict(id) do update set name = excluded.name, path = excluded.path,
               kind = excluded.kind, updated_at = excluded.updated_at",
        )
        .bind(project_id(&bot.id))
        .bind(&bot.name)
        .bind(&cwd)
        .bind(if assistant { "assistant" } else { "bots" })
        .bind(&now)
        .bind(&now)
        .execute(db.write())
        .await?;
        Ok(cwd)
    }
}

/// Runs `work` in a task of its own and waits for it.
async fn detached<T: Send + 'static>(
    work: impl Future<Output = AppResult<T>> + Send + 'static,
) -> AppResult<T> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        // The caller may have gone; the work is settled either way.
        sender.send(work.await).ok();
    });
    receiver.await.map_err(|_| {
        AppError::http(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the bot's start ended before it settled",
        )
    })?
}

async fn enabled_bot(db: &Database, bot_id: &str) -> AppResult<Bot> {
    let bot = settings::bot(db, bot_id)
        .await?
        .ok_or_else(|| missing(format!("unknown bot: {bot_id}")))?;
    if !bot.enabled {
        return Err(refused(format!(
            "{} is turned off. Turn it on in Settings › Bots.",
            bot.name
        )));
    }
    Ok(bot)
}

async fn state(db: &Database, bot_id: &str) -> AppResult<BotState> {
    let current = current(db, bot_id).await?;
    Ok(BotState {
        bot_id: bot_id.to_owned(),
        process_id: current.as_ref().map(|session| session.process_id.clone()),
        session_id: current.map(|session| session.session_id),
    })
}

/// Focus mode as stored (`bot.focus.v1:<bot>`) alongside whether the bot
/// is allowed to enter it.
async fn relay_state(
    db: &Database,
    bot_id: &str,
    bot: Option<&Bot>,
    session: Option<&CurrentSession>,
    voice: BotVoiceState,
) -> AppResult<BotRelayState> {
    let focus = inbox::focus(db, bot_id).await?;
    Ok(BotRelayState {
        bot_id: bot_id.to_owned(),
        enabled: bot.is_some_and(|bot| bot.enabled),
        process_id: session.map(|session| session.process_id.clone()),
        voice,
        focus: BotFocusState {
            enabled: focus.enabled,
            since: focus.since,
            pending: inbox::list(db, bot_id, None, 0, 0).await?.total as i64,
            allowed: bot.is_some_and(|bot| bot.focus),
        },
    })
}

/// Broadcasts a bot event to local browsers and relays live bot state,
/// chat messages, and typing presence across paired hosts.
pub(crate) fn broadcast_event(app: &App, event: BotEvent) {
    if matches!(
        event,
        BotEvent::State { .. }
            | BotEvent::Message { .. }
            | BotEvent::MessageUpdated { .. }
            | BotEvent::Presence { .. }
    ) {
        crate::relay::announce_bot_event(&app.peers, &event);
    }
    app.sockets.broadcast(&ServerEvent::AssistantEvent(event));
}

/// Tells clients a bot's state changed. A failure to read it only costs
/// the live update; clients read it again on their next refresh.
async fn emit(app: &App, bot_id: &str) {
    let sent = async {
        let state = app.bots.relay_state(&app.db, bot_id).await?;
        broadcast_event(app, BotEvent::State { state });
        Ok::<_, AppError>(())
    }
    .await;
    if let Err(error) = sent {
        tracing::debug!(%error, bot = bot_id, "a bot's state could not be sent");
    }
}

/// The instructions a bot's session launches with, without a handoff:
/// what a settings change can alter in a running session.
async fn base_context(db: &Database, bot: &Bot) -> AppResult<String> {
    let memory_push = crate::memory::push::supported(Some(bot.harness.as_str()));
    let brief = BotBrief {
        name: &bot.name,
        instructions: &bot.instructions,
        digests: bot.digests,
        focus: bot.focus,
        discord: bot.discord.enabled,
    };
    if bot.id == ASSISTANT_BOT_ID {
        // Where Patterm keeps memory current, launch instructions carry none;
        // harnesses that cap them rely on reading memory with tools.
        let memory = if memory_push {
            String::new()
        } else {
            crate::memory::snapshot(
                db,
                &MemoryCaller {
                    role: Role::Assistant,
                    bot: None,
                    project_id: None,
                    session_id: None,
                    name: None,
                    harness: Some(bot.harness.as_str().to_owned()),
                },
                None,
            )
            .await?
        };
        return Ok(context::assistant(
            &memory,
            &brief,
            max_context_bytes(bot.harness),
            memory_push,
        ));
    }
    let projects = match &bot.purview {
        BotPurview::All => BotProjects::All,
        BotPurview::None => BotProjects::None,
        BotPurview::Projects { project_ids } => BotProjects::Listed(
            crate::projects::list(db)
                .await?
                .into_iter()
                .filter(|project| project_ids.contains(&project.id))
                .map(|project| (project.id, project.name))
                .collect(),
        ),
    };
    Ok(context::bot(&brief, &projects, memory_push))
}

fn context_has_memory(bot: &Bot) -> bool {
    bot.id == ASSISTANT_BOT_ID && !crate::memory::push::supported(Some(bot.harness.as_str()))
}

/// OpenCode caps launch instructions.
fn max_context_bytes(harness: HarnessId) -> Option<usize> {
    (harness == HarnessId::OpenCode).then_some(BOT_CONTEXT_BYTES)
}

/// Whether the CLI kept a conversation to resume. Claude keeps one only
/// after its first turn, in `<config>/projects/<cwd>/<id>.jsonl`.
fn conversation_saved(harness: HarnessId, cwd: &str, resume_id: &str) -> bool {
    if harness != HarnessId::Claude {
        return true;
    }
    let config = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| crate::paths::home().ok().map(|home| home.join(".claude")));
    let Some(root) = config.map(|config| config.join("projects")) else {
        return false;
    };
    let name = format!("{resume_id}.jsonl");
    let folder: String = cwd
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    if root.join(folder).join(&name).exists() {
        return true;
    }
    std::fs::read_dir(&root).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.path().join(&name).exists())
    })
}

#[derive(sqlx::FromRow)]
pub(super) struct CurrentSession {
    pub process_id: String,
    pub harness: Option<String>,
    pub session_id: String,
    pub instructions: Option<String>,
    pub is_harness: bool,
    pub hibernated: bool,
}

const CURRENT_SESSION: &str =
    "select sessions.process_id, sessions.id as session_id, sessions.harness,
       json_extract(sessions.runtime_state,
         case sessions.harness when 'codex' then '$.codexInstructions' else '$.botInstructions' end
       ) as instructions,
       coalesce(json_extract(sessions.runtime_state, '$.hostKind') = 'harness', 0) as is_harness,
       (json_extract(sessions.runtime_state, '$.hibernatedAt') is not null) as hibernated
     from sessions join processes on processes.id = sessions.process_id
     where sessions.session_role = ? and sessions.bot_id = ?
       and sessions.exited_at is null and processes.status = 'running'
     order by sessions.started_at desc, sessions.rowid desc limit 1";

pub(super) async fn current_in(
    conn: &mut sqlx::SqliteConnection,
    bot_id: &str,
) -> AppResult<Option<CurrentSession>> {
    Ok(sqlx::query_as(CURRENT_SESSION)
        .bind(role(bot_id))
        .bind(bot_id)
        .fetch_optional(&mut *conn)
        .await?)
}

async fn current(db: &Database, bot_id: &str) -> AppResult<Option<CurrentSession>> {
    let mut conn = db.read().acquire().await?;
    current_in(&mut conn, bot_id).await
}

async fn previous(
    db: &Database,
    bot_id: &str,
    harness: HarnessId,
) -> AppResult<Option<PreviousSession>> {
    Ok(sqlx::query_as(
        "select id as session_id, resume_id from sessions
         where session_role = ? and bot_id = ? and harness = ? and resume_id is not null
           and process_id is not null
         order by started_at desc limit 1",
    )
    .bind(role(bot_id))
    .bind(bot_id)
    .bind(harness.as_str())
    .fetch_optional(db.read())
    .await?)
}

async fn has_session(db: &Database, bot_id: &str) -> AppResult<bool> {
    let found: Option<i64> =
        sqlx::query_scalar("select 1 from sessions where session_role = ? and bot_id = ? limit 1")
            .bind(role(bot_id))
            .bind(bot_id)
            .fetch_optional(db.read())
            .await?;
    Ok(found.is_some())
}

/// Pauses the timers of every session the bot has had, until a new session
/// adopts them.
async fn hold_timers(db: &Database, timers: &Timers, bot_id: &str) -> AppResult<Vec<String>> {
    hold_owned_by(timers, sessions(db, bot_id, None).await?).await
}

/// Holds the timers of the bot's earlier sessions, but not its live one:
/// those belong to a healthy session that isn't being replaced.
async fn hold_previous_timers(
    db: &Database,
    timers: &Timers,
    bot_id: &str,
    process_id: &str,
) -> AppResult<Vec<String>> {
    hold_owned_by(timers, sessions(db, bot_id, Some(process_id)).await?).await
}

async fn hold_owned_by(timers: &Timers, processes: Vec<String>) -> AppResult<Vec<String>> {
    let mut held = Vec::new();
    for process_id in processes {
        held.extend(timers.hold_owner(&process_id).await?);
    }
    Ok(held)
}

/// The processes of the bot's sessions, but `except`.
async fn sessions(db: &Database, bot_id: &str, except: Option<&str>) -> AppResult<Vec<String>> {
    Ok(sqlx::query_scalar(PREVIOUS_SESSIONS)
        .bind(role(bot_id))
        .bind(bot_id)
        .bind(except)
        .fetch_all(db.read())
        .await?)
}

/// Helpers, timers and unread replies the bot's earlier sessions had belong
/// to the new one, so their reports still reach it. The earlier sessions
/// are read in the transaction that moves the helpers and replies, and
/// the timers move from the same ones.
async fn adopt_previous(
    app: &App,
    bot_id: &str,
    session_id: &str,
    process_id: &str,
) -> AppResult<()> {
    let mut tx = app.db.begin().await?;
    let target: Option<CurrentSession> = sqlx::query_as(CURRENT_SESSION)
        .bind(role(bot_id))
        .bind(bot_id)
        .fetch_optional(&mut *tx)
        .await?;
    if !target
        .is_some_and(|target| target.session_id == session_id && target.process_id == process_id)
    {
        return Ok(());
    }
    let previous: Vec<String> = sqlx::query_scalar(PREVIOUS_SESSIONS)
        .bind(role(bot_id))
        .bind(bot_id)
        .bind(process_id)
        .fetch_all(&mut *tx)
        .await?;
    let adopted = sqlx::query(
        "update processes set parent_process_id = ?
         where id <> ? and parent_process_id in (
           select distinct process_id from sessions
           where session_role = ? and bot_id = ? and process_id is not null
             and process_id is not ?)",
    )
    .bind(process_id)
    .bind(process_id)
    .bind(role(bot_id))
    .bind(bot_id)
    .bind(process_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let replies = crate::notifications::transfer_unread_replies_in(
        &mut tx, &previous, process_id, session_id,
    )
    .await?;
    tx.commit().await?;
    if adopted > 0 {
        events::dispatch(
            app,
            DataChanged {
                topics: vec![ChangeTopic::Workbench],
            },
        )
        .await;
    }
    if replies > 0 {
        crate::notifications::counts_changed(app).await;
    }
    if !previous.is_empty() {
        app.timers
            .transfer_owner(app, &previous, process_id, session_id)
            .await?;
    }
    Ok(())
}

const PREVIOUS_SESSIONS: &str = "select distinct process_id from sessions
     where session_role = ? and bot_id = ? and process_id is not null and process_id is not ?";

fn launch_key(bot_id: &str) -> String {
    format!("bot.launch.v1:{bot_id}")
}

async fn launch_record(db: &Database, bot_id: &str) -> AppResult<Option<Launch>> {
    Ok(crate::settings::read_raw(db, &launch_key(bot_id))
        .await?
        .and_then(|json| serde_json::from_str(&json).ok()))
}

/// Establishes a comparison point for a session without recorded instructions.
async fn record_legacy_launch(
    app: &App,
    bot_id: &str,
    process_id: &str,
    instructions: &str,
) -> AppResult<()> {
    let launch = Launch {
        process_id: process_id.to_owned(),
        instructions: instructions.to_owned(),
    };
    crate::settings::write_raw(
        app,
        &launch_key(bot_id),
        &serde_json::to_string(&launch)?,
        &[],
    )
    .await
}

fn digest(text: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(text.trim().as_bytes()))
}

async fn stop(app: &App, process_id: &str) -> AppResult<()> {
    app.agents.stop(app, process_id).await
}

fn refused(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::CONFLICT, message.into())
}

fn missing(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::NOT_FOUND, message.into())
}

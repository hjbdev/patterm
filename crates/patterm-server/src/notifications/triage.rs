//! Turn digests and quiet-probability triage for Integrated turn notices,
//! from the TypeScript `NotificationTriage`.
//!
//! A digest follows each agent's conversation: the user row that started the
//! turn, the last assistant message and the last few tool names. A dropped
//! stream or a host resync marks it lost, so that turn is announced as before
//! until a new user row starts the next one. When a turn ends, a small
//! logistic model estimates how routine it looks; a quiet turn stays in the
//! app instead of toasting and pushing. The setting is off by default.
//!
//! The digest keeps only what the model reads. A bot's reply and whether a
//! turn was silent are shaping for its own notice (M7), on top of the same
//! rows.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, MutexGuard};

use patterm_protocol::conversation::{Change, Message, MessageKind, Role, Tool};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

/// Turns scoring at least this are routine enough to stay in the app. Chosen
/// on held-out data to silence about two thirds of routine turns while losing
/// roughly one wanted ping in seventy.
pub const QUIET_THRESHOLD: f64 = 0.75;
const MESSAGE_LIMIT: usize = 3000;
const TOOL_LIMIT: usize = 3;
const TURN_LIMIT: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnStarter {
    User,
    Agent,
    Timer,
    System,
    Unknown,
}

impl TurnStarter {
    fn name(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
            Self::Timer => "timer",
            Self::System => "system",
            Self::Unknown => "unknown",
        }
    }
}

/// What the model sees of one Integrated turn.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnDigest {
    pub started_by: TurnStarter,
    pub final_message: String,
    /// The last few tool names, oldest first.
    pub tools: Vec<String>,
    pub tool_count: usize,
}

#[derive(Clone, Debug)]
struct TurnState {
    started_by: TurnStarter,
    final_message: String,
    tools: Vec<String>,
    tool_count: usize,
    start_id: Option<String>,
    tool_ids: HashSet<String>,
    /// The stream dropped mid-turn, so rows may be missing until the next one.
    lost: bool,
}

impl TurnState {
    fn unknown() -> Self {
        Self {
            started_by: TurnStarter::Unknown,
            final_message: String::new(),
            tools: Vec::new(),
            tool_count: 0,
            start_id: None,
            tool_ids: HashSet::new(),
            lost: false,
        }
    }
}

/// Keeps the current turn of each Integrated agent from its conversation
/// stream. Rows from subagents (with a parent row) belong to that subagent,
/// not the turn. After a lost connection the provider recovers from a
/// snapshot without replaying rows, so that turn has no digest.
#[derive(Debug, Default)]
pub struct TurnDigests {
    /// Oldest first, so agents that have gone quiet fall out.
    turns: Vec<(String, TurnState)>,
}

impl TurnDigests {
    pub fn observe(&mut self, process_id: &str, change: &Change) {
        match change {
            Change::Reconnecting => self.current(process_id).lost = true,
            // Every Rust conversation error is terminal for its stream: a
            // harness exit or a failed reconnect, never a recoverable turn
            // error the rows survive.
            Change::Error { .. } => self.current(process_id).lost = true,
            Change::Replace { message } => self.message(process_id, message),
            _ => {}
        }
    }

    /// A host resync or epoch rewind: rows before the new snapshot may be
    /// missing, and a user row that started this turn may never arrive.
    pub fn resync(&mut self, process_id: &str) {
        self.current(process_id).lost = true;
    }

    /// The session ended: its digest and tool IDs are no longer needed.
    pub fn forget(&mut self, process_id: &str) {
        self.turns.retain(|(id, _)| id != process_id);
    }

    /// The turn a finished notice is about, or none when the stream wasn't
    /// followed or the turn said nothing.
    pub fn get(&self, process_id: &str) -> Option<TurnDigest> {
        let turn = self.find(process_id)?;
        (!turn.final_message.is_empty() && !turn.lost).then(|| TurnDigest {
            started_by: turn.started_by,
            final_message: turn.final_message.clone(),
            tools: turn.tools.clone(),
            tool_count: turn.tool_count,
        })
    }

    fn message(&mut self, process_id: &str, message: &Message) {
        if message.parent_id.is_some() {
            return;
        }
        match (message.role, message.kind) {
            (Role::User, MessageKind::Text) => self.start(process_id, message),
            (Role::Assistant, MessageKind::Text) if !message.text.trim().is_empty() => {
                self.say(process_id, &message.text);
            }
            (Role::Assistant, MessageKind::Tool) => {
                if let Some(tool) = message.tool.as_ref().filter(|tool| !tool.name.is_empty()) {
                    self.tool(process_id, &message.id, tool);
                }
            }
            _ => {}
        }
    }

    fn start(&mut self, process_id: &str, message: &Message) {
        if self
            .find(process_id)
            .is_some_and(|turn| turn.start_id.as_deref() == Some(message.id.as_str()))
        {
            return;
        }
        let state = TurnState {
            started_by: turn_starter(&message.text),
            start_id: Some(message.id.clone()),
            ..TurnState::unknown()
        };
        self.insert(process_id, state);
    }

    /// A turn already running when Patterm started; its starter is unknown.
    fn current(&mut self, process_id: &str) -> &mut TurnState {
        if let Some(index) = self.turns.iter().position(|(id, _)| id == process_id) {
            return &mut self.turns[index].1;
        }
        self.insert(process_id, TurnState::unknown());
        let index = self.turns.len() - 1;
        &mut self.turns[index].1
    }

    /// Adds or replaces a process's state, evicting the oldest process at the
    /// bound whichever row or loss created it.
    fn insert(&mut self, process_id: &str, state: TurnState) {
        self.turns.retain(|(id, _)| id != process_id);
        if self.turns.len() >= TURN_LIMIT {
            self.turns.remove(0);
        }
        self.turns.push((process_id.to_owned(), state));
    }

    fn say(&mut self, process_id: &str, text: &str) {
        self.current(process_id).final_message = truncate_utf16(text, MESSAGE_LIMIT);
    }

    fn tool(&mut self, process_id: &str, id: &str, tool: &Tool) {
        let turn = self.current(process_id);
        if !turn.tool_ids.insert(id.to_owned()) {
            return;
        }
        turn.tool_count += 1;
        turn.tools.push(tool_identity(tool));
        if turn.tools.len() > TOOL_LIMIT {
            turn.tools.remove(0);
        }
    }

    fn find(&self, process_id: &str) -> Option<&TurnState> {
        self.turns
            .iter()
            .find(|(id, _)| id == process_id)
            .map(|(_, turn)| turn)
    }
}

static DIGESTS: LazyLock<Mutex<TurnDigests>> = LazyLock::new(|| Mutex::new(TurnDigests::default()));

fn digests() -> MutexGuard<'static, TurnDigests> {
    DIGESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn observe(process_id: &str, change: &Change) {
    digests().observe(process_id, change);
}

/// The host rewound or resynced this session before a fresh snapshot is
/// followed.
pub fn resync(process_id: &str) {
    digests().resync(process_id);
}

/// The process's session ended.
pub fn forget(process_id: &str) {
    digests().forget(process_id);
}

/// Who sent the user row that started a turn. Agent messages, timers and
/// harness output arrive as user rows with these prefixes.
pub fn turn_starter(text: &str) -> TurnStarter {
    let text = text.trim_start();
    if ["[message from process_", "[report from process_"]
        .iter()
        .any(|prefix| text.starts_with(prefix))
        || [
            "[agent message from process_",
            "[agent report from process_",
        ]
        .iter()
        .any(|prefix| text.starts_with(prefix))
    {
        return TurnStarter::Agent;
    }
    if text.starts_with("[Patterm timer ") {
        return TurnStarter::Timer;
    }
    if text.starts_with("[Patterm routine ")
        || text.starts_with("[Patterm notifications]")
        || text.starts_with("<task-notification")
        || text.starts_with("<local-command-stdout")
        || text.starts_with("<command-name>/compact")
    {
        return TurnStarter::System;
    }
    TurnStarter::User
}

/// Codex projects MCP, dynamic and shell calls under generic names. The model
/// learned native names (`mcp__<server>__<tool>`, `exec`), so map back to
/// them.
fn tool_identity(tool: &Tool) -> String {
    let text = |key: &str| {
        tool.input
            .as_ref()
            .and_then(|input| input.get(key))
            .and_then(Value::as_str)
    };
    let name = text("tool").unwrap_or("");
    let server = text("server").or_else(|| text("namespace")).unwrap_or("");
    if matches!(tool.name.as_str(), "mcpToolCall" | "dynamicToolCall") && !name.is_empty() {
        return if server.is_empty() {
            name.to_owned()
        } else {
            format!("mcp__{server}__{name}")
        };
    }
    if tool.name == "commandExecution" {
        return "exec".to_owned();
    }
    tool.name.clone()
}

/// `JS: text.slice(0, limit)`. A Rust string can't hold half a surrogate
/// pair, so a limit falling inside one leaves the whole character.
fn truncate_utf16(text: &str, limit: usize) -> String {
    let mut units = 0;
    text.char_indices()
        .take_while(|(_, character)| {
            units += character.len_utf16();
            units <= limit
        })
        .last()
        .map_or_else(String::new, |(index, character)| {
            text[..index + character.len_utf8()].to_owned()
        })
}

/// Probability that a finished turn is routine and can stay quiet. Mirrors
/// the scikit-learn pipeline it was trained with: sublinear TF-IDF over
/// lowercase words and word pairs, L2-normalised; plain TF-IDF over tool
/// names.
pub fn quiet_probability(turn: &TurnDigest, waiting: bool) -> f64 {
    let model = &*MODEL;
    let mut z = model.weights.intercept;
    z += tfidf(
        message_terms(&turn.final_message)
            .iter()
            .map(String::as_str),
        &model.words,
        &model.weights.word_idf,
        &model.weights.word_coef,
        true,
    );
    let tools: Vec<String> = turn
        .tools
        .iter()
        .map(|name| {
            name.replacen("mcp__patterm__", "patterm_", 1)
                .to_lowercase()
        })
        .collect();
    z += tfidf(
        tools.iter().map(String::as_str),
        &model.tools,
        &model.weights.tool_idf,
        &model.weights.tool_coef,
        false,
    );
    let meta = [
        (format!("started_by={}", turn.started_by.name()), 1.0),
        ("patterm_wait".to_owned(), f64::from(waiting)),
        ("no_tools".to_owned(), f64::from(turn.tool_count == 0)),
        (
            "ends_with_question".to_owned(),
            f64::from(turn.final_message.trim_end().ends_with('?')),
        ),
        (
            "length".to_owned(),
            (utf16_len(&turn.final_message).min(MESSAGE_LIMIT) as f64) / (MESSAGE_LIMIT as f64),
        ),
    ];
    for (name, value) in meta {
        z += value * model.weights.meta.get(&name).copied().unwrap_or(0.0);
    }
    1.0 / (1.0 + (-z).exp())
}

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// scikit-learn's default analyzer: lowercase tokens matching `(?u)\b\w\w+\b`,
/// then word pairs. Python's `\w` is letters, numbers and underscore;
/// combining marks split a token, as they do there.
pub fn message_terms(text: &str) -> Vec<String> {
    static TOKEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\p{L}\p{N}_]{2,}").expect("the token pattern is valid"));
    let lower = text.to_lowercase();
    let tokens: Vec<&str> = TOKEN
        .find_iter(&lower)
        .map(|token| token.as_str())
        .collect();
    let mut terms: Vec<String> = tokens.iter().map(|token| (*token).to_owned()).collect();
    for pair in tokens.windows(2) {
        terms.push(format!("{} {}", pair[0], pair[1]));
    }
    terms
}

fn tfidf<'a>(
    terms: impl IntoIterator<Item = &'a str>,
    index: &HashMap<String, usize>,
    idf: &[f64],
    coef: &[f64],
    sublinear: bool,
) -> f64 {
    // Insertion order, as a JavaScript Map keeps it, so the floating-point
    // sums match the weights' training pipeline.
    let mut counts: Vec<(usize, usize)> = Vec::new();
    for term in terms {
        let Some(&j) = index.get(term) else {
            continue;
        };
        match counts.iter_mut().find(|(index, _)| *index == j) {
            Some((_, count)) => *count += 1,
            None => counts.push((j, 1)),
        }
    }
    let mut norm = 0.0;
    let mut dot = 0.0;
    for (j, count) in counts {
        let value = (if sublinear {
            1.0 + (count as f64).ln()
        } else {
            count as f64
        }) * idf[j];
        norm += value * value;
        dot += value * coef[j];
    }
    if norm == 0.0 { 0.0 } else { dot / norm.sqrt() }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Weights {
    words: Vec<String>,
    word_idf: Vec<f64>,
    word_coef: Vec<f64>,
    tools: Vec<String>,
    tool_idf: Vec<f64>,
    tool_coef: Vec<f64>,
    meta: HashMap<String, f64>,
    intercept: f64,
}

struct Model {
    weights: Weights,
    words: HashMap<String, usize>,
    tools: HashMap<String, usize>,
}

static MODEL: LazyLock<Model> = LazyLock::new(|| {
    let weights: Weights = serde_json::from_str(include_str!("triage_weights.json"))
        .expect("the bundled triage weights are valid");
    let index = |terms: &[String]| {
        terms
            .iter()
            .enumerate()
            .map(|(index, term)| (term.clone(), index))
            .collect()
    };
    let words = index(&weights.words);
    let tools = index(&weights.tools);
    Model {
        weights,
        words,
        tools,
    }
});

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TriageDecision {
    Disabled,
    NoTranscript,
    Model {
        quiet: bool,
        probability: f64,
        waiting: bool,
    },
}

impl TriageDecision {
    pub fn quiet(self) -> bool {
        matches!(self, Self::Model { quiet: true, .. })
    }
}

/// Decides whether a finished Integrated turn is worth a toast and a push.
/// Without a transcript, or with the setting off, the turn is announced as
/// before.
pub fn decide(process_id: &str, waiting: bool, enabled: bool) -> TriageDecision {
    if !enabled {
        return TriageDecision::Disabled;
    }
    let turn = digests().get(process_id);
    decide_turn(turn.as_ref(), waiting)
}

fn decide_turn(turn: Option<&TurnDigest>, waiting: bool) -> TriageDecision {
    let Some(turn) = turn else {
        return TriageDecision::NoTranscript;
    };
    let probability = quiet_probability(turn, waiting);
    TriageDecision::Model {
        quiet: probability >= QUIET_THRESHOLD,
        probability,
        waiting,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str, role: Role, kind: MessageKind, text: &str) -> Message {
        Message::new(id, role, kind, text)
    }

    fn tool_message(id: &str, name: &str) -> Message {
        let mut message = message(id, Role::Assistant, MessageKind::Tool, "");
        message.tool = Some(Tool::new(name));
        message
    }

    fn observe_for(digests: &mut TurnDigests, process_id: &str, message: Message) {
        digests.observe(
            process_id,
            &Change::Replace {
                message: Box::new(message),
            },
        );
    }

    fn observe(digests: &mut TurnDigests, message: Message) {
        observe_for(digests, "agent", message);
    }

    #[test]
    fn starters_match_the_typescript_prefixes() {
        assert_eq!(turn_starter("Can you fix the pager?"), TurnStarter::User);
        assert_eq!(
            turn_starter("[report from process_12: completed]\nGREEN"),
            TurnStarter::Agent
        );
        assert_eq!(
            turn_starter("[message from process_7]\nRebase first"),
            TurnStarter::Agent
        );
        assert_eq!(
            turn_starter("[agent message from process_7]\nStill here"),
            TurnStarter::Agent
        );
        assert_eq!(
            turn_starter("[Patterm timer timer_1 (reviews): condition met]"),
            TurnStarter::Timer
        );
        assert_eq!(
            turn_starter("<task-notification>\n<task-id>b1</task-id>"),
            TurnStarter::System
        );
        assert_eq!(
            turn_starter("[Patterm routine nightly] Run"),
            TurnStarter::System
        );
        assert_eq!(
            turn_starter("[Patterm notifications] You have new mail"),
            TurnStarter::System
        );
        assert_eq!(turn_starter("<command-name>/compact"), TurnStarter::System);
    }

    #[test]
    fn the_digest_keeps_the_current_turn() {
        let mut digests = TurnDigests::default();
        assert_eq!(digests.get("agent"), None);

        observe(
            &mut digests,
            message(
                "u1",
                Role::User,
                MessageKind::Text,
                "[report from process_3: completed] done",
            ),
        );
        observe(&mut digests, tool_message("t1", "Bash"));
        observe(&mut digests, tool_message("t1", "Bash"));
        let mut subagent = tool_message("s1", "Read");
        subagent.parent_id = Some("t1".to_owned());
        observe(&mut digests, subagent);
        observe(
            &mut digests,
            message("a1", Role::Assistant, MessageKind::Text, "Still"),
        );
        observe(
            &mut digests,
            message(
                "a1",
                Role::Assistant,
                MessageKind::Text,
                "Still waiting on Fable.",
            ),
        );
        observe(
            &mut digests,
            tool_message("t2", "mcp__patterm__timer_fire_when_reported_all"),
        );

        assert_eq!(
            digests.get("agent"),
            Some(TurnDigest {
                started_by: TurnStarter::Agent,
                final_message: "Still waiting on Fable.".to_owned(),
                tools: vec![
                    "Bash".to_owned(),
                    "mcp__patterm__timer_fire_when_reported_all".to_owned(),
                ],
                tool_count: 2,
            })
        );

        // A replay of the starting row keeps the turn; a new one starts
        // another.
        observe(
            &mut digests,
            message(
                "u1",
                Role::User,
                MessageKind::Text,
                "[report from process_3: completed] done",
            ),
        );
        assert_eq!(digests.get("agent").expect("the turn").tool_count, 2);
        observe(
            &mut digests,
            message("u2", Role::User, MessageKind::Text, "Ship it"),
        );
        assert_eq!(digests.get("agent"), None);
        observe(
            &mut digests,
            message("a2", Role::Assistant, MessageKind::Text, "Merged."),
        );
        assert_eq!(
            digests.get("agent").expect("the turn").started_by,
            TurnStarter::User
        );
    }

    #[test]
    fn a_lost_stream_has_no_digest_until_the_next_turn() {
        let mut digests = TurnDigests::default();
        observe(
            &mut digests,
            message("u1", Role::User, MessageKind::Text, "Ship it"),
        );
        observe(
            &mut digests,
            message(
                "a1",
                Role::Assistant,
                MessageKind::Text,
                "Still waiting on the reviewers.",
            ),
        );
        digests.observe("agent", &Change::Reconnecting);
        assert_eq!(digests.get("agent"), None);

        observe(
            &mut digests,
            message("u1", Role::User, MessageKind::Text, "Ship it"),
        );
        assert_eq!(digests.get("agent"), None);
        observe(
            &mut digests,
            message("u2", Role::User, MessageKind::Text, "Next one"),
        );
        observe(
            &mut digests,
            message("a2", Role::Assistant, MessageKind::Text, "On it."),
        );
        assert_eq!(
            digests.get("agent").expect("the turn").final_message,
            "On it."
        );
        digests.observe(
            "agent",
            &Change::Error {
                detail: "the host stopped".to_owned(),
            },
        );
        assert_eq!(digests.get("agent"), None);
    }

    #[test]
    fn a_resync_lost_turn_is_not_scored_until_a_new_user_row() {
        let mut digests = TurnDigests::default();
        observe(
            &mut digests,
            message("u1", Role::User, MessageKind::Text, "Ship it"),
        );
        observe(
            &mut digests,
            message(
                "a1",
                Role::Assistant,
                MessageKind::Text,
                "Still waiting on the reviewers.",
            ),
        );
        digests.observe("agent", &Change::Pending);
        assert!(digests.get("agent").is_some(), "pending is not a loss");

        digests.resync("agent");
        assert_eq!(digests.get("agent"), None);
        // The user row that started this turn may never arrive after a gap.
        observe(
            &mut digests,
            message(
                "a2",
                Role::Assistant,
                MessageKind::Text,
                "Still waiting on the reviewers.",
            ),
        );
        assert_eq!(digests.get("agent"), None);

        observe(
            &mut digests,
            message("u2", Role::User, MessageKind::Text, "Next one"),
        );
        observe(
            &mut digests,
            message("a3", Role::Assistant, MessageKind::Text, "Done and pushed."),
        );
        assert_eq!(
            digests.get("agent").expect("the new turn").started_by,
            TurnStarter::User
        );
    }

    #[test]
    fn every_insertion_respects_the_turn_bound() {
        let mut digests = TurnDigests::default();
        for i in 0..TURN_LIMIT {
            observe_for(
                &mut digests,
                &format!("p{i}"),
                message(
                    &format!("a{i}"),
                    Role::Assistant,
                    MessageKind::Text,
                    "working",
                ),
            );
        }
        assert_eq!(digests.turns.len(), TURN_LIMIT);
        assert!(digests.find("p0").is_some());

        observe_for(
            &mut digests,
            &format!("p{TURN_LIMIT}"),
            message("last", Role::Assistant, MessageKind::Text, "working"),
        );
        assert_eq!(digests.turns.len(), TURN_LIMIT);
        assert!(digests.find("p0").is_none());

        let lost = TURN_LIMIT + 1;
        digests.resync(&format!("p{lost}"));
        assert_eq!(digests.turns.len(), TURN_LIMIT);
        assert!(digests.find("p1").is_none());
        assert!(digests.find(&format!("p{lost}")).is_some());
        assert_eq!(digests.get(&format!("p{lost}")), None);
    }

    #[test]
    fn forgetting_a_process_drops_its_digest() {
        let mut digests = TurnDigests::default();
        observe(
            &mut digests,
            message("u1", Role::User, MessageKind::Text, "Ship it"),
        );
        observe(
            &mut digests,
            message("a1", Role::Assistant, MessageKind::Text, "Done."),
        );
        assert!(digests.get("agent").is_some());
        digests.forget("agent");
        assert!(digests.turns.is_empty());
        assert_eq!(digests.get("agent"), None);
    }

    #[test]
    fn codex_tool_rows_map_back_to_native_names() {
        let mut digests = TurnDigests::default();
        observe(
            &mut digests,
            message("c1", Role::User, MessageKind::Text, "Open the PR"),
        );
        let mut command = tool_message("c2", "commandExecution");
        command.tool.as_mut().expect("a tool").input =
            Some(serde_json::json!({ "command": "git push" }));
        observe(&mut digests, command);
        let mut mcp = tool_message("c3", "mcpToolCall");
        mcp.tool.as_mut().expect("a tool").input =
            Some(serde_json::json!({ "server": "patterm", "tool": "reference_attach" }));
        observe(&mut digests, mcp);
        let mut dynamic = tool_message("c4", "dynamicToolCall");
        dynamic.tool.as_mut().expect("a tool").input =
            Some(serde_json::json!({ "tool": "lookup" }));
        observe(&mut digests, dynamic);
        observe(
            &mut digests,
            message("c5", Role::Assistant, MessageKind::Text, "Opened the PR."),
        );

        assert_eq!(
            digests.get("agent").expect("the turn").tools,
            vec![
                "exec".to_owned(),
                "mcp__patterm__reference_attach".to_owned(),
                "lookup".to_owned(),
            ]
        );
    }

    #[test]
    fn tokens_match_the_training_analyzer() {
        assert_eq!(
            message_terms("Cafe\u{301} build"),
            vec!["cafe", "build", "cafe build"]
        );
        assert_eq!(message_terms("A_B ok?"), vec!["a_b", "ok", "a_b ok"]);
    }

    #[test]
    fn the_model_quiets_waiting_and_keeps_results_and_questions() {
        let quiet = [
            TurnDigest {
                started_by: TurnStarter::Agent,
                final_message: "Two reviewers are running now. I will synthesise their findings once they both report.".to_owned(),
                tools: vec!["mcp__patterm__spawn_agent".to_owned()],
                tool_count: 1,
            },
            TurnDigest {
                started_by: TurnStarter::Agent,
                final_message: "Smartypants has finished round 1. I am still waiting on Fable before I fix anything.".to_owned(),
                tools: Vec::new(),
                tool_count: 0,
            },
            TurnDigest {
                started_by: TurnStarter::User,
                final_message: "The full test run is still going in the background. I will check the result when it finishes.".to_owned(),
                tools: vec!["Bash".to_owned()],
                tool_count: 1,
            },
        ];
        let loud = [
            TurnDigest {
                started_by: TurnStarter::User,
                final_message: "Which of the three layouts do you want me to build?".to_owned(),
                tools: Vec::new(),
                tool_count: 0,
            },
            TurnDigest {
                started_by: TurnStarter::User,
                final_message: "Done. I fixed the off-by-one in the pager and pushed it to main.".to_owned(),
                tools: vec!["Edit".to_owned(), "Bash".to_owned()],
                tool_count: 2,
            },
            TurnDigest {
                started_by: TurnStarter::User,
                final_message: "I have opened the PR: it adds the retry and the tests pass. Merging is your call.".to_owned(),
                tools: vec!["Bash".to_owned(), "Bash".to_owned()],
                tool_count: 2,
            },
        ];
        for turn in &quiet {
            assert!(
                quiet_probability(turn, false) >= QUIET_THRESHOLD,
                "quiet: {}",
                turn.final_message
            );
        }
        for turn in &loud {
            assert!(
                quiet_probability(turn, false) < QUIET_THRESHOLD,
                "announced: {}",
                turn.final_message
            );
        }

        let relay = TurnDigest {
            started_by: TurnStarter::Agent,
            final_message: "Round 2 came back red with three real bugs. I have fixed all three and sent it back for another review.".to_owned(),
            tools: vec!["Bash".to_owned()],
            tool_count: 1,
        };
        assert!(quiet_probability(&relay, true) > quiet_probability(&relay, false));
        assert!(
            quiet_probability(&loud[0], true) < QUIET_THRESHOLD,
            "a question is announced even while waiting"
        );
    }

    #[test]
    fn decisions_follow_the_setting_and_the_transcript() {
        let turn = TurnDigest {
            started_by: TurnStarter::Agent,
            final_message: "Two reviewers are running now. I will synthesise their findings once they both report.".to_owned(),
            tools: vec!["mcp__patterm__spawn_agent".to_owned()],
            tool_count: 1,
        };
        assert!(decide_turn(Some(&turn), false).quiet());
        assert_eq!(
            decide_turn(Some(&turn), false),
            TriageDecision::Model {
                quiet: true,
                probability: quiet_probability(&turn, false),
                waiting: false,
            }
        );
        assert_eq!(decide_turn(None, true), TriageDecision::NoTranscript);

        let question = TurnDigest {
            started_by: TurnStarter::User,
            final_message: "Which of the three layouts do you want me to build?".to_owned(),
            tools: Vec::new(),
            tool_count: 0,
        };
        let decision = decide_turn(Some(&question), true);
        assert!(!decision.quiet());
        assert_eq!(
            decision,
            TriageDecision::Model {
                quiet: false,
                probability: quiet_probability(&question, true),
                waiting: true,
            }
        );
    }

    #[test]
    fn the_weights_are_a_consistent_data_table() {
        let model = &*MODEL;
        assert_eq!(model.weights.words.len(), model.weights.word_idf.len());
        assert_eq!(model.weights.words.len(), model.weights.word_coef.len());
        assert_eq!(model.weights.tools.len(), model.weights.tool_idf.len());
        assert_eq!(model.weights.tools.len(), model.weights.tool_coef.len());
        assert_eq!(model.words.len(), model.weights.words.len());
        assert_eq!(model.tools.len(), model.weights.tools.len());
    }
}

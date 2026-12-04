use std::collections::{HashSet, VecDeque};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::{
    Invoke, Subagent, SubagentEvent, Tail, TaskStatus, Tracker, first_line, regex, text_field,
    transcript_path,
};
use crate::acp::receipt::is_conversation_id;

const MAX_OBSERVED_INVOKES: usize = 200;

impl Tracker {
    /// Follows an ACP tool call that may start or steer background agents.
    pub fn observe_tool_call(
        &mut self,
        tool_call_id: &str,
        name: &str,
        input: &Map<String, Value>,
        output: &str,
        raw_output: Option<&Value>,
    ) {
        match name {
            "invoke_subagent" => self.observe_invoke(tool_call_id, input, output, raw_output),
            "run_workflow" => {
                let description = text_field(input, "Description")
                    .map(str::trim)
                    .filter(|text| !text.is_empty());
                if let Some(step) = raw_output
                    .and_then(workflow_step_of)
                    .or_else(|| workflow_step(output))
                {
                    self.register_workflow(&step, description.unwrap_or("Workflow"));
                }
                self.sync(false);
            }
            "swarm" => {
                if let Some(member) = raw_output
                    .and_then(swarm_member_of)
                    .or_else(|| swarm_member(output))
                {
                    self.add_owned(&member);
                }
                self.sync_swarm();
                self.note_tasks();
            }
            "send_message" => {
                let recipient = text_field(input, "Recipient")
                    .unwrap_or_default()
                    .to_owned();
                if let Some(subagent) = self.subagent_mut(&recipient) {
                    subagent.status = TaskStatus::Running;
                    subagent.last_step_final = false;
                    self.note_tasks();
                }
            }
            "manage_subagents" => {
                self.manage(input);
                self.note_tasks();
            }
            _ => {}
        }
    }

    fn observe_invoke(
        &mut self,
        tool_call_id: &str,
        input: &Map<String, Value>,
        output: &str,
        raw_output: Option<&Value>,
    ) {
        let prior = self
            .observed
            .iter()
            .find(|invoke| invoke.tool_call_id == tool_call_id)
            .cloned()
            .unwrap_or_default();
        let label = invoke_label(input);
        let kind = invoke_kind(input);
        let pick = |fresh: String, earlier: String| if fresh.is_empty() { earlier } else { fresh };
        let invoke = Invoke {
            tool_call_id: tool_call_id.to_owned(),
            label: if label != "Subagent" || prior.label.is_empty() {
                label
            } else {
                prior.label
            },
            kind: if kind != "subagent" || prior.kind.is_empty() {
                kind
            } else {
                prior.kind
            },
            role: pick(
                text_field(input, "Role").unwrap_or_default().to_owned(),
                prior.role,
            ),
            prompt: pick(
                text_field(input, "Prompt").unwrap_or_default().to_owned(),
                prior.prompt,
            ),
        };
        self.observed
            .retain(|known| known.tool_call_id != tool_call_id);
        self.observed.push(invoke.clone());
        if self.observed.len() > MAX_OBSERVED_INVOKES {
            self.observed.remove(0);
        }
        let direct = raw_output
            .and_then(subagent_id_of)
            .or_else(|| subagent_id_of(&Value::String(output.to_owned())))
            .filter(|id| *id != self.session_id);
        if let Some(existing) = self.links.get(tool_call_id).cloned() {
            if let Some(direct) = direct.clone().filter(|direct| *direct != existing) {
                match self.subagent_index(&existing) {
                    Some(index) => self.detach(index, false),
                    None => {
                        self.links.remove(tool_call_id);
                    }
                }
                self.register(&direct, Some(tool_call_id), &invoke, true);
                self.sync(false);
                return;
            }
            let Some(index) = self.subagent_index(&existing) else {
                return;
            };
            if direct.as_deref() == Some(existing.as_str()) {
                self.subagents[index].authoritative = true;
            } else if !self.subagents[index].authoritative
                && match_score(&invoke, &self.subagents[index]) < 0
            {
                self.detach(index, true);
                self.sync(false);
                return;
            }
            let subagent = &mut self.subagents[index];
            if subagent.label == "Subagent" {
                subagent.label.clone_from(&invoke.label);
            }
            if subagent.kind == "subagent" {
                subagent.kind.clone_from(&invoke.kind);
            }
            if subagent.role.is_empty() {
                subagent.role.clone_from(&invoke.role);
            }
            if subagent.prompt.is_empty() {
                subagent.prompt.clone_from(&invoke.prompt);
            }
            self.note_tasks();
            return;
        }
        if let Some(direct) = direct {
            self.register(&direct, Some(tool_call_id), &invoke, true);
        } else if let Some(index) = self.match_unlinked_subagent(&invoke.role, &invoke.prompt) {
            self.attach(index, &invoke, false);
        } else if let Some(pending) = self
            .unlinked
            .iter_mut()
            .find(|item| item.tool_call_id == tool_call_id)
        {
            *pending = invoke;
        } else {
            self.unlinked.push(invoke);
        }
        self.sync(false);
    }

    pub(super) fn manage(&mut self, args: &Map<String, Value>) {
        let ids: Vec<&str> = args
            .get("ConversationIds")
            .or_else(|| args.get("conversationIds"))
            .and_then(Value::as_array)
            .map(|ids| ids.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let kill_all = match text_field(args, "Action") {
            Some("kill_all") => true,
            Some("kill") => false,
            _ => return,
        };
        for subagent in &mut self.subagents {
            if subagent.status.is_live() && (kill_all || ids.contains(&subagent.id.as_str())) {
                subagent.status = TaskStatus::Stopped;
            }
        }
    }

    fn detach(&mut self, index: usize, requeue: bool) {
        let subagent = &mut self.subagents[index];
        let old = subagent.parent.take();
        subagent.authoritative = false;
        subagent.has_rows = false;
        let id = subagent.id.clone();
        if let Some(old) = &old
            && self.links.get(old) == Some(&id)
        {
            self.links.remove(old);
        }
        self.events
            .push(SubagentEvent::Detached { subagent_id: id });
        if requeue
            && let Some(old) = old
            && !self.unlinked.iter().any(|item| item.tool_call_id == old)
            && let Some(observed) = self
                .observed
                .iter()
                .find(|invoke| invoke.tool_call_id == old)
        {
            self.unlinked.push(observed.clone());
        }
    }

    fn attach(&mut self, index: usize, invoke: &Invoke, authoritative: bool) {
        let tool_call_id = invoke.tool_call_id.clone();
        self.unlinked
            .retain(|item| item.tool_call_id != tool_call_id);
        if self.subagents[index]
            .parent
            .as_ref()
            .is_some_and(|parent| *parent != tool_call_id)
        {
            self.detach(index, true);
        }
        if let Some(owner) = self.links.get(&tool_call_id).cloned()
            && owner != self.subagents[index].id
            && let Some(owner) = self.subagent_index(&owner)
        {
            self.detach(owner, false);
        }
        let subagent = &mut self.subagents[index];
        subagent.parent = Some(tool_call_id.clone());
        subagent.authoritative = authoritative;
        subagent.historical_unlinked = false;
        self.links.insert(tool_call_id, subagent.id.clone());
        if subagent.label == "Subagent" && !invoke.label.is_empty() {
            subagent.label.clone_from(&invoke.label);
        }
        if subagent.kind == "subagent" && !invoke.kind.is_empty() {
            subagent.kind.clone_from(&invoke.kind);
        }
        // Replay the child's log now its rows have a home.
        subagent.tail.rewind();
        subagent.seen_steps.clear();
        subagent.pending_tools.clear();
        subagent.send_messages = 0;
        subagent.has_rows = false;
    }

    fn match_unlinked_subagent(&self, role: &str, prompt: &str) -> Option<usize> {
        let candidates: Vec<usize> = (0..self.subagents.len())
            .filter(|&index| {
                let subagent = &self.subagents[index];
                subagent.parent.is_none()
                    && !subagent.historical_unlinked
                    && (role.is_empty() || subagent.role.is_empty() || subagent.role == role)
                    && (prompt.is_empty()
                        || subagent.prompt.is_empty()
                        || subagent.prompt == prompt)
            })
            .collect();
        let find = |test: &dyn Fn(&Subagent) -> bool| {
            candidates
                .iter()
                .copied()
                .find(|&index| test(&self.subagents[index]))
        };
        (!role.is_empty() && !prompt.is_empty())
            .then(|| find(&|subagent| subagent.role == role && subagent.prompt == prompt))
            .flatten()
            .or_else(|| {
                (!prompt.is_empty())
                    .then(|| find(&|subagent| subagent.prompt == prompt))
                    .flatten()
            })
            .or_else(|| {
                (!role.is_empty())
                    .then(|| find(&|subagent| subagent.role == role))
                    .flatten()
            })
            .or_else(|| candidates.first().copied())
    }

    pub(super) fn register(
        &mut self,
        id: &str,
        tool_call_id: Option<&str>,
        invoke: &Invoke,
        authoritative: bool,
    ) {
        if let Some(tool_call_id) = tool_call_id {
            self.unlinked
                .retain(|item| item.tool_call_id != tool_call_id);
        }
        let attaching = tool_call_id.map(|tool_call_id| Invoke {
            tool_call_id: tool_call_id.to_owned(),
            ..invoke.clone()
        });
        if let Some(index) = self.subagent_index(id) {
            let subagent = &mut self.subagents[index];
            if !invoke.role.is_empty() && (subagent.role.is_empty() || authoritative) {
                subagent.role.clone_from(&invoke.role);
            }
            if !invoke.prompt.is_empty() && (subagent.prompt.is_empty() || authoritative) {
                subagent.prompt.clone_from(&invoke.prompt);
            }
            match attaching {
                Some(link)
                    if subagent.parent.is_none()
                        || (authoritative
                            && subagent.parent.as_deref() != Some(&link.tool_call_id)) =>
                {
                    self.attach(index, &link, authoritative);
                }
                link => {
                    if authoritative
                        && link.is_some_and(|link| {
                            subagent.parent.as_deref() == Some(&link.tool_call_id)
                        })
                    {
                        subagent.authoritative = true;
                    }
                    if subagent.label == "Subagent" && !invoke.label.is_empty() {
                        subagent.label.clone_from(&invoke.label);
                    }
                    if subagent.kind == "subagent" && !invoke.kind.is_empty() {
                        subagent.kind.clone_from(&invoke.kind);
                    }
                }
            }
            return;
        }
        if let Some(tool_call_id) = tool_call_id
            && let Some(owner) = self.links.get(tool_call_id).cloned()
            && owner != id
            && let Some(owner) = self.subagent_index(&owner)
        {
            self.detach(owner, true);
        }
        self.subagents.push(Subagent {
            id: id.to_owned(),
            parent: tool_call_id.map(str::to_owned),
            label: if invoke.label.is_empty() {
                "Subagent".into()
            } else {
                invoke.label.clone()
            },
            kind: if invoke.kind.is_empty() {
                "subagent".into()
            } else {
                invoke.kind.clone()
            },
            role: invoke.role.clone(),
            prompt: invoke.prompt.clone(),
            status: TaskStatus::Running,
            detail: None,
            tail: Tail::new(transcript_path(&self.brain, id)),
            seen_steps: HashSet::new(),
            pending_tools: VecDeque::new(),
            send_messages: 0,
            consumed_send_messages: 0,
            last_step_final: false,
            authoritative: tool_call_id.is_some() && authoritative,
            historical_unlinked: false,
            has_rows: false,
        });
        if let Some(tool_call_id) = tool_call_id {
            self.links.insert(tool_call_id.to_owned(), id.to_owned());
        }
    }

    // The best-scoring queued invoke for a child, removed from the queue.
    pub(super) fn take_unlinked_invoke(
        &mut self,
        role: &str,
        prompt: &str,
        min_score: i32,
    ) -> Option<Invoke> {
        let probe = Invoke {
            role: role.to_owned(),
            prompt: prompt.to_owned(),
            ..Invoke::default()
        };
        let mut best: Option<(usize, i32)> = None;
        for (index, invoke) in self.unlinked.iter().enumerate() {
            let score = score(invoke, &probe);
            if score >= min_score && best.is_none_or(|(_, top)| score > top) {
                best = Some((index, score));
            }
        }
        best.map(|(index, _)| self.unlinked.remove(index))
    }

    pub(super) fn reconcile_unlinked(&mut self) {
        // A provisional link whose invoke has since changed its Role or
        // Prompt to contradict the child is released.
        for index in 0..self.subagents.len() {
            let subagent = &self.subagents[index];
            if subagent.authoritative {
                continue;
            }
            let Some(parent) = &subagent.parent else {
                continue;
            };
            if let Some(current) = self
                .observed
                .iter()
                .find(|invoke| invoke.tool_call_id == *parent)
                && match_score(current, subagent) < 0
            {
                self.detach(index, true);
            }
        }
        if self.unlinked.is_empty() {
            return;
        }
        // So is one a queued invoke matches strictly better, so both re-pair.
        for index in 0..self.subagents.len() {
            let subagent = &self.subagents[index];
            if subagent.authoritative {
                continue;
            }
            let Some(parent) = &subagent.parent else {
                continue;
            };
            let current = self
                .observed
                .iter()
                .find(|invoke| invoke.tool_call_id == *parent)
                .map_or(0, |invoke| match_score(invoke, subagent));
            if self
                .unlinked
                .iter()
                .any(|invoke| match_score(invoke, subagent) > current)
            {
                self.detach(index, true);
            }
        }
        // Pair unlinked children and invokes, most specific matches first.
        for min_score in [3, 2, 1, 0] {
            for index in 0..self.subagents.len() {
                let subagent = &self.subagents[index];
                if subagent.parent.is_some()
                    || subagent.historical_unlinked
                    || self.unlinked.is_empty()
                {
                    continue;
                }
                let (role, prompt) = (subagent.role.clone(), subagent.prompt.clone());
                if let Some(invoke) = self.take_unlinked_invoke(&role, &prompt, min_score) {
                    self.attach(index, &invoke, false);
                }
            }
        }
    }
}

fn score(invoke: &Invoke, other: &Invoke) -> i32 {
    match_pair((&invoke.role, &invoke.prompt), (&other.role, &other.prompt))
}

fn match_score(invoke: &Invoke, subagent: &Subagent) -> i32 {
    match_pair(
        (&invoke.role, &invoke.prompt),
        (&subagent.role, &subagent.prompt),
    )
}

// How specifically an invoke's Role and Prompt match a child's: -1 when they
// contradict, 3 when both agree, 2 on the prompt, 1 on the role.
fn match_pair((role, prompt): (&str, &str), (other_role, other_prompt): (&str, &str)) -> i32 {
    let both = |a: &str, b: &str| !a.is_empty() && !b.is_empty();
    if (both(role, other_role) && role != other_role)
        || (both(prompt, other_prompt) && prompt != other_prompt)
    {
        -1
    } else if both(role, other_role) && both(prompt, other_prompt) {
        3
    } else if both(prompt, other_prompt) {
        2
    } else if both(role, other_role) {
        1
    } else {
        0
    }
}

pub(super) fn invoke_label(input: &Map<String, Value>) -> String {
    if let Some(role) = text_field(input, "Role")
        .map(str::trim)
        .filter(|role| !role.is_empty())
    {
        return role.to_owned();
    }
    let line = first_line(text_field(input, "Prompt").unwrap_or_default());
    if line.is_empty() {
        "Subagent".into()
    } else if line.chars().count() > 80 {
        format!("{}…", line.chars().take(77).collect::<String>())
    } else {
        line
    }
}

pub(super) fn invoke_kind(input: &Map<String, Value>) -> String {
    text_field(input, "TypeName")
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .unwrap_or("subagent")
        .to_owned()
}

/// The child conversation id in an `invoke_subagent` result, structured or
/// as the plain-text JSON summary agy sometimes sends.
pub(crate) fn subagent_id_of(value: &Value) -> Option<String> {
    match value {
        Value::Object(row) => {
            let direct = row
                .get("conversationId")
                .or_else(|| row.get("conversation_id"))
                .and_then(Value::as_str);
            if let Some(id) = direct.filter(|id| is_conversation_id(id)) {
                return Some(id.to_owned());
            }
            ["output", "text", "content", "result"]
                .iter()
                .find_map(|key| row.get(*key).and_then(subagent_id_of))
        }
        Value::String(text) => CONVERSATION_FIELD
            .captures(text)
            .or_else(|| BRAIN_URI.captures(text))
            .map(|captures| captures[1].to_owned()),
        _ => None,
    }
}

pub(super) fn workflow_step(text: &str) -> Option<String> {
    WORKFLOW_TASK_ID
        .captures(text)
        .or_else(|| WORKFLOW_LOG.captures(text))
        .map(|captures| captures[1].to_owned())
}

fn workflow_step_of(value: &Value) -> Option<String> {
    workflow_step(
        &value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned),
    )
}

fn swarm_member(text: &str) -> Option<String> {
    SWARM_MEMBER
        .captures(text)
        .map(|captures| captures[1].to_owned())
}

pub(super) fn swarm_member_of(value: &Value) -> Option<String> {
    if let Some(id) = value
        .get("conversation_id")
        .and_then(Value::as_str)
        .filter(|id| is_conversation_id(id))
    {
        return Some(id.to_owned());
    }
    swarm_member(
        &value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned),
    )
}

static CONVERSATION_FIELD: LazyLock<Regex> =
    LazyLock::new(|| regex(r#""conversationId"\s*:\s*"([A-Za-z0-9_-]{1,128})""#));
static BRAIN_URI: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"/brain/([A-Za-z0-9_-]{1,128})/\.system_generated/logs/transcript\.jsonl")
});
static WORKFLOW_TASK_ID: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\btask id:\s*[A-Za-z0-9_-]+/task-(\d{1,12})\b"));
static WORKFLOW_LOG: LazyLock<Regex> = LazyLock::new(|| regex(r"\btask-(\d{1,12})\.log\b"));
static SWARM_MEMBER: LazyLock<Regex> =
    LazyLock::new(|| regex(r#""conversation_id"\s*:\s*"([A-Za-z0-9_-]{1,128})""#));

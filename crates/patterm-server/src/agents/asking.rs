//! What an Integrated agent waiting on the user asks, in one line for its
//! list row (TypeScript `IntegratedAsking`).

use patterm_protocol::conversation::{Permission, Snapshot};

/// Long enough for a question, short enough for one list row.
pub const ASKING_MAX_LENGTH: usize = 120;

/// The first pending approval, else question, else form. `None` while
/// nothing is pending.
pub fn pending_ask(snapshot: &Snapshot) -> Option<String> {
    let ask = snapshot
        .permissions
        .first()
        .map(permission_ask)
        .filter(|ask| !ask.is_empty())
        .or_else(|| {
            snapshot
                .questions
                .first()
                .and_then(|request| request.questions.first())
                .map(|question| question.question.clone())
                .filter(|question| !question.is_empty())
        })
        .or_else(|| {
            snapshot
                .forms
                .first()
                .map(|form| form.title.clone())
                .filter(|title| !title.is_empty())
        })?;
    Some(one_line(&ask))
}

/// A permission as the question it asks. A command reads best as itself;
/// an action already phrased as a question stays one.
pub fn permission_ask(permission: &Permission) -> String {
    let subagent = permission.action.strip_prefix("Subagent: ");
    let action = subagent.unwrap_or(&permission.action);
    let command = permission
        .command
        .as_deref()
        .map(first_line)
        .filter(|command| !command.is_empty());
    let target = permission
        .detail
        .as_deref()
        .map(first_line)
        .filter(|detail| !detail.is_empty())
        .or_else(|| permission.resources.first().map(String::as_str));
    let ask = match command {
        Some(command) => format!("Run {command}?"),
        None if action.ends_with('?') => action.to_owned(),
        None => {
            let parts: Vec<&str> = [Some(action), target]
                .into_iter()
                .flatten()
                .filter(|part| !part.is_empty())
                .collect();
            format!("Allow {}?", parts.join(" "))
        }
    };
    if subagent.is_some() {
        format!("Subagent: {ask}")
    } else {
        ask
    }
}

fn first_line(text: &str) -> &str {
    text.trim().split('\n').next().unwrap_or_default().trim()
}

fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= ASKING_MAX_LENGTH {
        return line;
    }
    let cut: String = line.chars().take(ASKING_MAX_LENGTH - 1).collect();
    format!("{}…", cut.trim_end())
}

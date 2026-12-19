//! What an agent is doing, as every list, dot and badge shows it.

use patterm_protocol::processes::Activity;

/// [`Activity`] plus the two states only the app works out: `Closing` and `Dead`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentActivity {
    Working,
    Thinking,
    Idle,
    Permission,
    Question,
    Error,
    /// Asked to close, and waiting for the user to allow it.
    Closing,
    /// Stopped, and listed only for its subagents or its history.
    Dead,
    /// A state this version doesn't know, from a newer paired host. Shown as idle.
    Unknown,
}

impl AgentActivity {
    /// Mid-turn.
    pub fn is_working(self) -> bool {
        matches!(self, Self::Working | Self::Thinking)
    }

    /// Stopped at a permission prompt or a question.
    pub fn awaits_input(self) -> bool {
        matches!(self, Self::Permission | Self::Question)
    }

    /// Shown as a mark, such as `?` or `✕`, instead of a ring.
    pub fn is_mark(self) -> bool {
        self.awaits_input() || matches!(self, Self::Error | Self::Closing | Self::Dead)
    }
}

impl From<&str> for AgentActivity {
    fn from(value: &str) -> Self {
        match value {
            "working" => Self::Working,
            "thinking" => Self::Thinking,
            "idle" | "" => Self::Idle,
            "permission" => Self::Permission,
            "question" => Self::Question,
            "error" => Self::Error,
            _ => Self::Unknown,
        }
    }
}

impl From<Activity> for AgentActivity {
    fn from(value: Activity) -> Self {
        match value {
            Activity::Working => Self::Working,
            Activity::Thinking => Self::Thinking,
            Activity::Idle => Self::Idle,
            Activity::Permission => Self::Permission,
            Activity::Question => Self::Question,
            Activity::Error => Self::Error,
            Activity::Unknown => Self::Unknown,
        }
    }
}

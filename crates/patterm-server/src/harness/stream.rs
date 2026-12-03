//! Where one subscribed session's events are up to.
//!
//! Each event's revision is one past the last within an epoch. Events can
//! arrive before the subscribe reply that carries the snapshot they follow,
//! so until then they're held. A gap, or a new epoch, means events were
//! lost: the session needs a fresh snapshot, never a guess.

use patterm_protocol::conversation::Event;
use patterm_protocol::harness_host::Subscribed;

/// Events held while the snapshot is on its way. A session that streams
/// more than this before its reply resubscribes instead.
const MAX_HELD: usize = 4096;

#[derive(Debug)]
pub struct Stream {
    state: State,
}

#[derive(Debug)]
enum State {
    Pending {
        held: Vec<(String, Event)>,
        overflowed: bool,
    },
    Following {
        epoch: String,
        revision: u64,
    },
}

#[derive(Debug)]
pub(super) enum Accepted {
    Apply(Vec<Event>),
    Held,
    Gap,
}

impl Stream {
    pub(super) fn pending() -> Self {
        Self {
            state: State::Pending {
                held: Vec::new(),
                overflowed: false,
            },
        }
    }

    /// Takes the snapshot, and returns the held events that follow it.
    /// Held events the snapshot doesn't lead up to are dropped; the next
    /// batch then shows the gap.
    pub(super) fn settle(&mut self, subscribed: &Subscribed) -> Vec<Event> {
        let epoch = subscribed.epoch.clone();
        let mut revision = subscribed.snapshot.revision;
        let held = match std::mem::replace(
            &mut self.state,
            State::Following {
                epoch: epoch.clone(),
                revision,
            },
        ) {
            State::Pending {
                overflowed: false,
                held,
            } => held,
            _ => return Vec::new(),
        };
        let mut follow = Vec::new();
        for (held_epoch, event) in held {
            if held_epoch != epoch || event.revision <= revision {
                continue;
            }
            if event.revision != revision + 1 {
                break;
            }
            revision = event.revision;
            follow.push(event);
        }
        self.state = State::Following { epoch, revision };
        follow
    }

    pub(super) fn accept(&mut self, epoch: &str, events: Vec<Event>) -> Accepted {
        match &mut self.state {
            State::Pending { held, overflowed } => {
                if held.len() + events.len() > MAX_HELD {
                    *overflowed = true;
                    held.clear();
                } else if !*overflowed {
                    held.extend(events.into_iter().map(|event| (epoch.to_owned(), event)));
                }
                Accepted::Held
            }
            State::Following {
                epoch: following,
                revision,
            } => {
                if following != epoch {
                    return Accepted::Gap;
                }
                let mut apply = Vec::with_capacity(events.len());
                for event in events {
                    if event.revision <= *revision {
                        continue;
                    }
                    if event.revision != *revision + 1 {
                        return Accepted::Gap;
                    }
                    *revision = event.revision;
                    apply.push(event);
                }
                Accepted::Apply(apply)
            }
        }
    }
}

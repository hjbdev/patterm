//! Scheduling for native HTTP `GET`s: the reads the user is looking at go first, background
//! reads share a few slots, identical reads queued together collapse into one, and a newer
//! hover preview replaces the one before it. Mutations and socket RPCs never pass through here.
//!
//! Declared from `native.rs`, so `super` here is the native transport.
//!
//! The scheduler is pure bookkeeping. The transport spawns what it says to start, hands back
//! each task's abort handle, and asks it on completion whether the reply is still wanted.

use std::collections::{HashMap, VecDeque};

/// Background reads allowed at once while nothing the user is looking at is loading.
pub(super) const BACKGROUND_SLOTS: usize = 4;
/// Background reads allowed at once while a workbench or conversation read is loading.
pub(super) const BACKGROUND_SLOTS_BUSY: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lane {
    /// The workbench and the open conversation. Never queued behind background reads.
    Active,
    /// Settings, history, usage and every other read.
    Background,
    /// A hover preview of another conversation. Only the newest is wanted.
    Preview,
}

/// The lane for a `GET`. Preview ids win over their conversation path.
pub(super) fn lane(id: &str, path: &str) -> Lane {
    if id.starts_with("preview:") {
        return Lane::Preview;
    }
    let base = path.split(['?', '#']).next().unwrap_or(path);
    if base == "/api/workbench" {
        return Lane::Active;
    }
    if let Some(rest) = base.strip_prefix("/api/agents/")
        && let Some((process, tail)) = rest.split_once('/')
        && !process.is_empty()
        && matches!(tail, "conversation" | "older" | "delivery")
    {
        return Lane::Active;
    }
    Lane::Background
}

/// A read the transport should start now.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Start {
    pub ticket: u64,
    pub id: String,
    pub path: String,
}

/// What a submission asks of the transport.
pub(super) struct Submitted<H> {
    /// Reads to spawn now.
    pub start: Vec<Start>,
    /// Running tasks to abort.
    pub abort: Vec<H>,
    /// Request ids that were superseded and need a failure reply, so nothing waits on them.
    pub superseded: Vec<String>,
}

struct Running<H> {
    id: String,
    path: String,
    lane: Lane,
    handle: Option<H>,
}

struct Queued {
    ticket: u64,
    id: String,
    path: String,
    lane: Lane,
}

pub(super) struct GetScheduler<H> {
    next_ticket: u64,
    running: HashMap<u64, Running<H>>,
    queued: VecDeque<Queued>,
}

impl<H> Default for GetScheduler<H> {
    fn default() -> Self {
        Self {
            next_ticket: 1,
            running: HashMap::new(),
            queued: VecDeque::new(),
        }
    }
}

impl<H> GetScheduler<H> {
    /// Accepts a `GET`. An identical `id` and `path` still waiting in the queue already covers
    /// it. One already running may have read before whatever prompted this request, so this
    /// one queues behind it and runs once it finishes, after its reply.
    pub fn submit(&mut self, id: String, path: String) -> Submitted<H> {
        let mut out = Submitted {
            start: Vec::new(),
            abort: Vec::new(),
            superseded: Vec::new(),
        };
        let lane = lane(&id, &path);
        if lane == Lane::Preview {
            self.supersede_previews(&mut out);
        } else if self.queued.iter().any(|q| q.id == id && q.path == path) {
            return out;
        }
        let ticket = self.next_ticket;
        self.next_ticket = self.next_ticket.wrapping_add(1).max(1);
        self.queued.push_back(Queued {
            ticket,
            id,
            path,
            lane,
        });
        out.start = self.drain();
        out
    }

    /// Records the abort handle of a task the transport just spawned.
    pub fn attach(&mut self, ticket: u64, handle: H) {
        if let Some(running) = self.running.get_mut(&ticket) {
            running.handle = Some(handle);
        }
    }

    /// A read finished. Returns whether its reply is still wanted, and the reads that can
    /// start now that its slot is free.
    pub fn finish(&mut self, ticket: u64) -> (bool, Vec<Start>) {
        let current = self.running.remove(&ticket).is_some();
        (current, self.drain())
    }

    /// The connection was lost. Every read issued so far belongs to it, so all of them are
    /// aborted or forgotten, and any reply that still arrives is dropped.
    pub fn disconnect(&mut self) -> Vec<H> {
        self.queued.clear();
        self.running
            .drain()
            .filter_map(|(_, running)| running.handle)
            .collect()
    }

    fn supersede_previews(&mut self, out: &mut Submitted<H>) {
        let stale: Vec<u64> = self
            .running
            .iter()
            .filter(|(_, r)| r.lane == Lane::Preview)
            .map(|(ticket, _)| *ticket)
            .collect();
        for ticket in stale {
            if let Some(running) = self.running.remove(&ticket) {
                out.abort.extend(running.handle);
                out.superseded.push(running.id);
            }
        }
        self.queued.retain(|q| {
            if q.lane == Lane::Preview {
                out.superseded.push(q.id.clone());
                false
            } else {
                true
            }
        });
    }

    fn drain(&mut self) -> Vec<Start> {
        let mut started = Vec::new();
        // Active reads first, whatever their place in the queue.
        for active in [true, false] {
            let mut index = 0;
            while index < self.queued.len() {
                let q = &self.queued[index];
                if (q.lane == Lane::Active) != active {
                    index += 1;
                    continue;
                }
                let blocked = self
                    .running
                    .values()
                    .any(|r| r.id == q.id && r.path == q.path);
                if blocked || (!active && !self.background_slot_free()) {
                    index += 1;
                    continue;
                }
                let Some(q) = self.queued.remove(index) else {
                    break;
                };
                self.running.insert(
                    q.ticket,
                    Running {
                        id: q.id.clone(),
                        path: q.path.clone(),
                        lane: q.lane,
                        handle: None,
                    },
                );
                started.push(Start {
                    ticket: q.ticket,
                    id: q.id,
                    path: q.path,
                });
            }
        }
        started
    }

    fn background_slot_free(&self) -> bool {
        let mut active = false;
        let mut background = 0;
        for r in self.running.values() {
            match r.lane {
                Lane::Active => active = true,
                Lane::Background | Lane::Preview => background += 1,
            }
        }
        let slots = if active {
            BACKGROUND_SLOTS_BUSY
        } else {
            BACKGROUND_SLOTS
        };
        background < slots
    }
}

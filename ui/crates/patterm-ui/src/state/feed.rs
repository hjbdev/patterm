//! The feed: what agents on this host and its paired hosts posted, and the
//! user's replies, which go to the agent that posted.
//!
//! Each host's page is read on its own (`GET /api/feed`, with `?host=` for a
//! paired one) and shown merged. A host that can't answer, such as one on an
//! older Patterm, is left out rather than failing the page.

use std::collections::{BTreeMap, HashMap, HashSet};

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::feed::{
    FeedAuthor, FeedKind, FeedPage, FeedPost, FeedReplied, FeedReply, FeedReplyInput,
};
use rune::TextEdit;
use rune_kit::SelectState;
use serde_json::{Value, json};

use super::context::day_label;
use super::hosts::{HostList, on_host};
use super::routines::{DEMO_NOW, format_iso, local_day, now_secs, parse_iso};
use super::{AppState, ConnState, Tab, url_encode_component, uuid};
use crate::net::NetCommand;

const PAGE: u32 = 100;
/// The project picker's value for every project.
pub const ALL_PROJECTS: &str = "";

/// What the pills choose between. Waiting questions show above them all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FeedFilter {
    #[default]
    Changes,
    Fixes,
    Routine,
    /// Questions already answered or dismissed.
    Answered,
}

impl FeedFilter {
    pub const ALL: [Self; 4] = [Self::Changes, Self::Fixes, Self::Routine, Self::Answered];

    pub fn label(self) -> &'static str {
        match self {
            Self::Changes => "New and changed",
            Self::Fixes => "Fixes",
            Self::Routine => "Routine",
            Self::Answered => "Answered",
        }
    }

    fn takes(self, post: &FeedPost) -> bool {
        !post.waiting
            && self
                == match post.kind {
                    FeedKind::Change => Self::Changes,
                    FeedKind::Fix => Self::Fixes,
                    FeedKind::Routine => Self::Routine,
                    FeedKind::Question => Self::Answered,
                }
    }
}

/// One post, by the host it is on (`""` for this one) and its ID there.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PostKey {
    pub host: String,
    pub id: String,
}

/// A reply being sent. `message_id` stays the same when it is tried again.
struct Sending {
    process_id: String,
    message_id: String,
    text: String,
    in_flight: bool,
}

/// A run of posts under one heading, newest first.
pub struct FeedGroup<'a> {
    pub title: String,
    /// Muted text after the title.
    pub detail: Option<String>,
    pub posts: Vec<(PostKey, &'a FeedPost)>,
}

pub struct FeedUiState {
    pages: BTreeMap<String, FeedPage>,
    /// Hosts being read, and hosts to read again once they answer.
    loading: HashSet<String>,
    stale: HashSet<String>,
    limit: u32,
    /// Replies to requests from an earlier connection are dropped.
    epoch: u32,
    pub error: Option<String>,
    pub filter: FeedFilter,
    pub project: Option<String>,
    pub project_picker: SelectState,
    /// When each host's feed was last looked at, held still while the page is
    /// open so new posts don't move out from under "Since you last looked".
    last_looked: HashMap<String, Option<String>>,
    /// The post whose reply box the user opened.
    pub replying: Option<PostKey>,
    drafts: HashMap<PostKey, TextEdit>,
    sending: HashMap<PostKey, Sending>,
    reply_errors: HashMap<PostKey, String>,
    /// Fixed demo clock; `None` reads the system clock.
    clock: Option<i64>,
}

impl FeedUiState {
    pub fn live() -> Self {
        Self {
            pages: BTreeMap::new(),
            loading: HashSet::new(),
            stale: HashSet::new(),
            limit: PAGE,
            epoch: 0,
            error: None,
            filter: FeedFilter::default(),
            project: None,
            project_picker: SelectState::default(),
            last_looked: HashMap::new(),
            replying: None,
            drafts: HashMap::new(),
            sending: HashMap::new(),
            reply_errors: HashMap::new(),
            clock: None,
        }
    }

    pub fn demo() -> Self {
        let page = demo_page();
        Self {
            last_looked: HashMap::from([(String::new(), page.seen_at.clone())]),
            pages: BTreeMap::from([(String::new(), page)]),
            clock: Some(DEMO_NOW),
            ..Self::live()
        }
    }

    pub fn reset_for_live(&mut self) {
        *self = Self {
            epoch: self.epoch.wrapping_add(1),
            ..Self::live()
        };
    }

    pub fn now(&self) -> i64 {
        self.clock.unwrap_or_else(now_secs)
    }

    pub fn loaded(&self) -> bool {
        self.pages.contains_key("")
    }

    pub fn has_more(&self) -> bool {
        self.pages.values().any(|page| page.has_more)
    }

    fn shown(&self) -> impl Iterator<Item = (PostKey, &FeedPost)> {
        self.all().filter(|(_, post)| {
            self.project.as_ref().is_none_or(|project| *project == post.project_id)
        })
    }

    fn all(&self) -> impl Iterator<Item = (PostKey, &FeedPost)> {
        self.pages.iter().flat_map(|(host, page)| {
            page.posts.iter().map(move |post| {
                let key = PostKey {
                    host: host.clone(),
                    id: post.id.clone(),
                };
                (key, post)
            })
        })
    }

    pub fn count(&self, filter: FeedFilter) -> usize {
        self.shown().filter(|(_, post)| filter.takes(post)).count()
    }

    /// Questions waiting on the user, in every project.
    pub fn waiting_count(&self) -> usize {
        self.all().filter(|(_, post)| post.waiting).count()
    }

    /// `(ID, name)` of each project with a post, by name.
    pub fn projects(&self) -> Vec<(&str, &str)> {
        let mut projects: Vec<_> = self
            .all()
            .map(|(_, post)| (post.project_id.as_str(), post.project_name.as_str()))
            .collect();
        projects.sort_by_key(|(id, name)| (name.to_lowercase(), *id));
        projects.dedup_by_key(|(id, _)| *id);
        projects
    }

    /// Waiting questions, then the chosen kind: what is new since the user
    /// last looked, and the rest by day.
    pub fn groups(&self) -> Vec<FeedGroup<'_>> {
        let now = self.now();
        let today = local_day(now);
        let mut waiting: Vec<_> = self.shown().filter(|(_, post)| post.waiting).collect();
        let mut rest: Vec<_> = self.shown().filter(|(_, post)| self.filter.takes(post)).collect();
        for posts in [&mut waiting, &mut rest] {
            posts.sort_by(|(_, a), (_, b)| latest(b).cmp(latest(a)));
        }
        let mut groups = Vec::new();
        if !waiting.is_empty() {
            groups.push(FeedGroup {
                title: "Waiting on you".into(),
                detail: None,
                posts: waiting,
            });
        }
        let (new, seen): (Vec<_>, Vec<_>) = rest
            .into_iter()
            .partition(|(key, post)| self.looked_at(&key.host).is_some_and(|at| latest(post) > at));
        if !new.is_empty() {
            let looked = self
                .last_looked
                .values()
                .flatten()
                .max()
                .and_then(|at| parse_iso(at))
                .map(|at| about_ago(now - at));
            groups.push(FeedGroup {
                title: "Since you last looked".into(),
                detail: looked,
                posts: new,
            });
        }
        for (key, post) in seen {
            let title = day_label(latest(post), today);
            match groups.last_mut().filter(|group| group.title == title) {
                Some(group) => group.posts.push((key, post)),
                None => groups.push(FeedGroup {
                    title,
                    detail: None,
                    posts: vec![(key, post)],
                }),
            }
        }
        groups
    }

    fn looked_at(&self, host: &str) -> Option<&str> {
        self.last_looked.get(host)?.as_deref()
    }

    pub fn draft(&self, key: &PostKey) -> TextEdit {
        self.drafts.get(key).cloned().unwrap_or_else(|| TextEdit::new(""))
    }

    pub fn draft_mut(&mut self, key: &PostKey) -> &mut TextEdit {
        self.drafts.entry(key.clone()).or_insert_with(|| TextEdit::new(""))
    }

    pub fn is_sending(&self, key: &PostKey) -> bool {
        self.sending.get(key).is_some_and(|sending| sending.in_flight)
    }

    pub fn reply_error(&self, key: &PostKey) -> Option<&str> {
        self.reply_errors.get(key).map(String::as_str)
    }

    fn post_mut(&mut self, key: &PostKey) -> Option<&mut FeedPost> {
        self.pages.get_mut(&key.host)?.posts.iter_mut().find(|post| post.id == key.id)
    }

    fn request_id(&self, kind: &str, key: &str) -> String {
        format!("feed:{}:{kind}:{key}", self.epoch)
    }
}

/// When its agent last wrote on a post, so an answer to an old one shows as
/// new.
fn latest(post: &FeedPost) -> &str {
    post.replies
        .iter()
        .rev()
        .find(|reply| reply.author == FeedAuthor::Agent)
        .map_or(&post.created_at, |reply| &reply.created_at)
}

/// `"about 3 hours ago"`.
fn about_ago(secs: i64) -> String {
    let (count, unit) = match secs.max(0) {
        s if s < 90 => return "a moment ago".into(),
        s if s < 3600 => (s / 60, "minute"),
        s if s < 86_400 => ((s + 1800) / 3600, "hour"),
        s => ((s + 43_200) / 86_400, "day"),
    };
    format!("about {count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

impl AppState {
    /// A new connection: read again, for the badge as well as the page.
    pub(super) fn feed_on_connected(&mut self) {
        self.feed.epoch = self.feed.epoch.wrapping_add(1);
        self.feed.loading.clear();
        self.feed.stale.clear();
        for sending in self.feed.sending.values_mut() {
            sending.in_flight = false;
        }
        self.load_feed();
    }

    pub(super) fn open_feed(&mut self) {
        if self.conn == ConnState::Demo {
            return;
        }
        self.feed.last_looked = self
            .feed
            .pages
            .iter()
            .map(|(host, page)| (host.clone(), page.seen_at.clone()))
            .collect();
        self.ensure_hosts_loaded();
        self.load_feed();
    }

    pub(super) fn leave_feed(&mut self) {
        self.close_media_viewer();
        self.feed.project_picker.close();
        self.feed.replying = None;
    }

    pub fn load_feed(&mut self) {
        let connected: Vec<String> = self
            .connected_hosts(HostList::SharingAgents)
            .into_iter()
            .map(str::to_owned)
            .collect();
        // Posts from a host that has gone away can't be answered.
        self.feed.pages.retain(|host, _| host.is_empty() || connected.contains(host));
        self.load_feed_host(String::new());
        for host in connected {
            self.load_feed_host(host);
        }
    }

    /// Hosts connected since the feed was read.
    pub(super) fn feed_on_hosts(&mut self) {
        let hosts: HashSet<String> = self
            .connected_hosts(HostList::SharingAgents)
            .into_iter()
            .map(str::to_owned)
            .collect();
        self.feed.pages.retain(|host, _| host.is_empty() || hosts.contains(host));
        for host in hosts {
            if !self.feed.pages.contains_key(&host) {
                self.load_feed_host(host);
            }
        }
    }

    fn load_feed_host(&mut self, host: String) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = &self.net else { return };
        if !self.feed.loading.insert(host.clone()) {
            self.feed.stale.insert(host);
            return;
        }
        net.send(NetCommand::HttpGet {
            id: self.feed.request_id("page", &host),
            path: on_host(&format!("/api/feed?limit={}", self.feed.limit), Some(&host)),
        });
    }

    pub fn load_more_feed(&mut self) {
        self.feed.limit += PAGE;
        self.load_feed();
    }

    pub(super) fn feed_on_data_changed(&mut self, payload: &Value) {
        let Some(topics) = payload.get("topics") else {
            return;
        };
        let topics: Vec<ChangeTopic> = serde_json::from_value(topics.clone()).unwrap_or_default();
        // A paired host's changes arrive under the same topic, without its name.
        if topics.contains(&ChangeTopic::Feed) {
            self.load_feed();
        }
    }

    pub fn send_feed_reply(&mut self, key: &PostKey) {
        let text = self.feed.draft(key).text.trim().to_owned();
        if text.is_empty() || self.feed.is_sending(key) {
            return;
        }
        if self.conn != ConnState::Live {
            return;
        }
        let Some(process_id) = self.feed.post_mut(key).and_then(|post| post.process_id.clone())
        else {
            return;
        };
        // The same words sent again are a retry, which the agent gets once.
        let message_id = self
            .feed
            .sending
            .get(key)
            .filter(|sending| sending.text == text)
            .map_or_else(uuid::new_v4, |sending| sending.message_id.clone());
        self.feed.sending.insert(
            key.clone(),
            Sending {
                process_id: process_id.clone(),
                message_id,
                text,
                in_flight: true,
            },
        );
        self.feed.reply_errors.remove(key);
        // Only the client controlling an agent may write to it, so a reply
        // joins the agent and takes control first, unless it is joined already.
        if self.watching_agent(&process_id) {
            self.feed_reply_step(key, "claim");
        } else {
            self.feed_reply_step(key, "join");
        }
    }

    /// Whether the open conversation or bot is this process's, so its
    /// subscription must outlive a reply.
    fn watching_agent(&self, process_id: &str) -> bool {
        self.subscribed_agent_process.as_deref() == Some(process_id)
            || self.bots.subscribed_process.as_deref() == Some(process_id)
    }

    /// One request of a reply: `join`, then `claim`, then `reply`; `leave`
    /// follows either outcome.
    fn feed_reply_step(&self, key: &PostKey, step: &str) {
        let (Some(net), Some(sending)) = (&self.net, self.feed.sending.get(key)) else {
            return;
        };
        let process_id = &sending.process_id;
        let (tool, arguments) = match step {
            "join" => (
                "patterm:agent:subscribe",
                json!({ "process_id": process_id, "subscribed": true, "snapshot": false }),
            ),
            "claim" => ("patterm:terminal:take-control", json!({ "process_id": process_id })),
            "reply" => (
                "patterm:feed:reply",
                json!(FeedReplyInput {
                    process_id: process_id.clone(),
                    post_id: key.id.clone(),
                    message_id: sending.message_id.clone(),
                    text: sending.text.clone(),
                }),
            ),
            _ => (
                "patterm:agent:subscribe",
                json!({ "process_id": process_id, "subscribed": false }),
            ),
        };
        net.send(NetCommand::Rpc {
            id: self.feed.request_id(step, &format!("{}/{}", key.host, key.id)),
            tool: tool.into(),
            arguments,
        });
    }

    /// Stops receiving the agent's conversation, unless it is on screen or
    /// another reply to the agent is on its way.
    fn feed_reply_leave(&self, key: &PostKey) {
        if let Some(sending) = self.feed.sending.get(key)
            && !self.watching_agent(&sending.process_id)
            && !self.feed.sending.iter().any(|(other, reply)| {
                other != key && reply.in_flight && reply.process_id == sending.process_id
            })
        {
            self.feed_reply_step(key, "leave");
        }
    }

    pub fn dismiss_feed_question(&mut self, key: &PostKey) {
        let Some(net) = self.net.clone().filter(|_| self.conn == ConnState::Live) else {
            return;
        };
        self.feed.reply_errors.remove(key);
        net.send(NetCommand::HttpPost {
            id: self.feed.request_id("dismiss", &format!("{}/{}", key.host, key.id)),
            path: post_path(key, "dismiss"),
            body: None,
        });
    }

    pub(super) fn on_feed_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let mut parts = id.splitn(4, ':').skip(1);
        let (Some(epoch), Some(kind), Some(key)) = (parts.next(), parts.next(), parts.next())
        else {
            return;
        };
        if epoch.parse() != Ok(self.feed.epoch) {
            return;
        }
        if kind == "page" {
            self.on_feed_page(key, result.filter(|_| ok), error);
            return;
        }
        let Some((host, id)) = key.split_once('/') else {
            return;
        };
        let key = PostKey {
            host: host.to_owned(),
            id: id.to_owned(),
        };
        match kind {
            "join" if ok => self.feed_reply_step(&key, "claim"),
            "claim" if ok => self.feed_reply_step(&key, "reply"),
            "join" | "claim" | "reply" => {
                self.feed_reply_leave(&key);
                let replied = result
                    .filter(|_| ok)
                    .and_then(|value| serde_json::from_value::<FeedReplied>(value).ok());
                let Some(replied) = replied else {
                    if let Some(sending) = self.feed.sending.get_mut(&key) {
                        sending.in_flight = false;
                    }
                    self.feed
                        .reply_errors
                        .insert(key, error.unwrap_or_else(|| "Your reply wasn't sent.".into()));
                    return;
                };
                self.feed.sending.remove(&key);
                // Words typed since sending stay.
                if self.feed.draft(&key).text.trim() == replied.reply.body {
                    self.feed.drafts.remove(&key);
                    if self.feed.replying.as_ref() == Some(&key) {
                        self.feed.replying = None;
                    }
                }
                if let Some(post) = self.feed.post_mut(&key) {
                    post.waiting = false;
                    if post.replies.iter().all(|reply| reply.id != replied.reply.id) {
                        post.replies.push(replied.reply);
                    }
                }
            }
            "dismiss" if ok => {
                if let Some(post) = self.feed.post_mut(&key) {
                    post.waiting = false;
                }
            }
            "dismiss" => {
                self.feed
                    .reply_errors
                    .insert(key, error.unwrap_or_else(|| "Couldn't dismiss this.".into()));
            }
            _ => {}
        }
    }

    fn on_feed_page(&mut self, host: &str, result: Option<Value>, error: Option<String>) {
        self.feed.loading.remove(host);
        let page = result.and_then(|value| serde_json::from_value::<FeedPage>(value).ok());
        if let Some(page) = page {
            if self.tab == Tab::Feed {
                self.feed
                    .last_looked
                    .entry(host.to_owned())
                    .or_insert_with(|| page.seen_at.clone());
                if let Some(net) = &self.net {
                    net.send(NetCommand::HttpPost {
                        id: self.feed.request_id("seen", host),
                        path: on_host("/api/feed/seen", Some(host)),
                        body: None,
                    });
                }
            }
            if host.is_empty() {
                self.feed.error = None;
            }
            self.feed.pages.insert(host.to_owned(), page);
        } else if host.is_empty() {
            self.feed.error = Some(error.unwrap_or_else(|| "The feed is unavailable.".into()));
        }
        if self.feed.stale.remove(host) {
            self.load_feed_host(host.to_owned());
        }
    }
}

fn post_path(key: &PostKey, action: &str) -> String {
    on_host(
        &format!("/api/feed/{}/{action}", url_encode_component(&key.id)),
        Some(&key.host),
    )
}

// ---------------------------------------------------------------------------
// Demo fixtures (only reachable from `FeedUiState::demo`)
// ---------------------------------------------------------------------------

fn demo_page() -> FeedPage {
    let at = |hours: i64| format_iso(DEMO_NOW - hours * 3600);
    let post = |id: &str, kind, label: Option<&str>, hours, body: &str| FeedPost {
        id: format!("post_{id}"),
        project_id: "proj_patterm".into(),
        project_name: "patterm-desktop".into(),
        session_id: Some("sess_rune_spike".into()),
        author_name: "Rune Frontend Spike".into(),
        author_harness: Some("claude".into()),
        process_id: Some("proc_rune_spike".into()),
        kind,
        label: label.map(str::to_owned),
        body: body.into(),
        images: Vec::new(),
        waiting: kind == FeedKind::Question,
        created_at: at(hours),
        replies: Vec::new(),
    };
    let rune = |mut post: FeedPost| {
        post.project_id = "proj_rune".into();
        post.project_name = "rune-ui".into();
        post.session_id = None;
        post.author_name = "Orchestrator".into();
        post.author_harness = Some("codex".into());
        post
    };
    let mut answered = post(
        "4",
        FeedKind::Change,
        Some("PAT-144"),
        26,
        "Terminals keep your scroll position when you switch away and back.",
    );
    answered.replies = vec![
        FeedReply {
            id: "reply_1".into(),
            author: FeedAuthor::User,
            body: "Does this work for pinned terminals too?".into(),
            images: Vec::new(),
            created_at: at(25),
        },
        FeedReply {
            id: "reply_2".into(),
            author: FeedAuthor::Agent,
            body: "Yes. Pinned ones never lost it, and now both work the same way.".into(),
            images: Vec::new(),
            created_at: at(24),
        },
    ];
    let mut stopped = rune(post(
        "5",
        FeedKind::Fix,
        None,
        30,
        "Long menus no longer run off the bottom of the window.",
    ));
    stopped.process_id = None;
    FeedPage {
        posts: vec![
            rune(post(
                "1",
                FeedKind::Question,
                Some("RUN-62"),
                1,
                "Should menus close when you scroll the page behind them? Most apps do, but it makes long forms fiddly on a phone.",
            )),
            post(
                "2",
                FeedKind::Change,
                Some("PAT-152"),
                1,
                "Project logos show in the agent list, and wide screens use the extra space for the agent's last message.",
            ),
            rune(post(
                "3",
                FeedKind::Change,
                None,
                2,
                "Dragging a window between screens no longer blurs its text.",
            )),
            answered,
            stopped,
            post(
                "6",
                FeedKind::Routine,
                None,
                31,
                "Updated the build tools. Nothing should look different.",
            ),
        ],
        has_more: false,
        seen_at: Some(at(3)),
    }
}

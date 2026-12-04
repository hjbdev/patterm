//! The history browser's families: a root conversation with every subagent
//! thread under it. A thread's parent is the native one it records (Codex
//! and OpenCode subagents), else the conversation of the Patterm agent that
//! started it. A parent outside the project, or without messages, leaves it
//! a root.

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::link::OPENCODE_BACKING_REASON;
use crate::read::{Conversation, Provider};
use crate::search::{ConversationHit, GUARDIAN_PROMPT};
use crate::{Reader, Result};

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct FamiliesQuery {
    pub project_id: String,
    pub provider: Option<Provider>,
    pub limit: usize,
    pub offset: usize,
}

impl Default for FamiliesQuery {
    fn default() -> Self {
        Self {
            project_id: String::new(),
            provider: None,
            limit: 40,
            offset: 0,
        }
    }
}

/// A Patterm agent and the agent that started it, each by its native
/// conversation, from app.db.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParentLink {
    pub provider: String,
    pub resume_id: String,
    pub parent_provider: String,
    pub parent_resume_id: String,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "history.ts")]
pub struct FamilyConversation {
    #[serde(flatten)]
    pub conversation: Conversation,
    pub parent_conversation_id: Option<String>,
    pub descendant_count: usize,
    /// `approval_review` for a Codex Guardian thread.
    #[ts(type = "\"approval_review\" | null")]
    pub thread_role: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "history.ts")]
pub struct Families {
    pub conversations: Vec<FamilyConversation>,
    pub descendants: Vec<FamilyConversation>,
    pub total: usize,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export_to = "history.ts")]
pub struct FamilyRoot {
    pub id: String,
    pub title: Option<String>,
}

/// A search hit in the history browser.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "history.ts")]
pub struct FamilyHit {
    #[serde(flatten)]
    pub hit: ConversationHit,
    /// The top of its family, when the hit is a subagent's thread.
    pub root: Option<FamilyRoot>,
    #[ts(type = "\"approval_review\" | null")]
    pub thread_role: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export_to = "history.ts")]
pub struct FamilySearch {
    pub conversations: Vec<FamilyHit>,
    /// Whether semantic matches were fused in.
    pub semantic: bool,
}

/// Codex runs a Guardian thread to judge each auto-approved action. It
/// records its parent but not what it is.
pub(crate) fn thread_role(conversation: &Conversation) -> Option<&'static str> {
    let guardian = conversation.provider == "codex"
        && conversation
            .metadata
            .0
            .get("parentThreadId")
            .is_some_and(serde_json::Value::is_string)
        && conversation
            .native_title
            .as_deref()
            .is_some_and(|title| title.starts_with(GUARDIAN_PROMPT));
    guardian.then_some("approval_review")
}

struct Tree {
    /// Newest first.
    rows: Vec<(String, String, Option<String>)>,
    parent_of: HashMap<String, String>,
    /// Oldest first under each parent, in the order they started.
    children_of: HashMap<String, Vec<String>>,
}

impl Reader {
    /// Root conversations, newest first, each with its whole subagent tree.
    pub async fn families(&self, query: &FamiliesQuery, links: &[ParentLink]) -> Result<Families> {
        let tree = self.family_tree(&query.project_id, links).await?;
        let roots: Vec<&String> = tree
            .rows
            .iter()
            .filter(|(id, provider, _)| {
                !tree.parent_of.contains_key(id)
                    && query
                        .provider
                        .is_none_or(|wanted| wanted.as_str() == provider)
            })
            .map(|(id, ..)| id)
            .collect();
        let page: Vec<&String> = roots
            .iter()
            .skip(query.offset)
            .take(query.limit)
            .copied()
            .collect();
        let mut seen: HashSet<&String> = page.iter().copied().collect();
        let mut queue: VecDeque<&String> = page.iter().copied().collect();
        let mut descendants: Vec<(&String, &String)> = Vec::new();
        while let Some(id) = queue.pop_front() {
            for child in tree.children_of.get(id).into_iter().flatten() {
                if seen.insert(child) {
                    descendants.push((child, id));
                    queue.push_back(child);
                }
            }
        }
        let ids: Vec<String> = seen.iter().map(|id| (*id).clone()).collect();
        let mut records: HashMap<String, Conversation> = self
            .conversations_by_ids(&ids)
            .await?
            .into_iter()
            .map(|row| (row.id.clone(), row))
            .collect();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for (_, parent) in &descendants {
            let mut at = Some(parent.as_str());
            while let Some(id) = at {
                *counts.entry(id).or_default() += 1;
                at = tree.parent_of.get(id).map(String::as_str);
            }
        }
        let mut shape = |id: &str, parent: Option<&String>| {
            records.remove(id).map(|conversation| FamilyConversation {
                thread_role: thread_role(&conversation),
                parent_conversation_id: parent.cloned(),
                descendant_count: counts.get(id).copied().unwrap_or(0),
                conversation,
            })
        };
        let conversations = page.iter().filter_map(|id| shape(id, None)).collect();
        let descendants = descendants
            .iter()
            .filter_map(|(id, parent)| shape(id, Some(parent)))
            .collect();
        Ok(Families {
            conversations,
            descendants,
            total: roots.len(),
            has_more: roots.len() > query.offset + query.limit,
        })
    }

    /// The top of each conversation's family, for search results that land
    /// on a subagent's thread. Roots themselves are left out.
    pub async fn family_roots(
        &self,
        project_id: &str,
        ids: &[String],
        links: &[ParentLink],
    ) -> Result<HashMap<String, FamilyRoot>> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let tree = self.family_tree(project_id, links).await?;
        let titles: HashMap<&str, &Option<String>> = tree
            .rows
            .iter()
            .map(|(id, _, title)| (id.as_str(), title))
            .collect();
        let mut roots = HashMap::new();
        for id in ids {
            let mut top = id;
            for _ in 0..64 {
                let Some(parent) = tree.parent_of.get(top) else {
                    break;
                };
                top = parent;
            }
            if top != id {
                let title = titles.get(top.as_str()).and_then(|title| (*title).clone());
                roots.insert(
                    id.clone(),
                    FamilyRoot {
                        id: top.clone(),
                        title,
                    },
                );
            }
        }
        Ok(roots)
    }

    /// The history browser's search: one hit per conversation, keyword and
    /// semantic, each naming the family it belongs to when it is a
    /// subagent's thread.
    #[cfg(feature = "semantic")]
    pub async fn search_families(
        &self,
        input: &crate::ConversationSearch,
        sessions: &[crate::SessionState],
        semantic: Option<crate::semantic::SemanticQuery<'_>>,
        links: &[ParentLink],
    ) -> Result<FamilySearch> {
        let found = self
            .hybrid_search_conversations(input, sessions, semantic)
            .await?;
        let ids: Vec<String> = found
            .conversations
            .iter()
            .map(|hit| hit.conversation.id.clone())
            .collect();
        let mut roots = self.family_roots(&input.project_id, &ids, links).await?;
        Ok(FamilySearch {
            semantic: found.semantic,
            conversations: found
                .conversations
                .into_iter()
                .map(|hit| FamilyHit {
                    root: roots.remove(&hit.conversation.id),
                    thread_role: thread_role(&hit.conversation),
                    hit,
                })
                .collect(),
        })
    }

    async fn family_tree(&self, project_id: &str, links: &[ParentLink]) -> Result<Tree> {
        let links: Vec<[&str; 4]> = links
            .iter()
            .map(|link| {
                [
                    link.provider.as_str(),
                    link.resume_id.as_str(),
                    link.parent_provider.as_str(),
                    link.parent_resume_id.as_str(),
                ]
            })
            .collect();
        let rows: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
            "with links as materialized (
              select json_extract(value, '$[0]') as provider, json_extract(value, '$[1]') as resume_id,
                json_extract(value, '$[2]') as parent_provider, json_extract(value, '$[3]') as parent_resume_id
              from json_each(?3)
            ),
            listed as materialized (
              select id, provider, provider_conversation_id, metadata, coalesce(session_title, title) as title, coalesce(updated_at, imported_at) as at
              from conversations
              where project_id = ?1 and exists (select 1 from conversation_messages where conversation_id = conversations.id)
                and not (link_reason is ?2 or (provider = 'claude' and coalesce(title, '') like '<conversation-checkpoint>%'))
            )
            select listed.id, listed.provider, listed.title, coalesce(
              (select parent.id from conversations parent where parent.provider = listed.provider and parent.project_id = ?1
                and parent.provider_conversation_id = coalesce(json_extract(listed.metadata, '$.parentThreadId'), json_extract(listed.metadata, '$.parentId'))),
              (select parent.id from links join conversations parent on parent.provider = links.parent_provider and parent.provider_conversation_id = links.parent_resume_id
                where links.provider = listed.provider and links.resume_id = listed.provider_conversation_id and parent.project_id = ?1 limit 1)
            ) as parent_id
            from listed order by listed.at desc",
        )
        .bind(project_id)
        .bind(OPENCODE_BACKING_REASON)
        .bind(serde_json::to_string(&links).unwrap_or_default())
        .fetch_all(&self.pool)
        .await?;
        let listed: HashSet<&str> = rows.iter().map(|row| row.0.as_str()).collect();
        let mut parent_of: HashMap<String, String> = rows
            .iter()
            .filter_map(|(id, _, _, parent)| {
                parent
                    .as_ref()
                    .filter(|parent| *parent != id && listed.contains(parent.as_str()))
                    .map(|parent| (id.clone(), parent.clone()))
            })
            .collect();
        // A cycle, such as two sessions resuming each other, would hide both;
        // the first conversation met on it becomes a root instead.
        for (id, ..) in &rows {
            let mut path = HashSet::new();
            let mut at = id.clone();
            while let Some(parent) = parent_of.get(&at).cloned() {
                if !path.insert(at.clone()) {
                    parent_of.remove(&at);
                    break;
                }
                at = parent;
            }
        }
        let mut children_of: HashMap<String, Vec<String>> = HashMap::new();
        for (id, ..) in rows.iter().rev() {
            if let Some(parent) = parent_of.get(id) {
                children_of
                    .entry(parent.clone())
                    .or_default()
                    .push(id.clone());
            }
        }
        Ok(Tree {
            rows: rows
                .into_iter()
                .map(|(id, provider, title, _)| (id, provider, title))
                .collect(),
            parent_of,
            children_of,
        })
    }
}

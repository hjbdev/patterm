//! Links an imported conversation to the Patterm project, session and
//! worktree it belongs to, from what app.db knows. The server loads that
//! snapshot for each import.

use std::collections::HashMap;
use std::path::Path;

use serde::Deserialize;

use crate::js;
use crate::sources::ParsedConversation;

/// OpenCode's claude-agent provider runs each OpenCode session through a
/// Claude Code session of its own. That transcript duplicates the OpenCode
/// conversation and is kept only for its usage.
pub(crate) const OPENCODE_BACKING_REASON: &str = "opencode backing transcript";
pub(crate) const RESUME_REASON: &str = "matched resume/session id";

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LinkSession {
    pub id: String,
    pub project_id: String,
    pub process_id: Option<String>,
    pub worktree_id: Option<String>,
    pub harness: Option<String>,
    pub resume_id: Option<String>,
    pub cwd: Option<String>,
    pub started_at: String,
    pub exited_at: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LinkWorktree {
    pub id: String,
    pub project_id: String,
    pub worktree_path: String,
    pub repo_path: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LinkProject {
    pub id: String,
    pub path: String,
}

/// app.db's sessions, worktrees (in rowid order) and projects.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LinkContext {
    pub sessions: Vec<LinkSession>,
    pub worktrees: Vec<LinkWorktree>,
    pub projects: Vec<LinkProject>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Link {
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub process_id: Option<String>,
    pub worktree_id: Option<String>,
    pub confidence: f64,
    pub reason: &'static str,
}

impl Link {
    fn project(project_id: Option<String>, confidence: f64, reason: &'static str) -> Self {
        Self {
            project_id,
            session_id: None,
            process_id: None,
            worktree_id: None,
            confidence,
            reason,
        }
    }

    fn session(session: &LinkSession, confidence: f64, reason: &'static str) -> Self {
        Self {
            project_id: Some(session.project_id.clone()),
            session_id: Some(session.id.clone()),
            process_id: session.process_id.clone(),
            worktree_id: session.worktree_id.clone(),
            confidence,
            reason,
        }
    }
}

pub(crate) struct Linker<'a> {
    context: &'a LinkContext,
    /// Sessions by resume ID and by ID, newest first.
    by_resume: HashMap<&'a str, Vec<&'a LinkSession>>,
    by_cwd: HashMap<&'a str, Vec<&'a LinkSession>>,
    projects: Vec<&'a LinkProject>,
}

impl<'a> Linker<'a> {
    pub fn new(context: &'a LinkContext) -> Self {
        let mut sessions: Vec<&LinkSession> = context.sessions.iter().collect();
        sessions.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        let mut by_resume: HashMap<&str, Vec<&LinkSession>> = HashMap::new();
        let mut by_cwd: HashMap<&str, Vec<&LinkSession>> = HashMap::new();
        for session in sessions {
            by_resume
                .entry(session.id.as_str())
                .or_default()
                .push(session);
            if let Some(resume) = session
                .resume_id
                .as_deref()
                .filter(|resume| *resume != session.id)
            {
                by_resume.entry(resume).or_default().push(session);
            }
            if let Some(cwd) = session.cwd.as_deref() {
                by_cwd.entry(cwd).or_default().push(session);
            }
        }
        for list in by_resume.values_mut() {
            list.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        }
        let mut projects: Vec<&LinkProject> = context.projects.iter().collect();
        projects.sort_by_key(|project| std::cmp::Reverse(project.path.chars().count()));
        Self {
            context,
            by_resume,
            by_cwd,
            projects,
        }
    }

    /// The conversation's link. `backing_project` is the project of the
    /// OpenCode conversation whose usage names this Claude session, if any.
    pub fn link(
        &self,
        conversation: &ParsedConversation,
        scope: Option<&str>,
        backing_project: Option<Option<String>>,
    ) -> Link {
        if let Some(session) = self
            .by_resume
            .get(conversation.provider_conversation_id.as_str())
            .and_then(|list| list.first())
        {
            let link = Link::session(session, 1.0, RESUME_REASON);
            return self.in_directory(link, conversation.cwd.as_deref());
        }
        if let Some(project) = backing_project {
            return Link::project(project, 1.0, OPENCODE_BACKING_REASON);
        }
        if let Some(link) = conversation
            .cwd
            .as_deref()
            .and_then(|cwd| self.by_cwd(conversation, cwd, scope))
        {
            return link;
        }
        // A removal can leave an import queued with the project it named.
        // Once that project is gone, the import must not recreate its scope.
        match scope {
            Some(project) if self.projects.iter().any(|entry| entry.id == project) => {
                Link::project(Some(project.to_owned()), 0.4, "requested project scope")
            }
            _ => Link::project(None, 0.0, "unlinked"),
        }
    }

    /// The session's worktree holds only while the conversation's directory
    /// is in it: a native session can move after launch.
    fn in_directory(&self, link: Link, cwd: Option<&str>) -> Link {
        let (Some(cwd), Some(project)) = (cwd, link.project_id.as_deref()) else {
            return link;
        };
        let worktree = self.worktree_for_directory(project, link.worktree_id.as_deref(), cwd);
        Link {
            worktree_id: worktree.map(|worktree| worktree.id.clone()),
            ..link
        }
    }

    fn by_cwd(
        &self,
        conversation: &ParsedConversation,
        cwd: &str,
        scope: Option<&str>,
    ) -> Option<Link> {
        let sessions = self
            .by_cwd
            .get(cwd)
            .map_or(&[][..], |list| &list[..list.len().min(20)]);
        let provider = conversation.provider.as_str();
        if let Some(session) = sessions.iter().find(|session| {
            session.harness.as_deref() == Some(provider)
                && overlaps(
                    &session.started_at,
                    session.exited_at.as_deref(),
                    conversation.started_at.as_deref(),
                    conversation.updated_at.as_deref(),
                )
        }) {
            return Some(Link::session(session, 0.9, "matched session cwd"));
        }
        // A worktree directory is the strongest path match. A repository root
        // that another project merely uses for its worktrees is not: the
        // project that owns the directory comes first.
        let worktree = self
            .context
            .worktrees
            .iter()
            .filter(|worktree| patterm_platform::path::same(&worktree.worktree_path, cwd))
            .max_by(|a, b| a.created_at.cmp(&b.created_at));
        if let Some(worktree) = worktree {
            return Some(Link {
                worktree_id: Some(worktree.id.clone()),
                ..Link::project(
                    Some(worktree.project_id.clone()),
                    0.75,
                    "matched worktree path",
                )
            });
        }
        let newest_repo = |project: Option<&str>| {
            self.context
                .worktrees
                .iter()
                .filter(|worktree| {
                    worktree
                        .repo_path
                        .as_deref()
                        .is_some_and(|repo| patterm_platform::path::same(repo, cwd))
                })
                .filter(|worktree| project.is_none_or(|id| worktree.project_id == id))
                .max_by(|a, b| a.created_at.cmp(&b.created_at))
        };
        if let Some(project) = self
            .projects
            .iter()
            .find(|project| patterm_platform::path::text_contains(&project.path, cwd))
            && scope.is_none_or(|scope| scope == project.id)
        {
            // A repository root still carries its own project's newest
            // worktree link; another project's worktree there does not.
            if let Some(worktree) = newest_repo(Some(&project.id)) {
                return Some(Link {
                    worktree_id: Some(worktree.id.clone()),
                    ..Link::project(
                        Some(worktree.project_id.clone()),
                        0.75,
                        "matched worktree path",
                    )
                });
            }
            return Some(Link::project(
                Some(project.id.clone()),
                0.6,
                "matched project path prefix",
            ));
        }
        newest_repo(None).map(|worktree| Link {
            worktree_id: Some(worktree.id.clone()),
            ..Link::project(
                Some(worktree.project_id.clone()),
                0.75,
                "matched worktree path",
            )
        })
    }

    /// The recorded worktree while the directory is still in it, else the
    /// registered worktree it has moved into. History keeps worktrees whose
    /// directory is gone.
    fn worktree_for_directory(
        &self,
        project: &str,
        worktree_id: Option<&str>,
        directory: &str,
    ) -> Option<&'a LinkWorktree> {
        let target = real_directory(directory);
        let recorded = worktree_id.and_then(|id| {
            self.context
                .worktrees
                .iter()
                .find(|worktree| worktree.id == id && worktree.project_id == project)
        });
        if let Some(recorded) = recorded
            && containing_root(&recorded.worktree_path, directory, target.as_deref()).is_some()
        {
            return Some(recorded);
        }
        let mut best: Option<(&LinkWorktree, usize)> = None;
        for worktree in self
            .context
            .worktrees
            .iter()
            .filter(|worktree| worktree.project_id == project)
        {
            let Some(root) = containing_root(&worktree.worktree_path, directory, target.as_deref())
            else {
                continue;
            };
            let depth = js::len16(&root);
            if best.is_none_or(|(_, best)| depth > best) {
                best = Some((worktree, depth));
            }
        }
        best.map(|(worktree, _)| worktree)
    }
}

fn real_directory(candidate: &str) -> Option<String> {
    let path = patterm_platform::path::native(candidate);
    let path = Path::new(&path);
    if !path.is_dir() {
        return None;
    }
    patterm_platform::fs::canonicalize(&path)
        .ok()
        .map(|real| real.to_string_lossy().into_owned())
}

/// The root as compared when it contains the directory. Symlinks resolve
/// when both exist; removed directories compare as written.
fn containing_root(root: &str, directory: &str, real_target: Option<&str>) -> Option<String> {
    if let Some(target) = real_target
        && let Some(real_root) = real_directory(root)
    {
        return patterm_platform::path::text_contains(&real_root, target).then_some(real_root);
    }
    patterm_platform::path::text_contains(root, directory).then(|| root.to_owned())
}

fn overlaps(
    session_started: &str,
    session_exited: Option<&str>,
    started: Option<&str>,
    updated: Option<&str>,
) -> bool {
    if started.is_none() && updated.is_none() {
        return true;
    }
    let time = |value: Option<&str>| value.filter(|v| !v.is_empty()).and_then(js::parse_date);
    let session_start = time(Some(session_started));
    let session_end = time(session_exited).unwrap_or(f64::INFINITY);
    let start = time(started).or_else(|| time(updated));
    let end = time(updated).or(start);
    match (session_start, start, end) {
        (Some(session_start), Some(start), Some(end)) => {
            end >= session_start && start <= session_end
        }
        _ => true,
    }
}

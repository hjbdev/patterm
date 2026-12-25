//! Where a new conversation launches: this project, a linked project on a paired host, or a
//! project owned by a paired host. The choice is explicit and pinned to the paired host's
//! permanent id; offline, missing or replaced targets refuse with an actionable error instead
//! of falling back to this host.

use patterm_protocol::hosts::PeerLinkState;

use super::hosts::on_host;
use super::types::{LaunchTarget, LaunchTargetPin, ProjectEntry, WorktreeEntry};
use super::{AppState, ConnState};

impl AppState {
    fn default_launch_target(project: &ProjectEntry) -> LaunchTarget {
        LaunchTarget {
            project_id: project.id.clone(),
            target_project_id: project.id.clone(),
            host: project.host.clone(),
            host_id: project.host_id.clone(),
        }
    }

    /// Every launch target for one project that owns drafts: this host's project and each
    /// paired host's project linked to it.
    pub fn launch_targets_for_project(&self, project: &ProjectEntry) -> Vec<LaunchTarget> {
        let mut targets = vec![Self::default_launch_target(project)];
        if project.host.is_none() {
            for remote in &project.remotes {
                if targets
                    .iter()
                    .any(|target| target.target_project_id == remote.project_id)
                {
                    continue;
                }
                targets.push(LaunchTarget {
                    project_id: project.id.clone(),
                    target_project_id: remote.project_id.clone(),
                    host: Some(remote.host.clone()),
                    host_id: remote.host_id.clone(),
                });
            }
        }
        targets
    }

    pub fn active_launch_targets(&self) -> Vec<LaunchTarget> {
        self.active_project()
            .map(|project| self.launch_targets_for_project(project))
            .unwrap_or_default()
    }

    /// Every project's targets, for the hero's project/target picker.
    pub fn all_launch_targets(&self) -> Vec<LaunchTarget> {
        self.projects
            .iter()
            .flat_map(|project| self.launch_targets_for_project(project))
            .collect()
    }

    fn peer_host_id(&self, host: &str) -> Option<String> {
        self.settings
            .hosts
            .as_ref()
            .and_then(|overview| overview.peers.iter().find(|peer| peer.name == host))
            .map(|peer| peer.host_id.clone())
            .or_else(|| self.peers.get(host).cloned())
    }

    /// Fill a target's missing host id from the paired-host list once loaded, so the choice
    /// pins the host it was made against.
    fn pin_host_id(&self, target: &mut LaunchTarget) {
        if let Some(host) = target.host.as_deref()
            && target.host_id.is_none()
        {
            target.host_id = self.peer_host_id(host);
        }
    }

    /// The current target, refusing (with a reason) when an explicit choice is stale, was
    /// replaced under the same name, or its paired host is offline.
    pub(crate) fn launch_target_error(&self) -> Option<String> {
        let project = self.active_project()?;
        let targets = self.launch_targets_for_project(project);
        let pin = self.shell.launch_target.as_ref();
        let host = pin
            .and_then(|pin| pin.host.clone())
            .or_else(|| project.host.clone());
        let expected_id = pin
            .and_then(|pin| pin.host_id.clone())
            .or_else(|| {
                pin.and_then(|pin| {
                    targets
                        .iter()
                        .find(|target| {
                            target.target_project_id == pin.target_project_id
                                && target.host == pin.host
                        })
                        .and_then(|target| target.host_id.clone())
                })
            })
            .or_else(|| {
                (project.host.is_some() && project.host == host)
                    .then(|| project.host_id.clone())
                    .flatten()
            });

        if let Some(host) = host.as_deref() {
            let Some(overview) = self.settings.hosts.as_ref() else {
                return Some("Still checking paired hosts. Try again in a moment.".into());
            };
            let Some(peer) = overview.peers.iter().find(|peer| peer.name == host) else {
                return Some(format!(
                    "The paired host {host} is no longer paired. Choose another launch target."
                ));
            };
            if let Some(expected) = expected_id.as_deref()
                && peer.host_id != expected
            {
                return Some(format!(
                    "The paired host {host} was replaced. Choose the launch target again."
                ));
            }
            if peer.link.state != PeerLinkState::Connected {
                return Some(format!(
                    "The paired host {host} is offline. Reconnect it or choose This computer."
                ));
            }
        }

        let target = match pin {
            None => targets.into_iter().next(),
            Some(pin) => {
                let Some(found) = targets.into_iter().find(|target| {
                    target.target_project_id == pin.target_project_id && target.host == pin.host
                }) else {
                    return Some(match &pin.host {
                        Some(host) => format!(
                            "The linked project is no longer available on {host}. Choose another launch target."
                        ),
                        None => {
                            "This project is no longer available. Choose another launch target."
                                .into()
                        }
                    });
                };
                if let Some(pinned) = pin.host_id.as_deref()
                    && found
                        .host_id
                        .as_deref()
                        .is_some_and(|found| found != pinned)
                {
                    return Some(match &pin.host {
                        Some(host) => format!(
                            "The paired host {host} was replaced. Choose the launch target again."
                        ),
                        None => "The launch target was replaced. Choose it again.".into(),
                    });
                }
                Some(found)
            }
        }?;

        if let Some(host) = target.host.as_deref()
            && let Some(overview) = self.settings.hosts.as_ref()
            && let Some(peer) = overview.peers.iter().find(|peer| peer.name == host)
            && let Some(expected) = target.host_id.as_deref()
            && peer.host_id != expected
        {
            return Some(format!(
                "The paired host {host} was replaced. Choose the launch target again."
            ));
        }
        None
    }

    /// The resolved target, or `None` when an explicit choice is stale (the launch error
    /// carries the reason). A project without an explicit choice uses its own default.
    pub fn current_launch_target(&self) -> Option<LaunchTarget> {
        let project = self.active_project()?;
        let targets = self.launch_targets_for_project(project);
        match &self.shell.launch_target {
            None => targets.into_iter().next(),
            Some(pin) => {
                let found = targets.into_iter().find(|target| {
                    target.target_project_id == pin.target_project_id && target.host == pin.host
                })?;
                if let Some(pinned) = pin.host_id.as_deref()
                    && found
                        .host_id
                        .as_deref()
                        .is_some_and(|found| found != pinned)
                {
                    return None;
                }
                Some(found)
            }
        }
    }

    /// The value the target pickers show: the explicit choice, else the project's own target.
    pub fn selected_launch_target_id(&self) -> Option<String> {
        if let Some(pin) = &self.shell.launch_target {
            return Some(pin.target_project_id.clone());
        }
        self.active_project().map(|project| project.id.clone())
    }

    /// The paired host a launch/read goes to (`None` is this host). An explicit choice keeps
    /// its host even after the target disappears, so reads never silently fall back locally.
    pub fn launch_target_host(&self) -> Option<String> {
        if let Some(pin) = &self.shell.launch_target {
            return pin.host.clone();
        }
        self.active_project().and_then(|project| project.host.clone())
    }

    /// The paired host's permanent id the current target must belong to, when known.
    pub fn launch_target_host_id(&self) -> Option<String> {
        if let Some(pin) = &self.shell.launch_target {
            if pin.host.is_none() {
                return None;
            }
            if let Some(id) = &pin.host_id {
                return Some(id.clone());
            }
        }
        let target = self.current_launch_target()?;
        let host = target.host.as_deref()?;
        target
            .host_id
            .clone()
            .or_else(|| self.peer_host_id(host))
    }

    /// The route an upload for a new conversation uses: `<host>:new-conversation` for a
    /// paired host, `None` for this host. The server routes the host prefix to that machine.
    pub(crate) fn launch_upload_route(&self) -> Option<String> {
        let host = self.launch_target_host()?;
        Some(format!("{host}:new-conversation"))
    }

    /// Explicitly choose a target across the project's or linked project's machines. A
    /// missing target refuses without falling back, keeping an error the UI can show.
    pub fn choose_launch_target(&mut self, target_project_id: &str) -> bool {
        if self.shell.launch_pending {
            return false;
        }
        let Some(mut target) = self
            .all_launch_targets()
            .into_iter()
            .find(|target| target.target_project_id == target_project_id)
        else {
            self.shell.launch_error =
                Some("That launch target is no longer available. Choose another.".into());
            return false;
        };
        let same_project =
            self.selected_project_id.as_deref() == Some(target.project_id.as_str());
        let previous_host = self.launch_target_host();
        let previous_host_id = self.launch_target_host_id();
        if !same_project {
            let wanted = target.target_project_id.clone();
            self.select_project(&target.project_id);
            let Some(current) = self
                .active_launch_targets()
                .into_iter()
                .find(|current| current.target_project_id == wanted)
            else {
                self.shell.launch_error =
                    Some("That launch target is no longer available. Choose another.".into());
                return false;
            };
            target = current;
        }
        self.pin_host_id(&mut target);
        let force_reroute = (!same_project && target.host.is_some())
            || (same_project
                && target.host == previous_host
                && target.host.is_some()
                && target.host_id != previous_host_id);

        let pin = LaunchTargetPin {
            target_project_id: target.target_project_id.clone(),
            host: target.host.clone(),
            host_id: target.host_id.clone(),
        };
        if self.shell.launch_target.as_ref() != Some(&pin) {
            self.invalidate_attachment_picker();
            self.nav.launcher = super::palette::LauncherState::default();
            self.shell.launch_preset = 0;
            self.shell.launch_worktree = None;
            self.shell.launch_worktree_combo.close();
            self.shell.launch_target_combo.close();
            self.shell.launch_error = None;
            self.sandboxes.reset_launch_choice();
        }
        self.shell.launch_target = Some(pin);
        self.ensure_mention_host_data();
        self.normalise_launch_harness();
        self.ensure_launch_sandbox_data();
        self.reroute_launch_attachments(force_reroute);
        if let Some(error) = self.launch_target_error() {
            self.shell.launch_error = Some(error);
        }
        true
    }

    /// Pin the permanent host id onto an explicit target whose host id was not known when it
    /// was chosen (such as before `/api/hosts` answered).
    fn bind_launch_target_host_id(&mut self) {
        let Some(pin) = &mut self.shell.launch_target else {
            return;
        };
        if pin.host.is_some() && pin.host_id.is_none() {
            let host = pin.host.clone().unwrap_or_default();
            pin.host_id = self
                .settings
                .hosts
                .as_ref()
                .and_then(|overview| overview.peers.iter().find(|peer| peer.name == host))
                .map(|peer| peer.host_id.clone())
                .or_else(|| self.peers.get(&host).cloned());
        }
    }

    /// Keep launch surfaces' error and host data in step after a settings/host/workbench
    /// change. An explicit target that became stale or replaced stays chosen and refuses.
    pub(crate) fn refresh_launch_target_fence(&mut self) {
        self.bind_launch_target_host_id();
        if self.shell.launch_target.is_none() {
            return;
        }
        self.shell.launch_error = self.launch_target_error();
        if self.shell.launch_error.is_none()
            && (self.tab == super::Tab::NewConversation
                || self.shell.new_agent_open
                || self.nav.palette.open)
        {
            self.ensure_mention_host_data();
            self.normalise_launch_harness();
        }
    }

    /// Worktrees on the chosen target's host that belong to the owning project. A paired
    /// host's worktrees never appear when this host's project directory is the target.
    pub fn launch_worktrees(&self) -> Vec<&WorktreeEntry> {
        let Some(target) = self.current_launch_target() else {
            return Vec::new();
        };
        self.worktrees
            .iter()
            .filter(|worktree| {
                worktree.project_id == target.project_id && worktree.host == target.host
            })
            .collect()
    }

    /// The `/api/agents` request path for a target host (relayed through `?host=`).
    pub(crate) fn launch_agents_path(&self, host: Option<&str>) -> String {
        on_host("/api/agents?figures=rune", host)
    }

    /// The paired host a live upload may go to for the new-conversation composer: the target
    /// must still validate against its pinned host id and be connected.
    pub(crate) fn launch_upload_host(&self) -> Result<Option<String>, String> {
        if self.conn != ConnState::Live {
            return Ok(self.launch_target_host());
        }
        if let Some(error) = self.launch_target_error() {
            return Err(error);
        }
        let target = self
            .current_launch_target()
            .ok_or_else(|| "This launch target is no longer available. Choose another.".to_owned())?;
        Ok(target.host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::conversation::{AttachmentStatus, upload_path};
    use crate::state::palette::{PaletteLaunchField, PalettePage};
    use crate::state::{RemoteProjectEntry, WorktreeEntry};
    use patterm_protocol::harnesses::HarnessId;

    fn add_linked_project(s: &mut AppState) {
        let project = s
            .projects
            .iter_mut()
            .find(|project| project.id == "proj_patterm")
            .expect("demo project");
        project.remotes.push(RemoteProjectEntry {
            host: "mac-studio".into(),
            host_id: Some("host_mac".into()),
            project_id: "mac-studio:proj_remote".into(),
        });
        project.remotes.push(RemoteProjectEntry {
            host: "travel-laptop".into(),
            host_id: Some("host_laptop".into()),
            project_id: "travel-laptop:proj_offline".into(),
        });
    }

    #[test]
    fn linked_targets_resolve_worktrees_uploads_and_refuse_stale_hosts() {
        let mut s = AppState::demo();
        add_linked_project(&mut s);
        s.worktrees.push(WorktreeEntry {
            id: "mac-studio:wt_remote".into(),
            project_id: "proj_patterm".into(),
            branch: "remote-work".into(),
            path: "/srv/remote".into(),
            host: Some("mac-studio".into()),
        });
        s.worktrees.retain(|w| w.host.is_some());
        s.selected_worktree_id = Some("mac-studio:wt_remote".into());
        s.open_new_conversation();
        assert!(s.launch_worktrees().is_empty());
        assert!(s.shell.launch_worktree.is_none());
        assert_eq!(s.active_launch_targets().len(), 3);
        assert_eq!(
            s.current_launch_target().unwrap().target_project_id,
            "proj_patterm"
        );
        assert_eq!(s.launch_upload_route(), None);
        assert!(s.launch_worktrees().iter().all(|worktree| worktree.host.is_none()));

        s.shell.launch_prompt = rune::TextEdit::new("Keep this draft");
        s.add_attachment(rune::FileHandle::from_bytes("notes.txt", b"one".to_vec()));
        let id = s.composer_files()[0].id.clone();
        let first_token = s.composer_files()[0].upload_token;
        assert_eq!(s.composer_files()[0].route, None);

        assert!(s.choose_launch_target("mac-studio:proj_remote"));
        assert_eq!(s.shell.launch_prompt.text, "Keep this draft");
        let target = s.current_launch_target().unwrap();
        assert_eq!(target.project_id, "proj_patterm");
        assert_eq!(target.target_project_id, "mac-studio:proj_remote");
        assert_eq!(target.host.as_deref(), Some("mac-studio"));
        assert_eq!(target.host_id.as_deref(), Some("host_mac"));
        assert_eq!(s.launch_target_host().as_deref(), Some("mac-studio"));
        assert_eq!(
            s.launch_upload_route().as_deref(),
            Some("mac-studio:new-conversation")
        );
        assert_eq!(s.launch_target_error(), None);
        assert_eq!(
            upload_path("notes.txt", s.launch_upload_route().as_deref()),
            "/api/upload?name=notes.txt&process_id=mac-studio%3Anew-conversation"
        );
        assert_eq!(s.launch_agents_path(Some("mac-studio")), "/api/agents?figures=rune&host=mac-studio");
        assert_eq!(s.launch_agents_path(None), "/api/agents?figures=rune");
        let worktrees = s.launch_worktrees();
        assert_eq!(worktrees.len(), 1);
        assert_eq!(worktrees[0].id, "mac-studio:wt_remote");

        // The upload moves to the chosen machine, and a late reply for the old route is dropped.
        let attachment = &s.composer_files()[0];
        assert_eq!(attachment.id, id);
        assert_eq!(
            attachment.route.as_deref(),
            Some("mac-studio:new-conversation")
        );
        assert_ne!(attachment.upload_token, first_token);
        assert_eq!(attachment.status, AttachmentStatus::Ready);
        let moved_token = attachment.upload_token;
        s.on_upload_reply(
            &format!("{id}:{first_token}"),
            true,
            Some(serde_json::json!({"path":"/old/notes.txt"})),
            None,
        );
        assert_eq!(s.composer_files()[0].path, None, "old target reply dropped");
        s.on_upload_reply(
            &format!("{id}:{moved_token}"),
            true,
            Some(serde_json::json!({"path":"/remote/notes.txt"})),
            None,
        );
        assert_eq!(
            s.composer_files()[0].path.as_deref(),
            Some("/remote/notes.txt")
        );

        // The palette launch page names the target and offers this project's machines.
        s.open_palette();
        s.palette_push(PalettePage::Launch);
        assert!(s.palette_visible().iter().any(|row| {
            row.label == "Target"
                && row
                    .hint
                    .as_deref()
                    .is_some_and(|hint| hint.contains("mac-studio"))
        }));
        s.palette_push(PalettePage::LaunchField(PaletteLaunchField::Target));
        let rows = s.palette_visible();
        assert!(
            rows.iter()
                .any(|row| row.hint.as_deref() == Some("mac-studio") && row.current)
        );
        assert!(
            rows.iter()
                .any(|row| row.hint.as_deref() == Some("This computer"))
        );
        s.close_palette();

        // Offline refuses before dispatch, keeping the draft and attachments.
        s.settings
            .hosts
            .as_mut()
            .unwrap()
            .peers
            .iter_mut()
            .find(|peer| peer.name == "mac-studio")
            .unwrap()
            .link
            .state = PeerLinkState::Offline;
        assert!(s.launch_target_error().unwrap().contains("offline"));
        s.shell.launch_harness = HarnessId::Claude;
        s.launch_agent();
        assert!(!s.shell.launch_pending);
        assert!(s.shell.launch_error.as_deref().unwrap().contains("offline"));
        assert_eq!(s.shell.launch_prompt.text, "Keep this draft");

        // Re-pairing the same name to another host refuses until the target is chosen again.
        let peer = s
            .settings
            .hosts
            .as_mut()
            .unwrap()
            .peers
            .iter_mut()
            .find(|peer| peer.name == "mac-studio")
            .unwrap();
        peer.link.state = PeerLinkState::Connected;
        peer.host_id = "host_mac_new".into();
        s.refresh_launch_target_fence();
        assert!(s.launch_target_error().unwrap().contains("replaced"));
        s.projects
            .iter_mut()
            .find(|project| project.id == "proj_patterm")
            .unwrap()
            .remotes
            .iter_mut()
            .find(|remote| remote.project_id == "mac-studio:proj_remote")
            .unwrap()
            .host_id = Some("host_mac_new".into());
        assert!(s.choose_launch_target("mac-studio:proj_remote"));
        assert_eq!(s.launch_target_error(), None);
        let attachment = &s.composer_files()[0];
        assert_eq!(
            attachment.route.as_deref(),
            Some("mac-studio:new-conversation")
        );
        assert_eq!(attachment.path, None, "a path on the old host is cleared");
        assert_ne!(attachment.upload_token, moved_token);

        // A linked project that disappears refuses without falling back to local.
        s.projects
            .iter_mut()
            .find(|project| project.id == "proj_patterm")
            .unwrap()
            .remotes
            .retain(|remote| remote.project_id != "mac-studio:proj_remote");
        s.refresh_launch_target_fence();
        assert!(s.launch_target_error().unwrap().contains("no longer available"));
        assert_eq!(s.launch_target_host().as_deref(), Some("mac-studio"));
        assert_eq!(
            s.selected_launch_target_id().as_deref(),
            Some("mac-studio:proj_remote")
        );
        s.launch_agent();
        assert!(s.shell.launch_error.as_deref().unwrap().contains("no longer available"));
        assert_eq!(s.shell.launch_prompt.text, "Keep this draft");

        // An offline linked peer is selectable but refuses with its own reason.
        assert!(s.choose_launch_target("travel-laptop:proj_offline"));
        assert!(s.shell.launch_error.as_deref().unwrap().contains("offline"));

        // Choosing this computer moves the upload back locally.
        assert!(s.choose_launch_target("proj_patterm"));
        assert_eq!(s.launch_target_error(), None);
        assert_eq!(s.launch_upload_route(), None);
        assert_eq!(s.composer_files()[0].route, None);
        assert_eq!(s.shell.launch_prompt.text, "Keep this draft");
    }

    #[test]
    fn remote_project_default_target_refuses_a_replaced_host_without_fallback() {
        let mut s = AppState::demo();
        s.selected_project_id = Some("proj_rune".into());
        s.open_new_conversation();
        assert_eq!(
            s.current_launch_target().unwrap().target_project_id,
            "proj_rune"
        );
        assert_eq!(s.launch_target_error(), None);

        s.settings
            .hosts
            .as_mut()
            .unwrap()
            .peers
            .iter_mut()
            .find(|peer| peer.name == "mac-studio")
            .unwrap()
            .host_id = "host_other".into();
        assert!(s.launch_target_error().unwrap().contains("replaced"));
        s.shell.launch_harness = HarnessId::Claude;
        s.shell.launch_prompt = rune::TextEdit::new("Launch");
        s.launch_agent();
        assert!(s.shell.launch_error.as_deref().unwrap().contains("replaced"));
        assert_eq!(s.selected_launch_target_id().as_deref(), Some("proj_rune"));
        assert!(!s.shell.launch_pending);
    }
}

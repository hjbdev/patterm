# Sprites Sandbox Git Workflow

Patterm keeps all Git credentials, `origin` remotes, and provider CLI logins (`gh` / `tea`) strictly on the host. A remote Sprites sandbox receives only a clean, committed-only Git bundle checked out on an immutable per-sandbox branch (`patterm/sb-<id>`) with zero remotes and zero host secrets.

Nothing is imported, pushed, or turned into a pull request automatically. Every host Git action requires explicit owner review and confirmation in Rune.

## How Changes Move From a Sandbox to Your Repository

1. **Agent works inside the Sprite**
   - The checkout starts at your repository's base commit on `patterm/sb-<id>`, with your host repository's effective `user.name` and `user.email` (or `Patterm Sandbox <sandbox@patterm.local>` if unset).
   - For edit-only tasks, uncommitted changes are captured separately in `changes.patch` without requiring any commits. When asked to commit (or prepare changes for branch import/push), the agent uses normal `git add` / `git commit` locally inside the sandbox on `patterm/sb-<id>`.
   - Optionally, when asked to prepare a push or pull request, the agent can run `patterm-publish push` or `patterm-publish pr --title "..."` inside the Sprite. This writes a review-only request file outside the checkout so it never dirties `git status` and never publishes anything on its own.

2. **Retrieve**
   - Trigger **Retrieve changes** from Rune (or `POST /api/sandboxes/{sandbox}/retrieve`).
   - Patterm captures two separate artifacts on the host without modifying your working tree:
     - **Commits (`commits.bundle`)**: every commit created beyond the sandbox's base commit.
     - **Uncommitted edits (`changes.patch`)**: dirty working-tree, staged, and untracked changes kept separate from commits.
   - If the agent ran `patterm-publish`, its suggested title, body, base branch, and draft flag appear as review-only defaults that you can edit or dismiss.

3. **Review and Import to Local Branch**
   - Review the commit list and the committed-only diff (`GET /api/sandboxes/{sandbox}/retrievals/{retrieval}/commits-patch`), separate from any dirty patch.
   - Confirm **Import** to write the reviewed commits directly into local `refs/heads/patterm/sb-<id>` via an atomic ref update.
   - Your current checkout, `HEAD`, staging area, and working tree are **never touched**. If you want to test or inspect the imported commits in a checkout, switch to `patterm/sb-<id>` (or create a worktree) manually on the host.
   - Later retrievals can fast-forward `patterm/sb-<id>` safely as long as the local branch still points to the last imported commit and is not checked out in any worktree.

4. **Push Reviewed Commit to `origin`**
   - Confirm **Push** in Rune after reviewing the exact host name, repository path, sanitized `origin` URL, branch (`patterm/sb-<id>`), and commit SHA.
   - Patterm pushes strictly non-force with `--no-follow-tags` and `--recurse-submodules=no`, bound to a server-derived destination fingerprint so a mid-review remote change is refused.
   - Project `pre-push` hooks run normally; if a hook rejects the push, Patterm surfaces the hook output and aborts.

5. **Open Pull Request (`gh` / `tea`)**
   - After the reviewed commit is pushed, confirm **Open PR** with your chosen base branch, title, body, and draft toggle.
   - Patterm re-verifies that `origin/patterm/sb-<id>` still points to the exact reviewed commit and that the target base branch exists on `origin`.
   - Patterm invokes the host's native CLI targeting the exact validated repository:
     - GitHub: `gh pr create --repo HOST/OWNER/REPO ...`
     - Gitea / Forgejo: `tea pulls create --remote origin ...`
   - Once created, Patterm attaches the verified PR URL as a session reference (Patterm stores the link and does not synchronize external PRs or issues).

## Provider Requirements

- **Push** works with any valid single-destination Git `origin` remote configured on the host (HTTPS, SSH, or local bare mirror) whose effective push URL matches its fetch URL.
- **GitHub PRs** require the GitHub CLI (`gh`) installed and authenticated on the host owning the sandbox (`gh auth status`).
- **Gitea / Forgejo PRs** require the Gitea CLI (`tea`) installed with a configured login matching the `origin` remote (`tea logins list`).
- **Custom / self-hosted domains**: Patterm detects `github.com`, `*.github.com`, `codeberg.org`, and hostnames containing `gitea`/`forgejo` or starting with `git.`. For other self-hosted domains, set `PATTERM_SANDBOX_GITHUB_HOSTS` or `PATTERM_SANDBOX_GITEA_HOSTS` (comma-separated hostnames) in the Patterm server environment.

## Limits and Guardrails

- **Git preconditions**: Shallow repositories (`git rev-parse --is-shallow-repository == true`) are rejected before provisioning. Run `git fetch --unshallow` first, or use an empty folder.
- **Empty-folder sandboxes**: Sandboxes started from an empty folder have no Git repository and use bounded `.tar.gz` archive retrieval (16 MiB default) instead of branch import, push, or PR actions.
- **Transfer caps**: Clean Git bundle upload is capped at 64 MiB; retrieval payloads are capped at 32 MiB; patch preview reads are bounded to 2 MiB.
- **Strict scope**:
  - Assigned branch `patterm/sb-<id>` is immutable; a VM can never pick another branch, remote, or force flag.
  - Multiple push URLs on `origin` or a `pushurl` / `pushInsteadOf` differing from the fetch URL are refused.
  - Ambient `GIT_DIR` / `GIT_WORK_TREE` and ambient `GH_REPO` / `GH_HOST` / `TEA_REPO` environment overrides are ignored.
  - Double submissions are prevented per sandbox; once a PR is opened for a sandbox, opening a duplicate PR is refused.

## Recovery

- **Pre-push hook rejected the push**: Inspect the surfaced hook error, fix the issue in the sandbox (or locally after checking out `patterm/sb-<id>`), re-retrieve/import if fixed in the sandbox, and retry Push.
- **Branch checked out in a worktree**: Switch that worktree to another branch (`git switch main`) before importing newer commits into `patterm/sb-<id>`.
- **Local branch already exists or diverged**: If you committed locally on `patterm/sb-<id>` or an older branch collided, rename or delete the local branch explicitly on the host before importing again.
- **Remote branch collision**: If `origin/patterm/sb-<id>` already points to a commit not pushed by this sandbox, Patterm refuses to overwrite it. Inspect the remote branch manually.
- **Uncommitted changes (`changes.patch`)**: Dirty edits stay in the retrieval directory on the host and are never mixed into imported commits. Review the dirty patch in Rune or apply it explicitly (`git apply <patch_path>`) on a branch of your choice.
- **Stale retrieval or destination drift**: If a newer retrieval happened or `origin` changed while a confirmation modal was open, refresh Git status and confirm against the updated commit and destination.

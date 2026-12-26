# Working with Git in a Sprites sandbox

In Rune, open **Settings › Experimental › Sandboxes** on the host that owns your project. Configure Sprites and enable sandboxes. Start Codex or Claude Code with **Run on › New sandbox**. You can send a prompt straight away. Patterm queues it until the workspace is ready.

The host is the machine running the Patterm server for this project. If you connect to your VPS from your phone or desktop, imports go to the repository on that VPS.

## What goes into the Sprite

Patterm sends the committed history reachable from the selected revision. Check the history for sensitive files before uploading it. Uncommitted edits, your Git remotes, credential helpers and provider CLI logins stay on the host.

The checkout starts on `patterm/sb-<id>`. Commits use the host repository’s effective Git name and email, falling back to `Patterm Sandbox <sandbox@patterm.local>`. Signing is disabled in this checkout.

Ask the agent to commit when you want to bring a branch back. It can use normal `git add` and `git commit`. For a proposed push or pull request it can also run `patterm-publish push` or `patterm-publish pr --title "..."`. These commands record a suggestion outside the checkout. You can edit or dismiss it after retrieval. The suggestion may be lost if the Sprite clears its temporary directory on a cold boot.

## Review and publish

1. **Retrieve changes** before destroying the Sprite. Open **Git & Publish** to compare the committed diff with the separate patch of staged, unstaged and untracked edits. Ignored untracked files are excluded.
2. **Import commits** to create the assigned branch on the host. This leaves your current checkout and staging area alone. Later imports can advance the branch if it still points to the last imported revision and no worktree has it checked out.
3. **Push** after checking the host, repository, origin, branch and exact commit. Patterm pushes only that commit to the assigned branch. It runs the project’s pre-push hooks, never force-pushes and skips tags and submodules.
4. **Create a pull request** if needed. Review the base branch, title, body and draft setting. Patterm checks the remote head and base, invokes the host CLI and attaches the resulting link to the conversation. Only one PR can be opened through this workflow per sandbox.

Each of the last three steps requires its own confirmation. You can stop after any step. To include edits shown only in `changes.patch`, ask the agent to commit them and retrieve again. Alternatively, inspect the patch on the host and use `git apply --check <patch_path>` before applying it to your chosen checkout.

## Host requirements

- Use a full Git checkout with at least one commit. For a shallow clone, fetch the full history with `git fetch --unshallow` first. The upload limit is 64 MiB for the Git bundle. Retrieval is limited to 32 MiB and diff reads to 2 MiB.
- An empty folder works without Git. Its files come back in a compressed archive limited to 16 MiB by default. Branch import and publishing are unavailable.
- Push requires one `origin` destination with matching effective fetch and push URLs. Patterm ignores ambient Git directory and provider repository overrides.
- For GitHub, check `gh auth status` on the host. For Gitea or Forgejo, check `tea logins list`. Patterm recognises `github.com`, its subdomains, `codeberg.org`, names containing `gitea` or `forgejo` and names starting with `git.`. For custom domains, set `PATTERM_SANDBOX_GITHUB_HOSTS` or `PATTERM_SANDBOX_GITEA_HOSTS` to comma-separated hostnames in the server environment.

## If an action is blocked

- **Staged and working copies differ** — Retrieval stops if a staged version would be lost in the patch. Check `git diff --cached` and `git diff` inside the Sprite. To keep both versions, commit the staged changes first, then retrieve again. Resolve any merge conflicts before retrying. Keep the Sprite until retrieval succeeds.
- **Branch collision or divergence** — Inspect the existing branch and preserve its work. Patterm refuses to overwrite an unrelated local or remote branch. Switch any worktree using the assigned branch to another branch before importing.
- **Rejected push** — Read the hook output, fix the problem in the Sprite, commit and retrieve again. Import the updated commit before retrying.
- **Changed destination or newer retrieval** — Refresh Git status and review the current commit and destination before confirming again.

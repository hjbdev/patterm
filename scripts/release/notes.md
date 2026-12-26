## Patterm 0.10.0-beta.1

You can now run Codex and Claude Code in a disposable Sprites workspace from Rune. Local sessions keep working as before. Sandboxes are experimental and off by default.

### Try a sandbox

1. On a Linux or macOS host, open **Settings › Experimental › Sandboxes**. Add your Sprites token, enable sandboxes and check the default placement. Windows hosts can still run local sessions.
2. Start an agent in an empty folder or a Git project. Choose **New sandbox** and send your first prompt while the workspace starts.
3. Choose **Retrieve changes** before destroying the sandbox. **Git & Publish** lets you review edits and commits separately. You decide whether to import commits to a branch on the host, push or open a pull request.

Sprites usage can incur charges. Turning off sandboxes prevents new launches and leaves existing workspaces available. Destroy each workspace when you finish with it.

Git projects need a full checkout. Patterm uploads committed history up to 64 MiB. Check the history for sensitive files before starting. Local uncommitted changes stay on the host. See the [Git workflow](https://github.com/hjbdev/patterm/blob/v0.10.0-beta.1/docs/sandbox-git-workflow.md) for limits and recovery.

### Updating from 0.9.0

Back up your Patterm data before trying the beta. Update the server, paired hosts and Rune clients together. On Linux, enable prereleases in Settings › About or run this in a terminal outside Patterm.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.10.0-beta.1/install.sh | bash -s -- --version 0.10.0-beta.1 --update
```

For earlier versions, read the [0.9.0 upgrade notes](https://github.com/hjbdev/patterm/releases/tag/v0.9.0) first.

This beta also fixes idle automation cleanup, uninstalling custom installations and the explanation shown when pairing is unavailable.

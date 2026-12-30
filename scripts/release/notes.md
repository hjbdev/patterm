## Patterm 0.10.0-beta.2

If you run 0.10.0-beta.1, **update to beta.2**. This beta has everything fixed in 0.9.1, including both security fixes missing from beta.1. 0.9.1 is older than the beta, so it can’t fix a beta.1 install.

**Tailscale “Only me” now checks your login on localhost too**, even if Patterm starts before Tailscale. Before, if you had no password set, someone else on your tailnet could get in by naming localhost. Patterm also refuses Tailscale logins on localhost if switching data folders or reinstalling leaves you without a saved owner.

**Auto mode no longer sends your OpenCode Zen key to TypeSafe AI or your own endpoint** when you haven’t entered a key. If you use either, enter its key in Settings.

If you updated from 0.8.0 or an early beta to 0.9.0 in Settings › About on Linux, **check `~/.config/patterm/patterm.env`**. That update removed any lines you’d added, including `PATTERM_OWNER_LOGIN`. Restore those lines. For “Only me”, you can choose it again in Settings › Remote access instead.

### Sandboxes in Rune

Open **Sandboxes** alongside **Usage** to see how much capacity is available on the selected host, check startup times and find workspaces that need attention.

You can now restart a busy sandboxed agent after confirming. Stopping an agent just as its sandbox becomes ready leaves the workspace available to resume. See the [changelog](https://github.com/hjbdev/patterm/blob/v0.10.0-beta.2/CHANGELOG.md) for all the fixes.

Sandboxes are still experimental and off by default. See the [0.10.0-beta.1 notes](https://github.com/hjbdev/patterm/releases/tag/v0.10.0-beta.1) for how to try one.

### Updating

Update the server, paired hosts and Rune clients together. If you’re on 0.9.0 or 0.9.1, back up your Patterm data first.

On Linux, macOS or Windows, turn on “Include pre-releases” in Settings › About, then update there. With it off, Patterm doesn’t offer this beta, and says 0.10.0-beta.1 is up to date. On Linux, you can also run this in a terminal outside Patterm:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.10.0-beta.2/install.sh | bash -s -- --version 0.10.0-beta.2 --update
```

On Android, install `patterm-0.10.0-beta.2-android-arm64.apk` over the existing app.

For versions before 0.9.0, read the [0.9.0 notes](https://github.com/hjbdev/patterm/releases/tag/v0.9.0) first.

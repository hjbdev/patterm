## Patterm 0.9.1

**Tailscale “Only me” now checks your login on localhost too**, even if Patterm starts before Tailscale. Before, if you had no password set, someone else on your tailnet could get in by naming localhost. Patterm also refuses Tailscale logins on localhost if switching data folders or reinstalling leaves you without a saved owner.

**Auto mode no longer sends your OpenCode Zen key to TypeSafe AI or your own endpoint** when you haven’t entered a key. If you use either, enter its key in Settings.

If you updated from 0.8.0 or an early beta to 0.9.0 in Settings › About on Linux, **check `~/.config/patterm/patterm.env`**. That update removed any lines you’d added, including `PATTERM_OWNER_LOGIN`. Restore those lines. For “Only me”, you can choose it again in Settings › Remote access instead.

If an earlier install missed your 0.6 desktop projects, update first, then run the installer with `--migrate` for instructions. After switching, set your password again. Leave the Tailscale choice in Settings alone, as it doesn’t work with this folder. Set up Tailscale Serve yourself, as the README describes.

On Linux, new installs and updates run with the command now point the app at the port you chose. A first install leaves existing `versions` and `previous` folders alone, and `uninstall.sh` no longer deletes your whole `PATTERM_HOME`.

**An agent finishing a turn no longer wakes a bot that has Digests on.** The bot hears about finished turns with the next message or notification it gets. Requests, failures, messages and agents the bot started itself still wake it straight away.

Agents started by automations now stop after reporting and sitting idle for 10 minutes. See the [changelog](https://github.com/hjbdev/patterm/blob/v0.9.1/CHANGELOG.md) for all the fixes.

### Updating

- On Linux, Windows and macOS, update from 0.9.0 in Settings › About.
- On Android, install `patterm-0.9.1-android-arm64.apk` over the existing app.
- In a browser, reload Patterm after updating the server.

### Updating from 0.8.0

Read the [0.9.0 notes](https://github.com/hjbdev/patterm/releases/tag/v0.9.0) for what changed and what to save first.

On **Linux**, run this outside Patterm instead of updating from Settings › About.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.1/install.sh | bash -s -- --version 0.9.1 --update
```

On macOS and Windows, quit the old app first. Your data stays in the old app.

**macOS** (Terminal)

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.1/install-macos.sh | bash -s -- --version 0.9.1
```

**Windows** (PowerShell)

```powershell
& ([scriptblock]::Create((irm https://github.com/hjbdev/patterm/releases/download/v0.9.1/install.ps1))) -Version 0.9.1
```

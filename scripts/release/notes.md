## Patterm 0.10.0-beta.4

### Hand off a conversation

Use `/handoff` in a live conversation or open a past conversation in History to continue with a different harness or model. The new agent gets a compact summary. You can still read the earlier messages above the handoff divider.

### History search and permissions

- Agents can search across handoffs with `history_grep`, browse turns with `history_outline` and read a range of messages with `history_get`. These replace `search_conversation_history`.
- Auto mode now uses one confidence threshold and considers recent messages, including the original user request when a subagent is working.
- Parent agents can grant one-off permissions to their subagents. Plans, automations and secret tools still require separate review.

See the [changelog](https://github.com/hjbdev/patterm/blob/v0.10.0-beta.4/CHANGELOG.md) for the full list.

### Updating

Update the server, paired hosts and Rune clients together. If you’re on 0.9.0 or 0.9.1, back up your Patterm data first.

On Linux, macOS or Windows, turn on “Include pre-releases” in Settings › About, then update there. On Linux, you can also run this in a terminal outside Patterm:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.10.0-beta.4/install.sh | bash -s -- --version 0.10.0-beta.4 --update
```

On Android, install `patterm-0.10.0-beta.4-android-arm64.apk` over the existing app.

For versions before 0.9.0, read the [0.9.0 notes](https://github.com/hjbdev/patterm/releases/tag/v0.9.0) first.

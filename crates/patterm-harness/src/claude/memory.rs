//! The file the memory UserPromptSubmit hook reads.

use super::*;

/// Settings holding a UserPromptSubmit hook that prints the memory the
/// driver left in `hook`, at most once: renaming the file takes it, so a
/// later prompt never repeats it.
pub fn memory_hook_settings(hook: &std::path::Path) -> Value {
    let path = hook.to_string_lossy();
    let command = if cfg!(windows) {
        // Claude's own shell there is Git Bash, which may not be installed.
        let quoted = format!("'{}'", path.replace('\'', "''"));
        json!({
            "type": "command",
            "shell": "powershell",
            "command": format!(
                "$f={quoted}; $t=\"$f.$PID\"; try {{ [IO.File]::Move($f, $t) }} catch {{ exit 0 }}; \
                 [Console]::OutputEncoding=New-Object Text.UTF8Encoding $false; \
                 [Console]::Out.Write([IO.File]::ReadAllText($t)); [IO.File]::Delete($t)"
            ),
        })
    } else {
        let quoted = format!("'{}'", path.replace('\'', "'\\''"));
        json!({
            "type": "command",
            "command": format!(
                "cat >/dev/null; f={quoted}; if mv \"$f\" \"$f.$$\" 2>/dev/null; then cat \"$f.$$\"; rm -f \"$f.$$\"; fi"
            ),
        })
    };
    json!({ "hooks": { "UserPromptSubmit": [{ "hooks": [command] }] } })
}

/// Writes `settings` (owner-only) as the launch's `--settings` file:
/// `base`, if any, with the memory hook added to its UserPromptSubmit hooks.
pub fn write_memory_settings(
    settings: &std::path::Path,
    base: Option<&std::path::Path>,
    hook: &std::path::Path,
) -> std::io::Result<()> {
    let mut merged = match base {
        Some(base) => serde_json::from_slice::<Value>(&std::fs::read(base)?)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?,
        None => json!({}),
    };
    let Some(object) = merged.as_object_mut() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Claude settings must be a JSON object",
        ));
    };
    let entry = memory_hook_settings(hook)["hooks"]["UserPromptSubmit"][0].clone();
    let hooks = object.entry("hooks").or_insert_with(|| json!({}));
    if !hooks.is_object() {
        *hooks = json!({});
    }
    let submit = hooks
        .as_object_mut()
        .map(|hooks| hooks.entry("UserPromptSubmit").or_insert_with(|| json!([])));
    match submit {
        Some(Value::Array(list)) => list.push(entry),
        Some(other) => *other = json!([entry]),
        None => {}
    }
    crate::write_private(
        settings,
        &serde_json::to_vec_pretty(&merged).unwrap_or_default(),
    )
}

impl State {
    // A hook that takes the file mid-update can see an update twice, which is
    // harmless; it never misses one.
    pub(super) fn leave_memory(&self, text: &str, replace: bool) -> std::io::Result<()> {
        let Some(path) = &self.launch.memory_hook else {
            return Ok(());
        };
        if text.is_empty() {
            return Ok(());
        }
        let earlier = if replace {
            String::new()
        } else {
            std::fs::read(path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .and_then(|value| {
                    value
                        .pointer("/hookSpecificOutput/additionalContext")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_default()
        };
        let context = if earlier.is_empty() {
            text.to_owned()
        } else {
            format!("{earlier}\n\n{text}")
        };
        let body = json!({ "hookSpecificOutput": { "hookEventName": "UserPromptSubmit", "additionalContext": context } });
        let mut staging = path.as_os_str().to_owned();
        staging.push(format!(
            ".{}.{}",
            std::process::id(),
            &Uuid::new_v4().simple().to_string()[..8]
        ));
        let staging = PathBuf::from(staging);
        write_private(&staging, body.to_string().as_bytes())?;
        std::fs::rename(&staging, path)
    }

    // After compaction the whole memory goes out again. A failure leaves the
    // refresh due for the next update.
    pub(super) fn refresh_memory(&mut self) -> std::io::Result<()> {
        self.memory_refresh = true;
        self.leave_memory(&self.memory_snapshot, true)?;
        self.memory_refresh = false;
        Ok(())
    }
}

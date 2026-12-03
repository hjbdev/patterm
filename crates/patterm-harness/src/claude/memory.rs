//! The file the memory UserPromptSubmit hook reads.

use super::*;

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

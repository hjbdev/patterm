//! Clears out the videos HTML figures showed: temporary copies in
//! `<data>/figure-videos`. Nothing adds to them now.

use std::path::Path;
use std::time::{Duration, SystemTime};

const MAX_STORED_BYTES: u64 = 1024 * 1024 * 1024;
const RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// A partial copy older than this was abandoned by a crash.
const ABANDONED: Duration = Duration::from_secs(24 * 60 * 60);

/// Removes expired copies, then the oldest past the budget.
pub async fn prune(data_dir: &Path) {
    let now = SystemTime::now();
    let Ok(mut entries) = tokio::fs::read_dir(data_dir.join("figure-videos")).await else {
        return;
    };
    let mut kept = Vec::new();
    let mut total = 0;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let Ok(metadata) = tokio::fs::metadata(entry.path()).await else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let path = entry.path();
        let partial = path
            .extension()
            .is_some_and(|extension| extension == "part");
        let modified = metadata.modified().unwrap_or(now);
        let limit = if partial { ABANDONED } else { RETENTION };
        if now.duration_since(modified).unwrap_or_default() > limit {
            let _ = tokio::fs::remove_file(&path).await;
        } else {
            total += metadata.len();
            kept.push((modified, metadata.len(), path, partial));
        }
    }
    kept.sort();
    for (_, size, path, partial) in kept {
        if total <= MAX_STORED_BYTES {
            break;
        }
        if partial {
            continue;
        }
        let _ = tokio::fs::remove_file(path).await;
        total -= size;
    }
}

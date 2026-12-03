//! A test binary that is also its own fake CLI: run with `FAKE` set, it
//! plays the CLI a driver launched; otherwise it runs its tests, each
//! against a fresh fake.

#![allow(dead_code, reason = "each test binary uses part of it")]

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::ExitCode;
use std::time::Duration;

pub const FAKE: &str = "PATTERM_HARNESS_FAKE";

pub type Test = (&'static str, fn() -> Pin<Box<dyn Future<Output = ()>>>);

/// Runs `fake` when this binary was launched as the CLI, else the tests
/// whose names contain the filter cargo passed.
pub fn main(fake: fn(), tests: &[Test]) -> ExitCode {
    if std::env::var_os(FAKE).is_some() {
        fake();
        return ExitCode::SUCCESS;
    }
    let filter = std::env::args().skip(1).find(|arg| !arg.starts_with('-'));
    let mut failed = 0;
    for (name, test) in tests {
        if filter
            .as_deref()
            .is_some_and(|filter| !name.contains(filter))
        {
            continue;
        }
        // A runtime per test, so nothing one test left running reaches the
        // next.
        let outcome = std::panic::catch_unwind(|| {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(async { tokio::time::timeout(Duration::from_secs(30), test()).await })
        });
        match outcome {
            Ok(Ok(())) => println!("test {name} ... ok"),
            Ok(Err(_)) => {
                failed += 1;
                println!("test {name} ... FAILED: timed out");
            }
            Err(_) => {
                failed += 1;
                println!("test {name} ... FAILED");
            }
        }
    }
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// The test binary, to launch as the fake CLI.
pub fn executable() -> PathBuf {
    std::env::current_exe().unwrap()
}

/// A scratch directory for one test, removed when dropped.
pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "patterm-harness-{name}-{}-{}",
            std::process::id(),
            uuid_like()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn uuid_like() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

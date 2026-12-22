//! Server paths typed by the owner.

use std::cmp::Ordering;
use std::path::{Component, Path, PathBuf};

use axum::http::StatusCode;

use crate::error::{AppError, AppResult};

pub fn home() -> AppResult<PathBuf> {
    std::env::home_dir().ok_or_else(|| {
        AppError::http(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the server has no home folder",
        )
    })
}

/// `~` and `~/…` expanded, as a shell would.
pub fn expand_home(requested: &str, home: &Path) -> PathBuf {
    match requested.strip_prefix('~') {
        Some("") => home.to_path_buf(),
        Some(rest) if rest.starts_with(std::path::is_separator) => {
            home.join(rest.trim_start_matches(std::path::is_separator))
        }
        _ => PathBuf::from(patterm_platform::path::native(requested)),
    }
}

/// `.` and `..` resolved by name, not through symlinks, as Node's
/// `path.resolve` does.
pub fn normalise(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => resolved.push(other),
        }
    }
    resolved
}

/// Names in the order a person reads them: case ignored, and runs of digits
/// compared as numbers, so `v2` comes before `v10`.
pub fn natural_order(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let number = |chars: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                        digits.push(digit);
                    }
                    digits
                };
                let (x, y) = (number(&mut a), number(&mut b));
                let (x, y) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
                match x.len().cmp(&y.len()).then_with(|| x.cmp(y)) {
                    Ordering::Equal => {}
                    other => return other,
                }
            }
            (Some(x), Some(y)) => {
                a.next();
                b.next();
                match x.to_lowercase().cmp(y.to_lowercase()) {
                    Ordering::Equal => {}
                    other => return other,
                }
            }
        }
    }
}

pub fn utf8(path: &Path) -> AppResult<&str> {
    path.to_str().ok_or_else(|| {
        AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("path is not UTF-8: {}", path.display()),
        )
    })
}

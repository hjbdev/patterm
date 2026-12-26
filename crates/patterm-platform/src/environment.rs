//! Reading environment maps. Windows ignores the case of a variable's name
//! (`Path`, `PATH`), but a copied map doesn't.

use std::collections::HashMap;
use std::path::PathBuf;

/// The value of `name`, whatever its case on Windows.
pub fn value<'a>(environment: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    match environment.get(name) {
        Some(value) => Some(value),
        None if cfg!(windows) => find(environment, name),
        None => None,
    }
}

/// [`value`] for variables held in any other collection.
pub fn find<'a>(
    variables: impl IntoIterator<Item = (&'a String, &'a String)>,
    name: &str,
) -> Option<&'a str> {
    variables
        .into_iter()
        .find(|(key, _)| same(key, name))
        .map(|(_, value)| value.as_str())
}

/// Whether two names mean the same variable.
pub fn same(one: &str, other: &str) -> bool {
    one == other || (cfg!(windows) && one.eq_ignore_ascii_case(other))
}

/// Sets `name`, replacing a differently cased variable on Windows.
pub fn set(environment: &mut HashMap<String, String>, name: &str, value: String) {
    if cfg!(windows) {
        environment.retain(|key, _| !key.eq_ignore_ascii_case(name));
    }
    environment.insert(name.to_owned(), value);
}

/// The home directory an agent CLI uses. Windows programs read `USERPROFILE`
/// and ignore `HOME`, which Git Bash may set to a POSIX-style path.
pub fn home<'a>(
    environment: impl IntoIterator<Item = (&'a String, &'a String)>,
) -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    find(environment, name)
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
}

/// The variables a program this user starts now would get, where the system
/// keeps them apart from any running process: an installer that added itself
/// to PATH shows up at once. Linux and macOS leave them to the login shell.
#[cfg(windows)]
pub fn login() -> std::io::Result<HashMap<String, String>> {
    crate::windows::environment::login()
}

/// Where this user's programs keep their data.
pub fn data_home() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("LOCALAPPDATA")
            .filter(|directory| !directory.is_empty())
            .map(PathBuf::from);
    }
    std::env::home_dir().map(|home| home.join(".local/share"))
}

/// This machine's name, or nothing when it can't be read.
pub fn host_name() -> String {
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    #[cfg(target_os = "macos")]
    let name = nix::unistd::gethostname()
        .map(|name| name.to_string_lossy().trim_end_matches(".local").to_owned())
        .unwrap_or_default();
    #[cfg(all(unix, not(target_os = "macos")))]
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    name.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_ignore_case_on_windows_only() {
        let mut environment = HashMap::from([("Path".to_owned(), "a".to_owned())]);
        assert_eq!(value(&environment, "PATH"), cfg!(windows).then_some("a"));
        set(&mut environment, "PATH", "b".to_owned());
        assert_eq!(value(&environment, "PATH"), Some("b"));
        assert_eq!(environment.len(), if cfg!(windows) { 1 } else { 2 });
    }
}

//! Finding commands and starting them.
//!
//! Windows runs `.exe` files; npm and pnpm install CLIs as `.cmd` scripts,
//! which go through cmd.exe with its own quoting rules, an 8191-character
//! limit and no newlines. [`command`] starts what such a script would.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::environment;
use crate::fs::is_executable;

/// `name` on the environment's PATH, or itself when it names a path: the
/// first file this user may run. Windows tries each of PATHEXT's extensions,
/// and never picks a file without one, as npm puts a POSIX script there.
pub fn find(name: &str, environment: &HashMap<String, String>) -> Option<PathBuf> {
    if name.contains('/') || (cfg!(windows) && name.contains('\\')) {
        let path = std::path::absolute(name).ok()?;
        return candidates(path, environment)
            .into_iter()
            .find(|path| is_executable(path));
    }
    let path = environment::value(environment, "PATH")?;
    std::env::split_paths(path)
        .filter(|directory| !directory.as_os_str().is_empty())
        .flat_map(|directory| candidates(directory.join(name), environment))
        .find(|path| is_executable(path))
}

/// The file name of one of Patterm's own programs.
pub fn file_name(program: &str) -> String {
    format!("{program}{}", std::env::consts::EXE_SUFFIX)
}

/// `name` as this process would run it. Installers on macOS and Windows don't
/// always add their program to PATH, so there the application called `folder`
/// is tried too.
pub fn installed(name: &str, folder: &str) -> PathBuf {
    let unchanged = PathBuf::from(name);
    if !cfg!(any(windows, target_os = "macos")) {
        return unchanged;
    }
    let environment = std::env::vars().collect();
    find(name, &environment)
        .or_else(|| {
            if cfg!(target_os = "macos") {
                let bundle = format!("/Applications/{folder}.app/Contents/MacOS/{folder}");
                return Some(PathBuf::from(bundle)).filter(|program| program.is_file());
            }
            let programs = environment::value(&environment, "ProgramFiles")?;
            let program = Path::new(programs).join(folder).join(file_name(name));
            program.is_file().then_some(program)
        })
        .unwrap_or(unchanged)
}

fn candidates(path: PathBuf, environment: &HashMap<String, String>) -> Vec<PathBuf> {
    if !cfg!(windows) {
        return vec![path];
    }
    let extensions = environment::value(environment, "PATHEXT").unwrap_or(".COM;.EXE;.BAT;.CMD");
    let extensions = || {
        extensions
            .split(';')
            .filter(|extension| !extension.is_empty())
    };
    let named = path
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()));
    if named.is_some_and(|named| extensions().any(|known| known.eq_ignore_ascii_case(&named))) {
        return vec![path];
    }
    extensions()
        .map(|extension| {
            let mut name = path.clone().into_os_string();
            name.push(extension.to_ascii_lowercase());
            PathBuf::from(name)
        })
        .collect()
}

/// A command for `executable` with only `environment` set. Windows gives it
/// no console window.
pub fn command<'a>(
    executable: &Path,
    environment: impl IntoIterator<Item = (&'a String, &'a String)>,
) -> tokio::process::Command {
    let environment = environment
        .into_iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<HashMap<_, _>>();
    let (program, first) = resolve(executable, &environment);
    let mut command = tokio::process::Command::new(program);
    command.args(first).env_clear().envs(&environment);
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    command
}

/// What to run for `executable`, and any arguments that go before the
/// caller's. Only Windows changes it.
pub fn resolve(
    executable: &Path,
    environment: &HashMap<String, String>,
) -> (PathBuf, Option<OsString>) {
    let unchanged = || (executable.to_owned(), None);
    if !cfg!(windows) {
        return unchanged();
    }
    let file = executable
        .to_str()
        .and_then(|name| find(name, environment))
        .unwrap_or_else(|| executable.to_owned());
    if !has_extension(&file, &["cmd", "bat"]) {
        return (file, None);
    }
    // The standard library quotes for cmd.exe when a script stays a script.
    script_target(&file, environment).unwrap_or((file, None))
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension().is_some_and(|extension| {
        extensions
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// The program an npm or pnpm script runs. Both end in
/// `"%dp0%\<target>" %*` or `"%~dp0\<target>" %*`.
fn script_target(
    script: &Path,
    environment: &HashMap<String, String>,
) -> Option<(PathBuf, Option<OsString>)> {
    const LIMIT: u64 = 64 * 1024;
    if std::fs::metadata(script).ok()?.len() > LIMIT {
        return None;
    }
    let directory = script.parent()?;
    let target = directory.join(target_name(&std::fs::read_to_string(script).ok()?)?);
    if !target.is_file() {
        return None;
    }
    if has_extension(&target, &["exe", "com"]) {
        return Some((target, None));
    }
    if !has_extension(&target, &["js", "cjs", "mjs"]) {
        return None;
    }
    let bundled = directory.join("node.exe");
    let node = if bundled.is_file() {
        bundled
    } else {
        find("node", environment)?
    };
    Some((node, Some(target.into_os_string())))
}

fn target_name(script: &str) -> Option<PathBuf> {
    script.match_indices("%*").find_map(|(end, _)| {
        let before = script[..end].trim_end().strip_suffix('"')?;
        let quoted = &before[before.rfind('"')? + 1..];
        let prefix = ["%dp0%", "%~dp0"].into_iter().find(|prefix| {
            quoted
                .get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        })?;
        let name = quoted[prefix.len()..].trim_start_matches('\\');
        (!name.is_empty() && !name.contains('%')).then(|| name.split('\\').collect())
    })
}

/// The shell for terminals and typed commands: `$SHELL` on Linux and macOS; PowerShell
/// 7, else Windows PowerShell, on Windows.
pub fn default_shell(environment: &HashMap<String, String>) -> String {
    if !cfg!(windows) {
        return environment
            .get("SHELL")
            .filter(|shell| !shell.is_empty())
            .cloned()
            .unwrap_or_else(|| "/bin/sh".to_owned());
    }
    if let Some(shell) = find("pwsh", environment) {
        return shell.to_string_lossy().into_owned();
    }
    let root = environment::value(environment, "SystemRoot").unwrap_or(r"C:\Windows");
    format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe")
}

/// Arguments that run `line` through `shell`, or start it for typing.
pub fn shell_argv(shell: &str, line: Option<&str>) -> Vec<String> {
    let line = line.map(str::trim).filter(|line| !line.is_empty());
    let mut argv = vec![shell.to_owned()];
    if is_powershell(shell) {
        argv.push("-NoLogo".to_owned());
        argv.extend(line.map(|_| "-Command".to_owned()));
    } else {
        argv.extend(line.map(|_| "-lc".to_owned()));
    }
    argv.extend(line.map(str::to_owned));
    argv
}

/// Runs a POSIX shell command line. Windows uses the `sh` that comes with Git,
/// which Patterm needs anyway, so a line means the same on both. Without it,
/// PowerShell runs the line.
pub fn script(line: &str) -> tokio::process::Command {
    if cfg!(windows) {
        let environment = std::env::vars().collect();
        return match git_shell(&environment) {
            Some(shell) => {
                let mut command = tokio::process::Command::new(shell);
                // The space has the argument quoted, or a line such as `ls*`
                // would be expanded before the shell reads it.
                command.arg("-c").arg(format!(" {line}"));
                command
            }
            None => {
                let mut command = tokio::process::Command::new(default_shell(&environment));
                command.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", line]);
                command
            }
        };
    }
    let mut command = tokio::process::Command::new("sh");
    command.arg("-c").arg(line);
    command
}

/// `bin\sh.exe` in the Git installation whose `git.exe` is on PATH. That one
/// puts Git's own tools on PATH first, which `usr\bin\sh.exe` doesn't.
fn git_shell(environment: &HashMap<String, String>) -> Option<PathBuf> {
    let git = find("git", environment)?;
    git.ancestors()
        .skip(1)
        .take(4)
        .map(|directory| directory.join("bin").join("sh.exe"))
        .find(|shell| shell.is_file())
}

fn is_powershell(shell: &str) -> bool {
    let name = shell
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(shell)
        .to_ascii_lowercase();
    matches!(
        name.strip_suffix(".exe").unwrap_or(&name),
        "pwsh" | "powershell"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_targets_are_read_from_npm_and_pnpm_wrappers() {
        let npm = "@ECHO off\r\nSETLOCAL\r\nCALL :find_dp0\r\n...\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n";
        let pnpm = "@SETLOCAL\r\n@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\"  \"%~dp0\\global\\5\\claude.exe\" %*\r\n)";
        let parts = |path: PathBuf| {
            path.components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/")
        };
        assert_eq!(
            target_name(npm).map(parts),
            Some("node_modules/@openai/codex/bin/codex.js".to_owned())
        );
        assert_eq!(
            target_name(pnpm).map(parts),
            Some("global/5/claude.exe".to_owned())
        );
        assert_eq!(target_name("@echo off\r\necho %*"), None);
    }

    #[test]
    fn shells_get_their_own_arguments() {
        assert_eq!(
            shell_argv("/bin/zsh", Some(" ls ")),
            ["/bin/zsh", "-lc", "ls"]
        );
        assert_eq!(shell_argv("/bin/zsh", None), ["/bin/zsh"]);
        let pwsh = r"C:\Program Files\PowerShell\7\pwsh.exe";
        assert_eq!(
            shell_argv(pwsh, Some("dir")),
            [pwsh, "-NoLogo", "-Command", "dir"]
        );
        assert_eq!(shell_argv(pwsh, Some("  ")), [pwsh, "-NoLogo"]);
    }
}

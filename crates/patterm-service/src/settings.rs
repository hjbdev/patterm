//! `patterm.env`: the `NAME="value"` lines `patterm-server install-service`
//! writes, with `\` before `\`, `"`, `$` and a backtick.

#![cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "systemd reads it on Linux")
)]

/// The variables a settings file holds. Comments and lines that aren't
/// settings are skipped, as systemd does.
pub fn parse(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let (name, value) = line.trim().split_once('=')?;
            let valid = !name.is_empty()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !name.starts_with(|c: char| c.is_ascii_digit());
            valid.then(|| (name.to_owned(), unquote(value)))
        })
        .collect()
}

fn unquote(value: &str) -> String {
    let Some(quoted) = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
    else {
        return value.to_owned();
    };
    let mut plain = String::with_capacity(quoted.len());
    let mut characters = quoted.chars();
    while let Some(character) = characters.next() {
        plain.push(match character {
            '\\' => characters.next().unwrap_or('\\'),
            other => other,
        });
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_install_service_writes() {
        let text = "# kept\nPATTERM_DATA_DIR=\"C:\\\\Users\\\\a b\\\\\\$x\"\r\nPATTERM_PORT=8787\n1BAD=x\nnot a setting\n";
        assert_eq!(
            parse(text),
            [
                ("PATTERM_DATA_DIR".to_owned(), r"C:\Users\a b\$x".to_owned()),
                ("PATTERM_PORT".to_owned(), "8787".to_owned()),
            ]
        );
    }
}

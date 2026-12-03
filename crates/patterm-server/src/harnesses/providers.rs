//! The agent CLIs Patterm discovers and runs: where to find each, how to
//! read its version, and how to ask whether it's signed in.

use std::sync::LazyLock;

use patterm_protocol::harnesses::{HarnessId, HarnessSignIn};
use regex::Regex;
use serde_json::Value;

use super::run::Output;

pub struct Provider {
    pub id: HarnessId,
    pub display_name: &'static str,
    /// Names to look for on PATH, in order.
    pub executable_candidates: &'static [&'static str],
    /// Arguments that print a version, or `None` to skip the probe.
    pub version_args: Option<&'static [&'static str]>,
    /// The official install page.
    pub install_url: &'static str,
    /// What to run in a terminal to sign in.
    pub sign_in_command: &'static str,
    pub sign_in: Option<SignInCheck>,
}

/// Asks the CLI itself whether it's signed in. `parse` keeps only that
/// answer: several CLIs also print the account's email and organisation.
pub struct SignInCheck {
    pub args: &'static [&'static str],
    pub parse: fn(&Output) -> HarnessSignIn,
    /// The CLI also works without saved credentials, such as with an API key
    /// in the environment or bundled models, so signed out is only a hint.
    pub optional: bool,
}

pub const PROVIDERS: [Provider; 4] = [
    Provider {
        id: HarnessId::Claude,
        display_name: "Claude Code",
        executable_candidates: &["claude"],
        version_args: Some(&["--version"]),
        install_url: "https://code.claude.com/docs/en/setup",
        sign_in_command: "claude",
        // Prints JSON with loggedIn, and exits 1 when signed out.
        sign_in: Some(SignInCheck {
            args: &["auth", "status", "--json"],
            parse: claude_signed_in,
            optional: false,
        }),
    },
    Provider {
        id: HarnessId::Codex,
        display_name: "Codex",
        executable_candidates: &["codex"],
        version_args: Some(&["--version"]),
        install_url: "https://developers.openai.com/codex/cli",
        sign_in_command: "codex",
        // "Logged in using …" and exit 0, or "Not logged in" and exit 1.
        sign_in: Some(SignInCheck {
            args: &["login", "status"],
            parse: codex_signed_in,
            optional: false,
        }),
    },
    Provider {
        id: HarnessId::OpenCode,
        display_name: "OpenCode",
        executable_candidates: &["opencode"],
        version_args: Some(&["--version"]),
        install_url: "https://opencode.ai/docs",
        sign_in_command: "opencode auth login",
        // Lists saved credentials; an empty list still leaves environment
        // keys and OpenCode's own models.
        sign_in: Some(SignInCheck {
            args: &["auth", "list", "--format", "json"],
            parse: opencode_signed_in,
            optional: true,
        }),
    },
    Provider {
        id: HarnessId::Agy,
        display_name: "Antigravity",
        executable_candidates: &["agy"],
        version_args: Some(&["--version"]),
        install_url: "https://antigravity.google/download",
        sign_in_command: "agy",
        // agy has no status command. Listing models needs a sign-in and says
        // so; any other failure, such as being offline, is unknown.
        sign_in: Some(SignInCheck {
            args: &["models"],
            parse: agy_signed_in,
            optional: false,
        }),
    },
];

pub fn provider(id: HarnessId) -> &'static Provider {
    // Every harness has a provider, in `HarnessId::ALL`'s order.
    &PROVIDERS[HarnessId::ALL
        .iter()
        .position(|candidate| *candidate == id)
        .unwrap_or_default()]
}

static SEMVER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bv?(\d+\.\d+\.\d+(?:[-+.][0-9A-Za-z.-]+)?)\b")
        .expect("the version pattern is valid")
});

/// The first semver-looking token, as in "1.2.3 (Claude Code)" or
/// "codex 0.4.1".
pub fn first_semver(output: &str) -> Option<String> {
    SEMVER
        .captures(output)
        .and_then(|captures| captures.get(1))
        .map(|version| version.as_str().to_owned())
}

fn claude_signed_in(output: &Output) -> HarnessSignIn {
    match serde_json::from_slice::<Value>(&output.stdout)
        .ok()
        .as_ref()
        .and_then(|value| value.get("loggedIn"))
    {
        Some(Value::Bool(true)) => HarnessSignIn::SignedIn,
        Some(Value::Bool(false)) => HarnessSignIn::SignedOut,
        _ => HarnessSignIn::Unknown,
    }
}

fn codex_signed_in(output: &Output) -> HarnessSignIn {
    let text = output.combined().to_lowercase();
    if text.contains("not logged in") {
        HarnessSignIn::SignedOut
    } else if output.code == Some(0) && text.contains("logged in") {
        HarnessSignIn::SignedIn
    } else {
        HarnessSignIn::Unknown
    }
}

fn opencode_signed_in(output: &Output) -> HarnessSignIn {
    if output.code != Some(0) {
        return HarnessSignIn::Unknown;
    }
    match serde_json::from_slice::<Value>(&output.stdout) {
        Ok(Value::Array(saved)) if saved.is_empty() => HarnessSignIn::SignedOut,
        Ok(Value::Array(_)) => HarnessSignIn::SignedIn,
        _ => HarnessSignIn::Unknown,
    }
}

fn agy_signed_in(output: &Output) -> HarnessSignIn {
    if output.code == Some(0) {
        HarnessSignIn::SignedIn
    } else if output.combined().to_lowercase().contains("sign in") {
        HarnessSignIn::SignedOut
    } else {
        HarnessSignIn::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            code: Some(code),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
            overflowed: false,
        }
    }

    #[test]
    fn versions_are_the_first_semver() {
        assert_eq!(
            first_semver("2.1.329 (Claude Code)").as_deref(),
            Some("2.1.329")
        );
        assert_eq!(
            first_semver("codex-cli v0.169.0-alpha.2\n").as_deref(),
            Some("0.169.0-alpha.2")
        );
        assert_eq!(first_semver("no version here"), None);
    }

    #[test]
    fn sign_in_answers_keep_only_the_state() {
        let claude = provider(HarnessId::Claude).sign_in.as_ref().expect("check");
        assert_eq!(
            (claude.parse)(&output(0, r#"{"loggedIn":true,"email":"x"}"#, "")),
            HarnessSignIn::SignedIn
        );
        assert_eq!(
            (claude.parse)(&output(1, r#"{"loggedIn":false}"#, "")),
            HarnessSignIn::SignedOut
        );
        assert_eq!(
            (claude.parse)(&output(1, "oops", "")),
            HarnessSignIn::Unknown
        );

        let codex = provider(HarnessId::Codex).sign_in.as_ref().expect("check");
        assert_eq!(
            (codex.parse)(&output(0, "Logged in using ChatGPT", "")),
            HarnessSignIn::SignedIn
        );
        assert_eq!(
            (codex.parse)(&output(1, "", "Not logged in")),
            HarnessSignIn::SignedOut
        );

        let opencode = provider(HarnessId::OpenCode)
            .sign_in
            .as_ref()
            .expect("check");
        assert!(opencode.optional);
        assert_eq!(
            (opencode.parse)(&output(0, "[]", "")),
            HarnessSignIn::SignedOut
        );
        assert_eq!(
            (opencode.parse)(&output(0, r#"[{"id":"a"}]"#, "")),
            HarnessSignIn::SignedIn
        );

        let agy = provider(HarnessId::Agy).sign_in.as_ref().expect("check");
        assert_eq!(
            (agy.parse)(&output(1, "", "Please sign in first")),
            HarnessSignIn::SignedOut
        );
        assert_eq!(
            (agy.parse)(&output(1, "", "offline")),
            HarnessSignIn::Unknown
        );
    }
}

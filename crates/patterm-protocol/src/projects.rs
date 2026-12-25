use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

/// A project the owner works in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    /// The project's folder on the server.
    pub path: String,
    /// An image data URL, or none for the default mark.
    pub logo: Option<String>,
    pub kind: ProjectKind,
    /// Snoozed until this time, holding its notifications.
    pub snoozed_until: Option<String>,
    /// The paired host the project is on; absent for this host's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProjectKind {
    /// A folder the owner added, usually a repository.
    Workspace,
    /// For agents that belong to no repository, in Patterm's data directory.
    Personal,
    /// Built-in assistant bot project.
    Assistant,
    /// Hidden project owning custom bots.
    Bots,
}

/// Adds a folder as a project. Adding one that is already a project returns it.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewProject {
    /// Absolute, or starting with `~/`.
    pub path: String,
    /// The folder's name when empty.
    #[serde(default)]
    pub name: String,
    /// Creates the folder first when it's missing. Its parent must exist.
    #[serde(default)]
    pub create_directory: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedProject {
    pub project: Project,
    /// The folder was already a project.
    pub existed: bool,
    pub created_directory: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProjectRename {
    pub name: ProjectName,
}

/// A project's name, trimmed: 1 to 200 characters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ProjectName(String);

impl ProjectName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for ProjectName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?.trim().to_owned();
        if name.is_empty() {
            return Err(D::Error::custom("Name the project"));
        }
        // The TypeScript server counted UTF-16 code units.
        if name.encode_utf16().count() > 200 {
            return Err(D::Error::custom(
                "a project name has at most 200 characters",
            ));
        }
        Ok(Self(name))
    }
}

/// Sets a project's logo, or removes it with `null`.
#[derive(Clone, Debug, Deserialize)]
pub struct ProjectLogo {
    /// A PNG, JPEG or WebP data URL of at most 64 KiB. It must be in the body,
    /// so one that misspells it can't remove the logo: serde reads a missing
    /// `Option` as `None` unless the field has its own deserialiser.
    #[serde(deserialize_with = "required")]
    pub logo: Option<String>,
}

fn required<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Option::deserialize(deserializer)
}

/// Image files in a project that look like its logo, best first.
#[derive(Clone, Debug, Serialize)]
pub struct LogoCandidates {
    pub candidates: Vec<LogoCandidate>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogoCandidate {
    /// Relative to the project's folder.
    pub path: String,
    pub data_url: String,
}

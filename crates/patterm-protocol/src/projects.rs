use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

/// A project the owner works in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "projects.ts")]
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
    #[ts(optional)]
    pub host: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "projects.ts")]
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
#[derive(Clone, Debug, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "projects.ts")]
pub struct NewProject {
    /// Absolute, or starting with `~/`.
    pub path: String,
    /// The folder's name when empty.
    #[serde(default)]
    #[ts(as = "Option<String>", optional)]
    pub name: String,
    /// Creates the folder first when it's missing. Its parent must exist.
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub create_directory: bool,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "projects.ts")]
pub struct CreatedProject {
    pub project: Project,
    /// The folder was already a project.
    pub existed: bool,
    pub created_directory: bool,
}

#[derive(Clone, Debug, Deserialize, TS)]
#[ts(export_to = "projects.ts")]
pub struct ProjectRename {
    #[ts(type = "string")]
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
#[derive(Clone, Debug, TS)]
#[ts(export_to = "projects.ts")]
pub struct ProjectLogo {
    /// A PNG, JPEG or WebP data URL of at most 64 KiB.
    pub logo: Option<String>,
}

/// `logo` must be in the body, so one that misspells it can't remove the
/// logo. Serde reads a missing `Option` as `None` unless the field has its
/// own deserialiser, which ts-rs can't read, so a private shape carries it.
impl<'de> Deserialize<'de> for ProjectLogo {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Body {
            #[serde(deserialize_with = "present")]
            logo: Option<String>,
        }
        fn present<'de, D: serde::Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<String>, D::Error> {
            Option::deserialize(deserializer)
        }
        let Body { logo } = Body::deserialize(deserializer)?;
        Ok(Self { logo })
    }
}

/// Image files in a project that look like its logo, best first.
#[derive(Clone, Debug, Serialize, TS)]
#[ts(export_to = "projects.ts")]
pub struct LogoCandidates {
    pub candidates: Vec<LogoCandidate>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "projects.ts")]
pub struct LogoCandidate {
    /// Relative to the project's folder.
    pub path: String,
    pub data_url: String,
}

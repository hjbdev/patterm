//! HTML figures: pages agents show in their replies, the saved templates
//! they can fill, and whether agents may render them at all.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// `GET` and `PUT /api/settings/figures`: whether agents may show pages in
/// their replies with `html_render`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "figures.ts")]
pub struct FigureSettings {
    pub enabled: bool,
}

/// A page as its `html_render` call sent it: the agent's own HTML, or a
/// saved template and the data it draws.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export_to = "figures.ts")]
pub enum FigurePage {
    Html {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        id: Option<String>,
        title: String,
        html: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        height: Option<i64>,
    },
    Template {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        id: Option<String>,
        title: String,
        template: String,
        #[ts(type = "unknown")]
        data: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        height: Option<i64>,
    },
}

/// The template version a figure drew.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "figures.ts")]
pub struct FigureTemplateRef {
    pub name: String,
    pub version: u32,
}

/// `GET /api/figures/{sha256}`: a validated page Patterm stored when an
/// agent rendered it, with the stored copies of its local images and
/// videos by the path the page names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "figures.ts")]
pub struct StoredFigure {
    pub page: FigurePage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub template: Option<FigureTemplateRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub images: Option<HashMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub videos: Option<HashMap<String, String>>,
}

/// `GET /api/figure-templates/page?name=&version=`.
#[derive(Clone, Debug, Deserialize, TS)]
#[ts(export_to = "figures.ts")]
pub struct TemplatePageQuery {
    pub name: String,
    pub version: u32,
}

/// The page of one saved template version, which only Patterm's renderer
/// reads.
#[derive(Clone, Debug, Serialize, TS)]
#[ts(export_to = "figures.ts")]
pub struct TemplatePage {
    pub html: String,
    pub sha256: String,
}

/// Who published a template version, as Patterm recorded the caller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "figures.ts")]
pub struct TemplatePublisher {
    pub role: String,
    pub name: Option<String>,
}

/// One published template version, without its page, schema or example.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "figures.ts")]
pub struct TemplateVersion {
    pub name: String,
    pub version: u32,
    pub description: String,
    pub sha256: String,
    pub published_by: TemplatePublisher,
    pub published_at: String,
}

/// `GET /api/settings/figure-templates`: every version, newest first within
/// each name.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "figures.ts")]
pub struct TemplateHistory {
    pub versions: Vec<TemplateVersion>,
}

/// A native Rune (`@rune/ui` PsychoScript) figure page: the agent's own
/// module source, or a saved native template and the data it draws. Rune
/// executes only this script format, never agent-authored HTML.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum NativeFigurePage {
    Script {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        title: String,
        script: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<i64>,
    },
    Template {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        title: String,
        template: String,
        data: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<i64>,
    },
}

/// `GET /api/native-figures/{sha256}`: a native figure stored when an agent
/// rendered it, with the saved template version it drew, if any.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredNativeFigure {
    pub page: NativeFigurePage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<FigureTemplateRef>,
}

/// `GET /api/native-figure-templates/page?name=&version=`: the PsychoScript
/// module of one saved native template version.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeTemplatePage {
    pub script: String,
    pub sha256: String,
}

/// `GET /api/native-figure-templates/example?name=&version=`: one saved native
/// template version's example data with the page that draws it, for the
/// read-only Settings preview.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NativeTemplateExample {
    pub name: String,
    pub version: u32,
    pub script: String,
    pub sha256: String,
    pub data: Value,
}

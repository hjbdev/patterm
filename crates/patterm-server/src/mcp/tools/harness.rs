//! Installed harnesses, their presets and models: `harness_list`,
//! `harness_presets` and `harness_models` for agents, and the owner's
//! hidden tools that scan, edit presets and refresh models, and the Get
//! started checklist's `onboarding_status` and `onboarding_update`.
//! `harness_launch` and `opencode_service_restart` join with the session
//! service.

use patterm_protocol::auto_summaries::AutoSummarySettingsPatch;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::{
    Discovery, HarnessList, HarnessModelCatalog, HarnessPresetSettings, OpenCodeServiceRestarted,
    TranscriptImage,
};
use patterm_protocol::settings::IdleCompactionSettings;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::config::ServerConfig;
use crate::harnesses::models::{self, ModelCatalog};
use crate::harnesses::presets::{self, CreatePreset, Description, RemovePreset, UpdatePreset};
use crate::mcp::{Call, Registry, refused};
use crate::transcript_images;

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "harness_list",
            "harness",
            "List discovered agent-harness installations (claude, codex, opencode, agy) with status and version.",
        )
        .reads()
        .handle(async |_call: Call, _args: NoArgs| {
            Ok(HarnessList {
                harnesses: crate::harnesses::list().await?,
            })
        });

    registry
        .tool(
            "harness_discover",
            "harness",
            "Re-scan PATH for installed harness CLIs and refresh the harness_installations table.",
        )
        .hidden()
        // Discovery says when it changed the workbench.
        .changes(&[])
        .handle(
            async |_call: Call, _args: NoArgs| -> laravel::Result<Discovery> {
                let environment = crate::shell_environment::resolved().await;
                crate::harnesses::discover(&environment).await
            },
        );

    registry
        .tool(
            "onboarding_status",
            "settings",
            "Read the Get started checklist. refresh re-scans for agent CLIs first.",
        )
        .hidden()
        // A refresh's discovery says when it changed the workbench.
        .changes(&[])
        .handle(async |_call: Call, args: OnboardingStatusInput| {
            crate::onboarding::status(args.refresh.unwrap_or(false)).await
        });

    registry
        .tool(
            "onboarding_update",
            "settings",
            "Hide or restore the Get started checklist.",
        )
        .hidden()
        // Saving says what it made stale itself.
        .changes(&[])
        .handle(async |_call: Call, args: OnboardingUpdateInput| {
            crate::onboarding::update(args.dismissed).await
        });

    registry
        .tool(
            "harness_presets",
            "harness",
            "List configured model presets per harness (name, model, reasoning, Codex service tier, which one is the default). Use a preset name with spawn_agent.",
        )
        .reads()
        .handle(async |_call: Call, _args: NoArgs| -> laravel::Result<Description> {
            Ok(presets::describe(presets::read().await?))
        });

    registry
        .tool(
            "settings_harness_presets_get",
            "settings",
            "Read configured harness model presets for this host, including profile faces.",
        )
        .hidden()
        .reads()
        .handle(async |_call: Call, _args: NoArgs| presets::read().await);

    // The preset changes say what they made stale themselves.
    registry
        .tool(
            "settings_harness_presets_update",
            "settings",
            "Replace configured harness model presets for this host.",
        )
        .hidden()
        .changes(&[])
        .handle(async |_call: Call, args: Document| {
            let settings: HarnessPresetSettings = serde_json::from_value(Value::Object(args.0))
                .map_err(|error| {
                    refused(format!(
                        "invalid arguments for settings_harness_presets_update: {error}"
                    ))
                })?;
            presets::replace(settings).await
        });

    registry
        .tool(
            "settings_idle_compaction_get",
            "settings",
            "Read idle compaction settings and each harness's idle time in minutes.",
        )
        .hidden()
        .reads()
        .handle(async |_call: Call, _args: NoArgs| crate::agents::compaction::describe().await);

    // Saving says what it made stale itself.
    registry
        .tool(
            "settings_idle_compaction_update",
            "settings",
            "Save idle compaction settings.",
        )
        .hidden()
        .changes(&[])
        .handle(async |_call: Call, args: IdleCompactionInput| {
            crate::settings::update(IdleCompactionSettings {
                claude: args.claude,
                codex: args.codex,
                opencode: args.opencode,
            })
            .await
        });

    registry
        .tool(
            "settings_summaries_get",
            "settings",
            "Read automatic summary settings and provider status for this host.",
        )
        .hidden()
        .reads()
        .handle(async |_call: Call, _args: NoArgs| crate::auto_summaries::status().await);

    // Saving says what it made stale itself.
    registry
        .tool(
            "settings_summaries_update",
            "settings",
            "Update automatic summary settings for this host.",
        )
        .hidden()
        .changes(&[])
        .handle(async |_call: Call, args: Document| {
            let patch: AutoSummarySettingsPatch = serde_json::from_value(Value::Object(args.0))
                .map_err(|error| {
                    refused(format!(
                        "invalid arguments for settings_summaries_update: {error}"
                    ))
                })?;
            crate::auto_summaries::update(patch).await
        });

    registry
        .tool(
            "settings_summaries_test",
            "settings",
            "Test automatic summary settings on this host.",
        )
        .hidden()
        .changes(&[])
        .handle(async |_call: Call, args: Document| {
            let patch: AutoSummarySettingsPatch = serde_json::from_value(Value::Object(args.0))
                .map_err(|error| {
                    refused(format!(
                        "invalid arguments for settings_summaries_test: {error}"
                    ))
                })?;
            crate::auto_summaries::test(patch).await
        });

    registry
        .tool(
            "auto_summary_control",
            "settings",
            "Inspect, rebuild, or pause a conversation recap.",
        )
        .hidden()
        .changes(&[ChangeTopic::Workbench])
        .handle(async |_call: Call, args: AutoSummaryControl| {
            crate::auto_summaries::control(
                &args.session_id,
                args.operation.as_str(),
                &args.project_id,
            )
            .await
        });

    registry
        .tool(
            "harness_preset_create",
            "harness",
            "Create a model preset for a harness. Names are unique per harness and case-insensitive. Omit model (or pass null) to keep the harness's own configured model.",
        )
        .hidden()
        .changes(&[])
        .handle(async |_call: Call, args: CreatePreset| {
            Ok(presets::describe(presets::create(args).await?))
        });

    registry
        .tool(
            "harness_preset_update",
            "harness",
            "Update a preset by name or id. Set default=true to make it the harness default, false to clear that default.",
        )
        .hidden()
        .changes(&[])
        .handle(async |_call: Call, args: UpdatePreset| {
            Ok(presets::describe(presets::update(args).await?))
        });

    registry
        .tool(
            "harness_preset_delete",
            "harness",
            "Delete a preset by name or id. If it was the harness default, the next preset becomes the default.",
        )
        .hidden()
        .changes(&[])
        .handle(async |_call: Call, args: RemovePreset| {
            Ok(presets::describe(presets::remove(args).await?))
        });

    registry
        .tool(
            "harness_models",
            "harness",
            "List the cached model catalog per harness, including reasoning levels, Codex service tiers, and the last refresh error.",
        )
        .reads()
        .handle(async |_call: Call, _args: NoArgs| models::read().await);

    registry
        .tool(
            "harness_models_refresh",
            "harness",
            "Re-discover models from the installed harness CLIs and update the cache.",
        )
        .hidden()
        .changes(&[])
        .handle(
            async |_call: Call, _args: NoArgs| -> laravel::Result<HarnessModelCatalog> {
                laravel::resolve::<ModelCatalog>().await?.refresh().await
            },
        );

    registry
        .tool(
            "opencode_service_restart",
            "harness",
            "Restart OpenCode's shared background server with the installed CLI. Interrupts every running OpenCode turn, including sessions outside Patterm.",
        )
        .hidden()
        .changes(&[])
        .handle(
            async |_call: Call, _args: NoArgs| -> laravel::Result<OpenCodeServiceRestarted> {
                crate::agents::opencode::restart_service().await
            },
        );

    registry
        .tool(
            "integrated_image",
            "integrated",
            "Read one stored Integrated transcript image by its hash.",
        )
        .hidden()
        .reads()
        .handle(
            async |_call: Call, args: ImageArgs| -> laravel::Result<TranscriptImage> {
                let config = laravel::resolve::<ServerConfig>().await?;
                let directory = transcript_images::directory(&config.data_dir);
                transcript_images::read(&directory, &args.sha256)
                    .await
                    .ok_or_else(|| refused("This image is no longer stored"))
            },
        );
}

/// One session's recap operation. `inspect` is the dialog's first read.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AutoSummaryControl {
    #[schemars(length(min = 1, max = 200))]
    session_id: String,
    #[schemars(length(min = 1, max = 200))]
    project_id: String,
    #[serde(default)]
    operation: SummaryOperation,
}

#[derive(Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum SummaryOperation {
    #[default]
    Inspect,
    Rebuild,
    Cancel,
    Resume,
}

impl SummaryOperation {
    fn as_str(self) -> &'static str {
        match self {
            Self::Inspect => "inspect",
            Self::Rebuild => "rebuild",
            Self::Cancel => "cancel",
            Self::Resume => "resume",
        }
    }
}

/// The TypeScript schemas were `{type: "object"}`, and callers such as the
/// launch menu pass `project_id`, which these tools ignore.
#[derive(Deserialize, JsonSchema)]
struct NoArgs {}

/// A whole preset document, checked as presets are read.
#[derive(Deserialize, JsonSchema)]
struct Document(Map<String, Value>);

#[derive(Deserialize, JsonSchema)]
struct ImageArgs {
    #[schemars(regex(pattern = r"^[0-9a-f]{64}$"))]
    sha256: String,
}

/// Every harness's choice, as the TypeScript tool required.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OnboardingStatusInput {
    refresh: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OnboardingUpdateInput {
    dismissed: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdleCompactionInput {
    claude: bool,
    codex: bool,
    opencode: bool,
}

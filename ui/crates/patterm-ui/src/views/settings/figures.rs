//! Settings › Figures: the agents' figures switch and saved native templates.

use rune::{Cx, El, col, row, text};
use rune_kit::Kit;

use crate::components::forms;
use crate::ds::ty;
use crate::state::AppState;
use crate::state::routines::now_secs;
use crate::state::settings::figures::{
    FigureExamplePreview, FigureExampleStatus, FigureTemplateRow, publisher_label,
};
use crate::state::usage::ago_label;

use super::{Fit, settings_item, settings_list, settings_row, settings_section, subtle_badge};

pub(super) fn figure_sections(
    s: &AppState,
    cx: &Cx<AppState>,
    k: &Kit,
    fit: Fit,
) -> Vec<El> {
    let enabled = s.settings.figures.enabled;
    let toggle = forms::switch_only(
        enabled.unwrap_or(true),
        "Figures in replies",
        |st: &mut AppState| st.settings_toggle_figures(),
        k,
    )
    .key("settings-figures-enabled")
    .opacity(if enabled.is_none() { 0.5 } else { 1.0 });
    let agents = settings_section(
        "figures-agents",
        "Agents",
        None,
        None,
        settings_row(
            "Figures in replies",
            Some(
                "Turning this off removes figure_render, html_render and their template tools from agents. Figures already in conversations still show."
                    .into(),
            ),
            toggle,
            true,
            fit,
        ),
        fit,
    );

    let (items, empty): (Vec<El>, &str) = match &s.settings.figures.templates {
        None => (Vec::new(), "Loading templates…"),
        Some(rows) if rows.is_empty() => (Vec::new(), "No templates yet."),
        Some(rows) => (
            rows.iter()
                .map(|entry| template_item(s, cx, entry, k, fit))
                .collect(),
            "No templates yet.",
        ),
    };
    let templates = settings_section(
        "figures-templates",
        "Templates",
        Some(
            "Saved native figures agents fill with data instead of writing PsychoScript each time. Agents publish them with figure_template_publish. A version never changes once published, and every figure keeps the version it drew.",
        ),
        None,
        settings_list("figure-templates", items, empty),
        fit,
    );
    vec![agents, templates]
}

fn template_item(
    s: &AppState,
    cx: &Cx<AppState>,
    entry: &FigureTemplateRow,
    k: &Kit,
    fit: Fit,
) -> El {
    let c = crate::ds::c();
    let version = &entry.version;
    let slug = version.name.replace('/', "-");
    let key = format!("settings-figure-template-{slug}-{}", version.version);
    let title = row()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(
            text(version.name.clone())
                .key(format!(
                    "settings-figure-template-name-{}-{}-{}",
                    slug, version.version, version.sha256
                ))
                .font(ty::mono_xs())
                .color(c.primary)
                .min_w(0.0)
                .truncate(),
        )
        .child(subtle_badge(&format!("v{}", version.version), k))
        .children((entry.latest && entry.count > 1).then(|| subtle_badge("Latest", k)));
    let publisher = publisher_label(&version.published_by);
    let mut meta = format!(
        "Published by {publisher} {}",
        ago_label(&version.published_at, now_secs())
    );
    if !version.description.is_empty() {
        meta.push_str(&format!(" · {}", version.description));
    }
    let active = s
        .settings
        .figures
        .example
        .as_ref()
        .filter(|example| example.name == version.name && example.version == version.version);
    let action_label = if active.is_some() {
        "Hide example"
    } else {
        "Show example"
    };
    let action = forms::xs_secondary_button(
        action_label,
        false,
        {
            let name = version.name.clone();
            let version = version.version;
            move |st: &mut AppState| st.settings_toggle_figure_example(&name, version)
        },
        k,
    )
    .key(format!(
        "settings-figure-example-{slug}-{}",
        version.version
    ));
    let item = settings_item(
        format!("{key}:row"),
        title,
        Some(meta),
        vec![action],
        None,
        fit,
    );
    let row = if entry.latest {
        item
    } else {
        item.opacity(0.72)
    };
    let mut wrap = col().key(key).w_full().min_w(0.0).child(row);
    if let Some(example) = active {
        wrap = wrap.child(example_preview(example, cx));
    }
    wrap
}

/// Read-only native example preview for one template version: the script runs
/// with `patterm.answer` disabled and only the host-rendered example text and
/// `@rune/ui` output appear. No HTML is executed.
fn example_preview(example: &FigureExamplePreview, cx: &Cx<AppState>) -> El {
    let c = crate::ds::c();
    let slug = example.name.replace('/', "-");
    let key = format!(
        "settings-figure-example-preview-{slug}-{}",
        example.version
    );
    let mut header = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(
            text(format!("Example: {} v{}", example.name, example.version))
                .key(format!("{key}:title"))
                .font(ty::tool_row_medium())
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    if let Some(host) = &example.host {
        header = header.child(
            text(format!("from {host}"))
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );
    }
    let body = match &example.status {
        FigureExampleStatus::Loading => row()
            .key(format!("{key}:loading"))
            .w_full()
            .min_w(0.0)
            .padding(12.0)
            .radius(10.0)
            .fill(c.composer_bg)
            .border(1.0, c.border_subtle)
            .child(
                text("Loading example…")
                    .font(ty::caption())
                    .color(c.text_muted),
            ),
        FigureExampleStatus::Error(message) => col()
            .key(format!("{key}:error"))
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .padding(12.0)
            .radius(10.0)
            .fill(c.danger.alpha(0.10))
            .border(1.0, c.danger.alpha(0.40))
            .child(
                text("Could not show this example")
                    .font(ty::tool_row_medium())
                    .color(c.danger),
            )
            .child(
                text(message.clone())
                    .font(ty::caption())
                    .color(c.text_soft)
                    .wrap_anywhere()
                    .selectable(true),
            ),
        FigureExampleStatus::Ready { host, .. } => {
            if let Some(error) = host.error() {
                col()
                    .key(format!("{key}:stopped"))
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .padding(12.0)
                    .radius(10.0)
                    .fill(c.danger.alpha(0.10))
                    .border(1.0, c.danger.alpha(0.40))
                    .child(
                        text("This example stopped")
                            .font(ty::tool_row_medium())
                            .color(c.danger),
                    )
                    .child(
                        text(error)
                            .font(ty::caption())
                            .color(c.text_soft)
                            .wrap_anywhere()
                            .selectable(true),
                    )
            } else {
                col()
                    .key(format!("{key}:canvas"))
                    .w_full()
                    .min_w(0.0)
                    .child(host.view(cx))
            }
        }
    };
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .px(14.0)
        .pb(12.0)
        .child(header)
        .child(body)
        .child(
            text("Read-only preview. Answers are disabled in Settings.")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        )
}

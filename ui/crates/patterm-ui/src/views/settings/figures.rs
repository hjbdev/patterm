//! Settings › Figures: the agents' figures switch and saved native templates.

use rune::{El, row, text};
use rune_kit::Kit;

use crate::components::forms;
use crate::ds::ty;
use crate::state::AppState;
use crate::state::routines::now_secs;
use crate::state::settings::figures::{FigureTemplateRow, publisher_label};
use crate::state::usage::ago_label;

use super::{Fit, settings_item, settings_list, settings_row, settings_section, subtle_badge};

pub(super) fn figure_sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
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
                .map(|entry| template_item(entry, k, fit))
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

fn template_item(entry: &FigureTemplateRow, k: &Kit, fit: Fit) -> El {
    let c = crate::ds::c();
    let version = &entry.version;
    let title = row()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(
            text(version.name.clone())
                .key(format!(
                    "settings-figure-template-name-{}-{}-{}",
                    version.name.replace('/', "-"),
                    version.version,
                    version.sha256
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
    let item = settings_item(
        format!(
            "settings-figure-template-{}-{}",
            version.name.replace('/', "-"),
            version.version
        ),
        title,
        Some(meta),
        Vec::new(),
        None,
        fit,
    );
    if entry.latest {
        item
    } else {
        item.opacity(0.72)
    }
}

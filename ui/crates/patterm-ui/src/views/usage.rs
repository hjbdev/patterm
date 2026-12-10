//! Usage & quotas (`UsagePage.vue`): summary strip, `QuotaCard`s, the daily usage chart
//! (`UsageDailyChart.vue`) drawn with Rune layout primitives, and a model / project
//! breakdown table — all on Penpot Dark Zinc card surfaces.

use patterm_protocol::usage::{UsageLimit, UsageSummary, UsageTokens};
use rune::{Color, El, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::Kit;

use crate::components::{self, forms};
use crate::ds::{self, icons, r, ty};
use crate::state::routines::harness_label;
use crate::state::usage::{
    QuotaGroup, UsageBreakdown, UsageMetric, UsagePeriod, compact_tokens, daily_totals, day_label,
    format_metric, format_usd, nice_ticks, processed_tokens, quota_groups, until_label,
};
use crate::state::{AppState, ConnState};

const CONTENT_MAX_W: f32 = 860.0;
const PLOT_H: f32 = 148.0;
const AXIS_W: f32 = 44.0;

pub fn view(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = ds::c();
    let mut content = col()
        .key("usage-content")
        .w_full()
        .min_w(0.0)
        .gap(if mobile { 16.0 } else { 20.0 })
        .px(if mobile { 6.0 } else { 16.0 })
        .pt(14.0)
        .pb(32.0);
    if let Some(err) = &s.usage.error {
        content = content.child(
            row()
                .w_full()
                .px(12.0)
                .py(8.0)
                .radius(r::LG)
                .fill(c.danger.alpha(0.10))
                .border(1.0, c.danger.alpha(0.30))
                .child(
                    text(err.clone())
                        .font(ty::caption())
                        .color(c.danger)
                        .min_w(0.0)
                        .wrap(),
                ),
        );
    }
    match &s.usage.summary {
        None => {
            content = content.child(components::empty_state(
                "usage-loading",
                if s.conn == ConnState::Live {
                    "Loading usage…"
                } else {
                    "No usage yet"
                },
                Some("Token usage and quota windows appear once the server reports them.".into()),
                false,
            ));
        }
        Some(summary) => {
            content = content
                .child(summary_strip(s, summary, mobile))
                .child(quota_section(s, summary, mobile))
                .child(chart_card(s, summary, k, mobile))
                .child(breakdown_card(s, summary, k, mobile));
        }
    }

    col()
        .key("usage-page")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .child(header(s, k, mobile))
        .child(
            col()
                .key("usage-scroll")
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .child(content.max_w(CONTENT_MAX_W)),
                ),
        )
}

fn header(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = ds::c();
    let labels: Vec<&str> = UsagePeriod::ALL.iter().map(|p| p.label()).collect();
    let period = forms::segmented(
        &labels,
        None,
        UsagePeriod::ALL.iter().position(|p| *p == s.usage.period),
        "Period",
        |st: &mut AppState, i, _| {
            if let Some(p) = UsagePeriod::ALL.get(i) {
                st.set_usage_period(*p);
            }
        },
        k,
    )
    .key("usage-period");
    let refresh = components::icon_button(
        "usage-refresh",
        &icons::REFRESH,
        "Refresh usage",
        32.0,
        |st: &mut AppState| st.refresh_usage(),
    );
    let title = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text("Usage")
                .font(ty::sidebar_title())
                .color(c.primary)
                .single_line(),
        )
        .child(
            text("Tokens from agent conversations and auto-summaries, plus remaining quota.")
                .font(ty::caption())
                .color(c.text_muted)
                .min_w(0.0)
                .truncate(),
        );
    let mut bar = row()
        .w_full()
        .min_w(0.0)
        .gap(if mobile { 6.0 } else { 10.0 })
        .center_y();
    if mobile {
        bar = bar.child(super::mobile_back_btn());
    }
    col()
        .key("usage-header")
        .w_full()
        .min_w(0.0)
        .px(if mobile { 8.0 } else { 16.0 })
        .py(10.0)
        .fill(c.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .child(bar.child(title).child(period).child(refresh))
}

/// Penpot card: `#151515`, `1px #27272A`, `r=12`.
fn card(key: &str) -> El {
    let c = ds::c();
    col()
        .key(key.to_owned())
        .w_full()
        .min_w(0.0)
        .radius(r::XL)
        .continuous_corners()
        .fill(c.surface)
        .border(1.0, c.border)
}

fn section_heading(label: &str, detail: Option<String>) -> El {
    let c = ds::c();
    row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(
            text(label.to_owned())
                .font(ty::compact_125())
                .color(c.text_muted)
                .single_line(),
        )
        .child(spacer())
        .children(detail.map(|d| {
            text(d)
                .font(ty::caption())
                .color(c.text_faint)
                .min_w(0.0)
                .truncate()
        }))
}

// ---------------------------------------------------------------------------
// Summary strip
// ---------------------------------------------------------------------------

fn stat(key: &str, label: &str, value: String, sub: String) -> El {
    let c = ds::c();
    col()
        .key(key.to_owned())
        .grow(1.0)
        .min_w(0.0)
        .padding(14.0)
        .gap(3.0)
        .child(
            text(label.to_owned())
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        )
        .child(
            text(value)
                .font(ty::dialog_title())
                .color(c.primary)
                .font_features([(*b"tnum", 1)])
                .single_line(),
        )
        .child(
            text(sub)
                .font(ty::caption())
                .color(c.text_faint)
                .min_w(0.0)
                .truncate(),
        )
}

fn summary_strip(s: &AppState, summary: &UsageSummary, mobile: bool) -> El {
    let c = ds::c();
    let t = &summary.totals;
    let (sessions, runs) = s.active_work_counts();
    let stats = [
        stat(
            "usage-stat-tokens",
            "Total tokens",
            compact_tokens(processed_tokens(t)),
            format!("{} cache reads", compact_tokens(t.cache_read_tokens)),
        ),
        stat(
            "usage-stat-cost",
            "Total cost",
            format_usd(t.cost_usd),
            "At API list prices".into(),
        ),
        stat(
            "usage-stat-responses",
            "Responses",
            compact_tokens(t.responses),
            format!("Over {} days", summary.days),
        ),
        stat(
            "usage-stat-active",
            "Active sessions",
            sessions.to_string(),
            format!("{runs} routine {} running", if runs == 1 { "run" } else { "runs" }),
        ),
    ];
    let vdiv = || el().w(1.0).h_full().fill(c.border_shell);
    let [a, b, cc, d] = stats;
    let strip = card("usage-summary");
    if mobile {
        strip
            .child(row().w_full().min_w(0.0).child(a).child(vdiv()).child(b))
            .child(el().w_full().h(1.0).fill(c.border_shell))
            .child(row().w_full().min_w(0.0).child(cc).child(vdiv()).child(d))
    } else {
        strip.child(
            row()
                .w_full()
                .min_w(0.0)
                .child(a)
                .child(vdiv())
                .child(b)
                .child(vdiv())
                .child(cc)
                .child(vdiv())
                .child(d),
        )
    }
}

// ---------------------------------------------------------------------------
// Quota cards (`QuotaCard.vue`)
// ---------------------------------------------------------------------------

fn quota_section(s: &AppState, summary: &UsageSummary, mobile: bool) -> El {
    let c = ds::c();
    let groups = quota_groups(summary);
    let mut section = col()
        .key("usage-quotas")
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(section_heading("Remaining quota", None));
    if groups.is_empty() {
        section = section.child(
            text(
                "No quota windows seen yet. Claude reports them during Integrated sessions; \
                 Codex records them in its transcripts.",
            )
            .font(ty::caption())
            .color(c.text_muted)
            .wrap(),
        );
    }
    section.children(groups.iter().map(|g| quota_card(s, g, mobile)))
}

fn quota_tone(used: f64) -> (Color, Color) {
    let c = ds::c();
    if used >= 90.0 {
        (c.danger, c.danger)
    } else if used >= 75.0 {
        (c.warning, c.warning)
    } else {
        (c.primary, c.primary.alpha(0.5))
    }
}

fn quota_card(s: &AppState, g: &QuotaGroup<'_>, mobile: bool) -> El {
    let c = ds::c();
    let now = s.usage.now();
    let plan = g.plan.and_then(|p| {
        p.monthly_price.map(|price| {
            let symbol = match p.currency.as_str() {
                "GBP" => "£",
                "EUR" => "€",
                "USD" => "$",
                _ => "",
            };
            if symbol.is_empty() {
                format!("{price:.0} {} a month", p.currency)
            } else {
                format!("{symbol}{price:.0} a month")
            }
        })
    });
    let tiles = g.windows.iter().map(|l| quota_tile(l, now));
    let grid = if mobile {
        col().w_full().min_w(0.0).gap(8.0).children(tiles)
    } else {
        row().w_full().min_w(0.0).gap(8.0).children(tiles)
    };
    card(&format!("quota-card-{}", g.harness))
        .padding(16.0)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(icon(icons::harness_icon(g.harness), 14.0).color(c.text_muted))
                .child(
                    text(harness_label(g.harness))
                        .font(ty::ui_control())
                        .color(c.primary)
                        .single_line(),
                )
                .child(spacer())
                .children(plan.map(|p| {
                    text(p)
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line()
                })),
        )
        .child(grid)
}

fn quota_tile(l: &UsageLimit, now: i64) -> El {
    let c = ds::c();
    let used = l.used_percent.clamp(0.0, 100.0);
    let (text_tone, bar_tone) = quota_tone(used);
    let reset = (!l.expired)
        .then(|| l.resets_at.as_deref().and_then(|r| until_label(r, now)))
        .flatten();
    let pace = if let Some(ex) = l.exhausts_at.as_deref().and_then(|e| until_label(e, now)) {
        (format!("Runs out in {ex} at this pace"), c.warning)
    } else if let Some(p) = l.projected_percent {
        (
            format!("On pace for {}% used at reset", p.round() as i64),
            c.text_faint,
        )
    } else {
        ("Steady".into(), c.text_faint)
    };
    let bar = row()
        .w_full()
        .h(4.0)
        .radius(r::FULL)
        .clip_soft(0.0)
        .fill(c.chip_bg)
        .child(
            el().w_frac((used / 100.0) as f32)
                .h_full()
                .radius(r::FULL)
                .fill(bar_tone),
        );
    col()
        .key(format!("quota-{}-{}", l.harness, l.label))
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .radius(r::LG)
        .continuous_corners()
        .border(1.0, c.border_shell)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(l.label.clone())
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                )
                .child(spacer())
                .children(reset.map(|r| {
                    text(format!("Resets in {r}"))
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line()
                })),
        )
        .child(if l.expired {
            row().child(
                text("Reset")
                    .font(ty::dialog_title())
                    .color(c.text_muted)
                    .single_line(),
            )
        } else {
            row()
                .gap(6.0)
                .items_end()
                .child(
                    text(format!("{}%", used.round() as i64))
                        .font(ty::dialog_title())
                        .color(text_tone)
                        .font_features([(*b"tnum", 1)])
                        .single_line(),
                )
                .child(
                    text("used")
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                )
        })
        .child(bar)
        .child(
            text(pace.0)
                .font(ty::caption())
                .color(pace.1)
                .min_w(0.0)
                .truncate(),
        )
}

// ---------------------------------------------------------------------------
// Daily chart (`UsageDailyChart.vue`)
// ---------------------------------------------------------------------------

fn chart_card(s: &AppState, summary: &UsageSummary, k: &Kit, mobile: bool) -> El {
    let c = ds::c();
    let metric = s.usage.metric;
    let totals = daily_totals(summary, metric);
    let max = totals.iter().map(|(_, v)| *v).fold(0.0, f64::max).max(1e-6);
    let ticks = nice_ticks(max);
    let scale = ticks[2];
    let hovered = s.usage.hovered_day.filter(|i| *i < totals.len());

    let metric_ctrl = forms::segmented(
        &["Tokens", "Cost"],
        None,
        Some(match metric {
            UsageMetric::Tokens => 0,
            UsageMetric::Cost => 1,
        }),
        "Chart measure",
        |st: &mut AppState, i, _| {
            st.usage.metric = if i == 0 {
                UsageMetric::Tokens
            } else {
                UsageMetric::Cost
            };
        },
        k,
    )
    .key("usage-metric");

    let readout = match hovered.and_then(|i| totals.get(i)) {
        Some((day, v)) => format!("{} · {}", day_label(day, true), format_metric(*v, metric)),
        None => format!(
            "{} over {} days",
            format_metric(totals.iter().map(|(_, v)| v).sum(), metric),
            totals.len()
        ),
    };

    let n = totals.len().max(1);
    let gap = if n > 45 { 1.0 } else if n > 14 { 2.0 } else { 6.0 };
    let bars = totals.iter().enumerate().map(|(i, (day, v))| {
        let h = ((v / scale) as f32 * PLOT_H).clamp(if *v > 0.0 { 2.0 } else { 0.0 }, PLOT_H);
        let is_hovered = hovered == Some(i);
        let fill = match hovered {
            Some(_) if is_hovered => c.primary,
            Some(_) => c.text_muted.alpha(0.35),
            None if i + 1 == n => c.primary.alpha(0.75),
            None => c.text_muted.alpha(0.55),
        };
        col()
            .key(format!("usage-bar-{i}"))
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .help(format!("{} · {}", day_label(day, true), format_metric(*v, metric)))
            .on_hover_change(move |st: &mut AppState, inside, _| {
                if inside {
                    st.usage.hovered_day = Some(i);
                } else if st.usage.hovered_day == Some(i) {
                    st.usage.hovered_day = None;
                }
            })
            .child(spacer())
            .child(
                el().w_full()
                    .max_w(28.0)
                    .h(h)
                    .corners([2.0, 2.0, 0.0, 0.0])
                    .fill(fill),
            )
            .items_center()
    });

    // Gridlines at the three ticks, pinned behind the bars.
    let mut plot = row()
        .key("usage-plot")
        .grow(1.0)
        .min_w(0.0)
        .h(PLOT_H)
        .gap(gap)
        .child(
            el().pin(Some(0.0), None, Some(0.0), Some(0.0))
                .h(1.0)
                .fill(c.border_shell),
        );
    for t in ticks {
        let y = PLOT_H - (t / scale) as f32 * PLOT_H;
        plot = plot.child(
            el().pin(Some(0.0), Some(y), Some(0.0), None)
                .h(1.0)
                .fill(c.border_shell),
        );
    }
    let plot = plot.children(bars);

    let axis = col()
        .w(AXIS_W)
        .h(PLOT_H)
        .child(
            el().pin(None, Some(-7.0), Some(8.0), None).child(
                text(format_metric(ticks[2], metric))
                    .font(ty::micro())
                    .color(c.text_faint)
                    .single_line(),
            ),
        )
        .children([ticks[1], ticks[0]].into_iter().map(|t| {
            let y = PLOT_H - (t / scale) as f32 * PLOT_H;
            el().pin(None, Some(y - 7.0), Some(8.0), None).child(
                text(format_metric(t, metric))
                    .font(ty::micro())
                    .color(c.text_faint)
                    .single_line(),
            )
        }));

    let day_text = |i: usize| {
        text(day_label(&totals[i].0, false))
            .font(ty::micro())
            .color(c.text_faint)
            .single_line()
    };
    let x_labels = if n <= 7 {
        row().w_full().min_w(0.0).gap(gap).children((0..totals.len()).map(|i| {
            row().grow(1.0).min_w(0.0).center().child(day_text(i))
        }))
    } else {
        row()
            .w_full()
            .min_w(0.0)
            .child(day_text(0))
            .child(spacer())
            .child(day_text(n / 2))
            .child(spacer())
            .child(day_text(n - 1))
    };

    card("usage-chart")
        .padding(if mobile { 12.0 } else { 16.0 })
        .gap(12.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Daily usage")
                                .font(ty::ui_control())
                                .color(c.primary)
                                .single_line(),
                        )
                        .child(
                            text(match metric {
                                UsageMetric::Tokens => "Per day, excluding cache reads",
                                UsageMetric::Cost => "Per day, at API prices",
                            })
                            .font(ty::caption())
                            .color(c.text_muted)
                            .min_w(0.0)
                            .truncate(),
                        ),
                )
                .child(metric_ctrl),
        )
        .child(
            text(readout)
                .key("usage-readout")
                .font(ty::tool_row_medium())
                .color(if hovered.is_some() { c.primary } else { c.text_soft })
                .single_line(),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .child(axis)
                .child(plot),
        )
        .child(row().w_full().min_w(0.0).pl(AXIS_W).child(x_labels))
}

// ---------------------------------------------------------------------------
// Breakdown table
// ---------------------------------------------------------------------------

fn num_cell(value: String, width: f32, color: Color) -> El {
    row()
        .w(width)
        .justify_end()
        .child(text(value).font(ty::mono_xs()).color(color).single_line())
}

fn breakdown_card(s: &AppState, summary: &UsageSummary, k: &Kit, mobile: bool) -> El {
    let c = ds::c();
    let tabs = forms::segmented_tabs(
        &["By model", "By project"],
        Some(match s.usage.breakdown {
            UsageBreakdown::Models => 0,
            UsageBreakdown::Projects => 1,
        }),
        "Breakdown",
        |st: &mut AppState, i, _| {
            st.usage.breakdown = if i == 0 {
                UsageBreakdown::Models
            } else {
                UsageBreakdown::Projects
            };
        },
        k,
    )
    .key("usage-breakdown-tabs");

    let rows: Vec<(String, Option<String>, &UsageTokens)> = match s.usage.breakdown {
        UsageBreakdown::Models => summary
            .models
            .iter()
            .map(|m| {
                (
                    m.model.clone().unwrap_or_else(|| "Unknown model".into()),
                    Some(harness_label(&m.provider).to_owned()),
                    &m.tokens,
                )
            })
            .collect(),
        UsageBreakdown::Projects => summary
            .projects
            .iter()
            .map(|p| {
                (
                    p.name
                        .clone()
                        .unwrap_or_else(|| "Outside Patterm projects".into()),
                    None,
                    &p.tokens,
                )
            })
            .collect(),
    };

    let w = if mobile { 64.0 } else { 76.0 };
    let head = |label: &str| num_cell(label.to_owned(), w, c.text_muted);
    let header = if mobile {
        row()
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(8.0)
            .gap(8.0)
            .child(
                text("Name")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(spacer())
            .child(head("Tokens"))
            .child(head("Cost"))
    } else {
        row()
            .w_full()
            .min_w(0.0)
            .px(16.0)
            .py(8.0)
            .gap(8.0)
            .child(
                text("Name")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(spacer())
            .child(head("Input"))
            .child(head("Output"))
            .child(head("Cache"))
            .child(head("Cost"))
    };

    let body_rows = rows.into_iter().enumerate().map(|(i, (name, sub, t))| {
        let cost = if t.cost_usd > 0.0 || t.unpriced_tokens == 0 {
            format_usd(t.cost_usd)
        } else {
            "—".into()
        };
        let name_col = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(1.0)
            .child(
                text(name)
                    .font(ty::tool_row())
                    .color(c.primary)
                    .min_w(0.0)
                    .truncate(),
            )
            .children(match (mobile, sub) {
                (true, sub) => Some(
                    text(format!(
                        "{}in {} · out {}",
                        sub.map(|s| format!("{s} · ")).unwrap_or_default(),
                        compact_tokens(t.input_tokens),
                        compact_tokens(t.output_tokens),
                    ))
                    .font(ty::caption())
                    .color(c.text_muted)
                    .min_w(0.0)
                    .truncate(),
                ),
                (false, Some(sub)) => Some(
                    text(sub)
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                ),
                (false, None) => None,
            });
        let mut r = row()
            .key(format!("usage-row-{i}"))
            .w_full()
            .min_w(0.0)
            .px(if mobile { 12.0 } else { 16.0 })
            .py(8.0)
            .gap(8.0)
            .center_y()
            .border_sides([1.0, 0.0, 0.0, 0.0], c.tool_section)
            .hover_fill(c.row_hover)
            .child(name_col);
        r = if mobile {
            r.child(num_cell(compact_tokens(processed_tokens(t)), w, c.text_soft))
                .child(num_cell(cost, w, c.text_muted))
        } else {
            r.child(num_cell(compact_tokens(t.input_tokens), w, c.text_soft))
                .child(num_cell(compact_tokens(t.output_tokens), w, c.text_soft))
                .child(num_cell(
                    compact_tokens(t.cache_write_tokens + t.cache_read_tokens),
                    w,
                    c.text_muted,
                ))
                .child(num_cell(cost, w, c.text_muted))
        };
        r
    });

    card("usage-breakdown")
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .px(if mobile { 12.0 } else { 16.0 })
                .pt(14.0)
                .pb(6.0)
                .gap(8.0)
                .center_y()
                .child(
                    text("Breakdown")
                        .font(ty::ui_control())
                        .color(c.primary)
                        .single_line(),
                )
                .child(spacer())
                .child(tabs),
        )
        .child(header)
        .children(body_rows)
        .child(el().h(6.0))
}

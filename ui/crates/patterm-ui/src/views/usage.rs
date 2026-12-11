//! Usage & quotas (`UsagePage.vue`): remaining quota (`QuotaCard.vue`), the token
//! breakdown with its range pills, the daily chart (`UsageDailyChart.vue`) drawn with Rune
//! layout primitives, then the model, project and skill lists, in one centred column.

use patterm_protocol::usage::{UsageLimit, UsagePlanValue, UsageSkill, UsageSummary, UsageTokens};
use rune::{Color, El, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::Kit;

use crate::components;
use crate::ds::{self, icons, r, ty};
use crate::state::routines::harness_label;
use crate::state::usage::{
    QuotaGroup, QuotaTone, SKILL_LIMIT, UsageMetric, UsagePeriod, ago_label, compact_tokens,
    daily_totals, day_label, format_metric, format_usd, nice_ticks, pace_label, processed_tokens,
    quota_groups, quota_tone, remaining_percent, until_label,
};
use crate::state::{AppState, ConnState};

/// `max-w-[44rem]` less the column's padding.
const CONTENT_MAX_W: f32 = 680.0;
const PLOT_H: f32 = 148.0;
const AXIS_W: f32 = 44.0;
const SUBTITLE: &str = "Tokens from agent conversations and auto-summaries, plus remaining quota.";

/// Optional subtitle shown in the 44px standalone header (`UsagePage.vue:5-9`).
pub fn header_subtitle(_s: &AppState) -> Option<&'static str> {
    None
}

/// `text-xl font-semibold` figures in the token strip.
fn stat_value_font() -> TextStyle {
    TextStyle::new(20.0, 600.0).lh(28.0)
}

/// `text-2xl font-semibold` remaining percentage on a quota tile.
fn remaining_font() -> TextStyle {
    TextStyle::new(24.0, 600.0).lh(32.0)
}

pub fn view(s: &AppState, k: &Kit, mobile: bool) -> El {
    let _ = k;
    let c = ds::c();
    let mut content = col()
        .key("usage-content")
        .w_full()
        .min_w(0.0)
        .max_w(CONTENT_MAX_W)
        .gap(32.0)
        .px(if mobile { 12.0 } else { 16.0 })
        .pt(16.0)
        .pb(40.0);
    // The standalone shell already titles the page "Usage" on desktop, so its header here
    // is only the subtitle.
    if !mobile {
        content = content.child(
            row().key("usage-header").w_full().min_w(0.0).child(
                text(SUBTITLE)
                    .key("usage-subtitle")
                    .font(ty::meta_11())
                    .color(c.text_muted)
                    .min_w(0.0)
                    .wrap(),
            ),
        );
    }
    if let Some(err) = &s.usage.error {
        content = content.child(
            row()
                .key("usage-error")
                .role("alert")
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
                .child(quota_section(s, summary, mobile))
                .child(tokens_section(s, summary, mobile))
                .children(model_section(summary, mobile))
                .children(project_section(summary, mobile))
                .children(skills_section(s, summary, mobile));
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
        .children(mobile.then(mobile_header))
        .child(
            col()
                .key("usage-scroll")
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .scroll(ScrollSpec::default())
                .child(col().w_full().min_w(0.0).items_center().child(content)),
        )
}

/// Phone header: back, then the page's title and subtitle.
fn mobile_header() -> El {
    let c = ds::c();
    row()
        .key("usage-header")
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(8.0)
        .gap(6.0)
        .center_y()
        .fill(c.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .child(super::mobile_back_btn())
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text("Usage")
                        .font(ty::compact_125())
                        .color(c.primary)
                        .single_line(),
                )
                .child(
                    text(SUBTITLE)
                        .font(ty::meta_11())
                        .color(c.text_muted)
                        .min_w(0.0)
                        .truncate(),
                ),
        )
}

fn caption(label: &str) -> El {
    text(label.to_owned())
        .font(ty::caption())
        .color(ds::c().text_muted)
        .single_line()
}

fn footnote(body: String, color: Color) -> El {
    text(body)
        .font(ty::meta_11())
        .color(color)
        .min_w(0.0)
        .wrap()
}

/// A rounded pill button (`RANGES` and `METRICS` in `UsagePage.vue`). Transparent at rest
/// so its translucent hover never mixes against an opaque fill.
fn pill(
    key: String,
    label: &str,
    active: bool,
    bordered: bool,
    on: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    let fill = if active {
        c.chip_bg
    } else {
        Color::TRANSPARENT
    };
    let mut p = row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .checked(active)
        .focusable(true)
        .h(if bordered { 28.0 } else { 24.0 })
        .px(if bordered { 12.0 } else { 10.0 })
        .radius(r::FULL)
        .center()
        .fill(fill)
        .hover_fill(if active { fill } else { c.row_hover })
        .on_press_tx(move |st: &mut AppState, tx| {
            tx.instant();
            on(st);
        })
        .child(
            text(label.to_owned())
                .font(if bordered {
                    ty::caption()
                } else {
                    ty::meta_11()
                })
                .color(if active { c.primary } else { c.text_muted })
                .single_line(),
        );
    if bordered {
        p = p.border(
            1.0,
            if active {
                c.border_strong
            } else {
                c.border_shell
            },
        );
    }
    p
}

// ---------------------------------------------------------------------------
// Remaining quota (`QuotaCard.vue`)
// ---------------------------------------------------------------------------

fn quota_section(s: &AppState, summary: &UsageSummary, mobile: bool) -> El {
    let c = ds::c();
    let groups = quota_groups(summary);
    let mut section = col()
        .key("usage-quotas")
        .label("Remaining quota")
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(caption("Remaining"));
    if groups.is_empty() {
        section = section.child(
            text(
                "No quota windows seen yet. Claude reports them during Integrated sessions; \
                 Codex records them in its transcripts. Antigravity reports them from its \
                 native CLI, which Patterm asks regularly.",
            )
            .font(ty::caption())
            .color(c.text_muted)
            .min_w(0.0)
            .wrap(),
        );
    }
    section.children(groups.iter().map(|g| quota_card(s, g, mobile)))
}

fn money(value: f64, currency: &str) -> String {
    match currency {
        "GBP" => format!("£{value:.0}"),
        "EUR" => format!("€{value:.0}"),
        "USD" => format!("${value:.0}"),
        other => format!("{value:.0} {other}"),
    }
}

/// `usage-plan-value`: what the plan's quota is worth at API prices.
fn plan_value(plan: &UsagePlanValue, mobile: bool) -> Option<El> {
    let per_point = plan.value_per_point_usd?;
    let mut stats = vec![
        ("API value per 1%", format_usd(per_point)),
        (
            "API value per week",
            format_usd(plan.weekly_capacity_usd.unwrap_or(0.0)),
        ),
    ];
    if let Some(v) = plan.value_per_unit {
        stats.push(("Value for money", format!("{v:.1}×")));
    }
    let cells: Vec<El> = stats
        .into_iter()
        .map(|(label, value)| stat_cell(label, value, ty::ui_control()))
        .collect();
    Some(grid(cells, if mobile { 2 } else { 4 }, 16.0, 12.0).key("usage-plan-value"))
}

fn quota_card(s: &AppState, g: &QuotaGroup<'_>, mobile: bool) -> El {
    let c = ds::c();
    let now = s.usage.now();
    let price = g.plan.and_then(|p| {
        p.monthly_price
            .map(|price| format!("{} a month", money(price, &p.currency)))
    });
    let tiles: Vec<El> = g.windows.iter().map(|l| quota_tile(l, now)).collect();
    let tiles = grid(
        tiles,
        if mobile || g.windows.len() == 1 { 1 } else { 2 },
        8.0,
        8.0,
    );
    col()
        .key(format!("quota-card-{}", g.harness))
        .w_full()
        .min_w(0.0)
        .padding(16.0)
        .gap(12.0)
        .radius(r::XL)
        .fill(c.tool_cmd_bg)
        .border(1.0, c.border_shell)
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
                .children(price.map(|p| caption(&p))),
        )
        .children(g.plan.and_then(|p| plan_value(p, mobile)))
        .child(tiles)
}

fn tone_colors(used: f64) -> (Color, Color) {
    let c = ds::c();
    match quota_tone(used) {
        QuotaTone::Critical => (c.danger, c.danger),
        QuotaTone::Low => (c.warning, c.warning),
        QuotaTone::Calm => (c.primary, c.primary.alpha(0.5)),
    }
}

fn quota_tile(l: &UsageLimit, now: i64) -> El {
    let c = ds::c();
    let used = l.used_percent.clamp(0.0, 100.0);
    let left = remaining_percent(used);
    let (text_tone, bar_tone) = tone_colors(used);
    let reset = (!l.expired)
        .then(|| l.resets_at.as_deref().and_then(|r| until_label(r, now)))
        .flatten();
    let head = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(
            text(l.label.clone())
                .font(ty::caption())
                .color(c.text_muted)
                .min_w(0.0)
                .truncate(),
        )
        .child(spacer())
        .children(reset.map(|r| caption(&format!("Resets in {r}"))));
    let tile = col()
        .key(format!("quota-{}-{}", l.harness, l.label))
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .radius(r::LG)
        .border(1.0, c.border_shell)
        .child(head);
    if l.expired {
        return tile
            .child(
                text("Reset")
                    .font(remaining_font())
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(footnote(
                format!(
                    "The window ended after it was last seen {}.",
                    ago_label(&l.observed_at, now)
                ),
                c.text_muted_80,
            ));
    }
    let (pace, warns) = pace_label(l, now);
    let bar = row()
        .key(format!("quota-bar-{}-{}", l.harness, l.label))
        .w_full()
        .h(4.0)
        .radius(r::FULL)
        .clip_soft(0.0)
        .fill(c.chip_bg)
        .child(
            el().w_frac(left as f32 / 100.0)
                .h_full()
                .radius(r::FULL)
                .fill(bar_tone),
        );
    tile.child(
        row()
            .gap(4.0)
            .items_end()
            .child(
                text(format!("{left}%"))
                    .key(format!("quota-left-{}-{}", l.harness, l.label))
                    .font(remaining_font())
                    .color(text_tone)
                    .font_features([(*b"tnum", 1)])
                    .single_line(),
            )
            .child(
                text("left")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .single_line()
                    .pb(5.0),
            ),
    )
    .child(bar)
    .child(
        text(pace)
            .key(format!("quota-pace-{}-{}", l.harness, l.label))
            .font(ty::meta_11())
            .color(if warns { c.warning } else { c.text_muted_80 })
            .min_w(0.0)
            .truncate(),
    )
}

// ---------------------------------------------------------------------------
// Tokens: range pills, breakdown strip, footnotes and the daily chart
// ---------------------------------------------------------------------------

/// Rows of `cols` equal cells; a short last row keeps its cells the same width.
fn grid(cells: Vec<El>, cols: usize, gap_x: f32, gap_y: f32) -> El {
    let cols = cols.max(1);
    let mut rows = Vec::new();
    let mut cells = cells.into_iter().peekable();
    while cells.peek().is_some() {
        let chunk: Vec<El> = cells.by_ref().take(cols).collect();
        let pad = cols - chunk.len();
        rows.push(
            row()
                .w_full()
                .min_w(0.0)
                .gap(gap_x)
                .children(chunk)
                .children((0..pad).map(|_| el().grow(1.0).min_w(0.0))),
        );
    }
    col().w_full().min_w(0.0).gap(gap_y).children(rows)
}

fn stat_cell(label: &str, value: String, font: TextStyle) -> El {
    let c = ds::c();
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(label.to_owned())
                .font(ty::meta_11())
                .color(c.text_muted)
                .single_line(),
        )
        .child(
            text(value)
                .font(font)
                .color(c.primary)
                .font_features([(*b"tnum", 1)])
                .single_line(),
        )
}

fn range_pills(s: &AppState) -> El {
    row()
        .key("usage-period")
        .role("group")
        .label("Range")
        .gap(4.0)
        .center_y()
        .children(UsagePeriod::ALL.into_iter().map(|p| {
            pill(
                format!("usage-range-{}", p.days()),
                p.label(),
                s.usage.period == p,
                true,
                move |st| st.set_usage_period(p),
            )
        }))
}

fn tokens_section(s: &AppState, summary: &UsageSummary, mobile: bool) -> El {
    let c = ds::c();
    let refresh = components::icon_button(
        "usage-refresh",
        &icons::REFRESH,
        "Refresh usage",
        28.0,
        |st: &mut AppState| st.refresh_usage(),
    );
    let mut section = col()
        .key("usage-tokens")
        .label("Token usage")
        .w_full()
        .min_w(0.0)
        .child(
            row()
                .key("usage-tokens-head")
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .pb(12.0)
                .center_y()
                .child(caption("Tokens"))
                .child(spacer())
                .child(range_pills(s))
                .child(refresh),
        );
    if !summary.history_available {
        section = section.child(
            text(
                "Conversation history has not been imported yet. Turn on history sources in \
                 Settings to include conversation tokens.",
            )
            .font(ty::caption())
            .color(c.text_muted)
            .min_w(0.0)
            .wrap(),
        );
    }
    let auto = &summary.auto_summaries;
    if !summary.history_available && auto.responses == 0 {
        return section;
    }

    let t = &summary.totals;
    let cells: Vec<El> = [
        ("Input", compact_tokens(t.input_tokens)),
        ("Output", compact_tokens(t.output_tokens)),
        ("Cache writes", compact_tokens(t.cache_write_tokens)),
        ("Cache reads", compact_tokens(t.cache_read_tokens)),
        ("At API prices", format_usd(t.cost_usd)),
    ]
    .into_iter()
    .map(|(label, value)| stat_cell(label, value, stat_value_font()))
    .collect();
    section =
        section.child(grid(cells, if mobile { 2 } else { 5 }, 24.0, 16.0).key("usage-summary"));

    let unpriced: Vec<String> = summary
        .models
        .iter()
        .filter(|m| m.tokens.unpriced_tokens > 0)
        .map(|m| m.model.clone().unwrap_or_else(|| "unknown models".into()))
        .collect();
    let mut note = format!(
        "{} model responses. API prices are pay-as-you-go list rates, which your subscriptions \
         replace; OpenCode's own figures cover models without one.",
        group_thousands(t.responses)
    );
    if !unpriced.is_empty() {
        note.push_str(&format!(
            " {} tokens from {} have no public price and are left out.",
            compact_tokens(t.unpriced_tokens),
            unpriced.join(", ")
        ));
    }
    section = section.child(
        col()
            .key("usage-footnotes")
            .w_full()
            .min_w(0.0)
            .pt(8.0)
            .gap(8.0)
            .child(footnote(note, c.text_muted_80))
            .children((auto.responses > 0).then(|| {
                footnote(auto_summary_note(auto), c.text_muted).key("usage-auto-summaries")
            }))
            .child(footnote(
                "OpenCode auto-summary usage is unavailable because its summary endpoint does \
                 not report tokens."
                    .into(),
                c.text_muted_80,
            )),
    );
    if summary.days > 1 {
        section = section.child(chart(s, summary, mobile));
    }
    section
}

/// `"Includes auto-summaries: 21 model responses, 50k tokens excluding cache reads, $0.42 at API prices."`
pub(crate) fn auto_summary_note(auto: &UsageTokens) -> String {
    format!(
        "Includes auto-summaries: {} model responses, {} tokens excluding cache reads, {} at API prices.",
        group_thousands(auto.responses),
        compact_tokens(processed_tokens(auto)),
        format_usd(auto.cost_usd)
    )
}

/// `toLocaleString()` for counts: `1,234`.
fn group_thousands(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if value < 0 { format!("-{out}") } else { out }
}

/// `UsageDailyChart.vue`: bars per day with a hover readout.
fn chart(s: &AppState, summary: &UsageSummary, mobile: bool) -> El {
    let c = ds::c();
    let metric = s.usage.metric;
    let totals = daily_totals(summary, metric);
    let max = totals.iter().map(|(_, v)| *v).fold(0.0, f64::max).max(1e-6);
    let ticks = nice_ticks(max);
    let scale = ticks[2];
    let hovered = s.usage.hovered_day.filter(|i| *i < totals.len());

    let metric_ctrl = row()
        .key("usage-metric")
        .role("group")
        .label("Chart measure")
        .padding(2.0)
        .radius(r::FULL)
        .border(1.0, c.border_shell)
        .child(pill(
            "usage-metric-tokens".into(),
            "Tokens",
            metric == UsageMetric::Tokens,
            false,
            |st| st.usage.metric = UsageMetric::Tokens,
        ))
        .child(pill(
            "usage-metric-cost".into(),
            "Cost",
            metric == UsageMetric::Cost,
            false,
            |st| st.usage.metric = UsageMetric::Cost,
        ));

    let readout = match hovered.and_then(|i| totals.get(i)) {
        Some((day, v)) => format!("{} · {}", day_label(day, true), format_metric(*v, metric)),
        None => format!(
            "{} over {} days",
            format_metric(totals.iter().map(|(_, v)| v).sum(), metric),
            totals.len()
        ),
    };

    let n = totals.len().max(1);
    let gap = if n > 45 {
        1.0
    } else if n > 14 {
        2.0
    } else {
        6.0
    };
    let bars = totals.iter().enumerate().map(|(i, (day, v))| {
        let h = ((v / scale) as f32 * PLOT_H).clamp(if *v > 0.0 { 2.0 } else { 0.0 }, PLOT_H);
        let fill = match hovered {
            Some(h) if h == i => c.primary,
            Some(_) => c.text_muted.alpha(0.35),
            None if i + 1 == n => c.primary.alpha(0.75),
            None => c.text_muted.alpha(0.55),
        };
        col()
            .key(format!("usage-bar-{i}"))
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .items_center()
            .help(format!(
                "{} · {}",
                day_label(day, true),
                format_metric(*v, metric)
            ))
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
    });

    // Gridlines at the baseline and the three ticks, pinned behind the bars.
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
        .children(ticks.into_iter().map(|t| {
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
        row().w_full().min_w(0.0).gap(gap).children(
            (0..totals.len()).map(|i| row().grow(1.0).min_w(0.0).center().child(day_text(i))),
        )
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

    col()
        .key("usage-chart")
        .w_full()
        .min_w(0.0)
        .pt(24.0)
        .gap(if mobile { 8.0 } else { 10.0 })
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(match metric {
                        UsageMetric::Tokens => "Per day, excluding cache reads",
                        UsageMetric::Cost => "Per day, at API prices",
                    })
                    .font(ty::meta_11())
                    .color(c.text_muted)
                    .min_w(0.0)
                    .truncate(),
                )
                .child(spacer())
                .child(metric_ctrl),
        )
        .child(
            text(readout)
                .key("usage-readout")
                .font(ty::compact())
                .color(if hovered.is_some() {
                    c.primary
                } else {
                    c.text_soft
                })
                .font_features([(*b"tnum", 1)])
                .single_line(),
        )
        .child(row().w_full().min_w(0.0).pt(8.0).child(axis).child(plot))
        .child(row().w_full().min_w(0.0).pl(AXIS_W).child(x_labels))
}

// ---------------------------------------------------------------------------
// By model / By project / Skills lists
// ---------------------------------------------------------------------------

fn list_section(key: &str, title: &str, rows: impl IntoIterator<Item = El>) -> El {
    col()
        .key(key.to_owned())
        .label(title.to_owned())
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(caption(title))
        .child(col().w_full().min_w(0.0).children(rows))
}

fn share_bar(frac: f64) -> El {
    let c = ds::c();
    row()
        .w(96.0)
        .h(4.0)
        .radius(r::FULL)
        .clip_soft(0.0)
        .fill(c.chip_bg)
        .child(
            el().w_frac(frac.clamp(0.0, 1.0) as f32)
                .h_full()
                .radius(r::FULL)
                .fill(c.primary.alpha(0.4)),
        )
}

fn num(value: String, width: f32, color: Color) -> El {
    row().w(width).justify_end().child(
        text(value)
            .font(ty::ui_row())
            .color(color)
            .font_features([(*b"tnum", 1)])
            .single_line(),
    )
}

/// One list row: name (with muted detail), share bar on desktop, then two figures.
fn list_row(
    key: String,
    name: El,
    frac: f64,
    first: (String, f32),
    second: (String, f32),
    mobile: bool,
) -> El {
    let c = ds::c();
    row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(6.0)
        .gap(12.0)
        .center_y()
        .radius(r::MD)
        .fill(Color::TRANSPARENT)
        .hover_fill(c.row_hover)
        .child(name)
        .children((!mobile).then(|| share_bar(frac)))
        .child(num(first.0, first.1, c.text_muted))
        .child(num(second.0, second.1, c.text_muted_80))
}

fn named(primary: String, detail: Option<String>, muted: bool) -> El {
    let c = ds::c();
    row()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .child(
            text(primary)
                .font(ty::ui_row())
                .color(if muted { c.text_muted } else { c.primary })
                .min_w(0.0)
                .truncate(),
        )
        .children(detail.map(|d| {
            text(format!("· {d}"))
                .font(ty::ui_row())
                .color(c.text_muted)
                .single_line()
        }))
}

fn cost_cell(t: &UsageTokens) -> String {
    if t.cost_usd > 0.0 || t.unpriced_tokens == 0 {
        format_usd(t.cost_usd)
    } else {
        "—".into()
    }
}

fn model_section(summary: &UsageSummary, mobile: bool) -> Option<El> {
    if summary.models.is_empty() {
        return None;
    }
    let largest = summary
        .models
        .iter()
        .map(|m| processed_tokens(&m.tokens))
        .max()
        .unwrap_or(1)
        .max(1);
    let rows = summary.models.iter().enumerate().map(|(i, m)| {
        list_row(
            format!("usage-model-{i}"),
            named(
                m.model.clone().unwrap_or_else(|| "Unknown model".into()),
                Some(harness_label(&m.provider).to_owned()),
                false,
            ),
            processed_tokens(&m.tokens) as f64 / largest as f64,
            (compact_tokens(processed_tokens(&m.tokens)), 56.0),
            (cost_cell(&m.tokens), 64.0),
            mobile,
        )
    });
    Some(list_section("usage-models", "By model", rows))
}

fn project_section(summary: &UsageSummary, mobile: bool) -> Option<El> {
    if summary.projects.is_empty() {
        return None;
    }
    let largest = summary
        .projects
        .iter()
        .map(|p| processed_tokens(&p.tokens))
        .max()
        .unwrap_or(1)
        .max(1);
    let rows = summary.projects.iter().enumerate().map(|(i, p)| {
        list_row(
            format!("usage-project-{i}"),
            named(
                p.name
                    .clone()
                    .unwrap_or_else(|| "Outside Patterm projects".into()),
                None,
                p.name.is_none(),
            ),
            processed_tokens(&p.tokens) as f64 / largest as f64,
            (compact_tokens(processed_tokens(&p.tokens)), 56.0),
            (cost_cell(&p.tokens), 64.0),
            mobile,
        )
    });
    Some(list_section("usage-projects", "By project", rows))
}

fn skill_uses(skill: &UsageSkill) -> i64 {
    skill.agent_uses + skill.user_uses
}

fn skills_section(s: &AppState, summary: &UsageSummary, mobile: bool) -> Option<El> {
    if !summary.history_available {
        return None;
    }
    let c = ds::c();
    if summary.skills.is_empty() {
        return Some(
            col()
                .key("usage-skills")
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(caption("Skills"))
                .child(
                    text("No skills used in this range.")
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                ),
        );
    }
    let now = s.usage.now();
    let largest = summary
        .skills
        .iter()
        .map(skill_uses)
        .max()
        .unwrap_or(1)
        .max(1);
    let visible = if s.usage.all_skills {
        summary.skills.len()
    } else {
        SKILL_LIMIT
    };
    let rows = summary
        .skills
        .iter()
        .take(visible)
        .enumerate()
        .map(|(i, skill)| {
            let providers: Vec<&str> = skill.providers.iter().map(|p| harness_label(p)).collect();
            list_row(
                format!("usage-skill-{i}"),
                named(skill.name.clone(), Some(providers.join(", ")), false),
                skill_uses(skill) as f64 / largest as f64,
                (group_thousands(skill_uses(skill)), 56.0),
                (
                    skill
                        .last_used_at
                        .as_deref()
                        .map(|at| ago_label(at, now))
                        .unwrap_or_default(),
                    if mobile { 64.0 } else { 96.0 },
                ),
                mobile,
            )
        });
    let mut section = list_section("usage-skills", "Skills", rows);
    if summary.skills.len() > SKILL_LIMIT {
        let label = if s.usage.all_skills {
            "Show fewer".to_owned()
        } else {
            format!("Show all {}", summary.skills.len())
        };
        section = section.child(
            row()
                .key("usage-skills-toggle")
                .role("button")
                .label(label.clone())
                .focusable(true)
                .px(8.0)
                .py(4.0)
                .radius(r::BASE)
                .fill(Color::TRANSPARENT)
                .hover_fill(c.row_hover)
                .on_press(|st: &mut AppState| st.usage.all_skills = !st.usage.all_skills)
                .child(caption(&label)),
        );
    }
    Some(section)
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;
    use crate::state::{MobileScreen, Tab};

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn live_keys(rt: &Runtime<AppState>) -> Vec<rune::ElementInfo> {
        rt.elements().into_iter().filter(|e| !e.exiting).collect()
    }

    fn find(rt: &Runtime<AppState>, key: &str) -> Option<rune::ElementInfo> {
        live_keys(rt)
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
    }

    fn text_of(rt: &Runtime<AppState>, key: &str) -> Option<String> {
        find(rt, key).and_then(|e| e.text)
    }

    fn usage_rt(vw: f32, vh: f32, state: AppState) -> Runtime<AppState> {
        let mut state = state;
        state.mobile_screen = MobileScreen::Detail;
        state.open_tab(Tab::Usage);
        let mut rt = Runtime::new(state, crate::views::view, (vw, vh), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    #[test]
    fn quota_tiles_show_remaining_and_pace() {
        let mut rt = usage_rt(1280.0, 800.0, AppState::demo());
        rt.update(|s, _| {
            let summary = s.usage.summary.as_mut().unwrap();
            summary.limits[0].used_percent = 48.0;
            summary.limits[0].projected_percent = Some(72.0);
            summary.limits[0].exhausts_at = None;
        });
        settle(&mut rt);
        let label = rt.state.usage.summary.as_ref().unwrap().limits[0]
            .label
            .clone();
        assert_eq!(
            text_of(&rt, &format!("quota-left-claude-{label}")).as_deref(),
            Some("52%")
        );
        assert_eq!(
            text_of(&rt, &format!("quota-pace-claude-{label}")).as_deref(),
            Some("On pace for 28% left at reset")
        );
        assert!(
            live_keys(&rt)
                .iter()
                .all(|e| e.text.as_deref().is_none_or(|t| !t.contains("% used"))),
            "no tile reports usage as \"% used\""
        );
    }

    #[test]
    fn range_pills_cover_today_through_90_days() {
        let mut rt = usage_rt(1280.0, 800.0, AppState::demo());
        for (period, bars) in [
            (UsagePeriod::Today, 0usize),
            (UsagePeriod::Week, 7),
            (UsagePeriod::Month, 30),
            (UsagePeriod::All, 90),
        ] {
            let pill = find(&rt, &format!("usage-range-{}", period.days())).expect("range pill");
            assert!(pill.target[2] > 0.0);
            rt.update(|s, _| s.set_usage_period(period));
            settle(&mut rt);
            assert_eq!(rt.state.usage.summary.as_ref().unwrap().days, period.days());
            let count = live_keys(&rt)
                .iter()
                .filter(|e| {
                    e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("usage-bar-"))
                })
                .count();
            assert_eq!(count, bars, "{} shows {bars} bars", period.label());
            assert_eq!(find(&rt, "usage-chart").is_some(), period.days() > 1);
        }
    }

    #[test]
    fn page_fits_desktop_and_phone_without_clipping() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let rt = usage_rt(vw, vh, AppState::demo());
            for key in [
                "usage-page",
                "usage-content",
                "usage-tokens-head",
                "usage-period",
                "usage-refresh",
                "usage-summary",
                "usage-footnotes",
                "usage-auto-summaries",
                "quota-card-claude",
                "usage-chart",
                "usage-metric",
                "usage-models",
                "usage-projects",
            ] {
                let el = find(&rt, key).unwrap_or_else(|| panic!("{key} missing at {vw}"));
                let [x, _, w, _] = el.target;
                assert!(
                    x >= -0.5 && x + w <= vw + 0.5,
                    "{key} overflows {vw}: x={x} w={w}"
                );
            }
            // Desktop leaves the title to the standalone shell and keeps only the subtitle;
            // phones keep their own back-button header.
            let header = find(&rt, "usage-header").expect("usage header");
            assert_eq!(find(&rt, "usage-subtitle").is_some(), vw >= 600.0);
            if vw >= 600.0 {
                assert!(
                    live_keys(&rt)
                        .iter()
                        .all(|e| e.text.as_deref() != Some("Usage")
                            || e.target[1] < header.target[1]),
                    "no duplicate \"Usage\" title inside the desktop card"
                );
            }
            assert!(find(&rt, "usage-content").unwrap().target[2] <= CONTENT_MAX_W + 0.5);
        }
    }

    #[test]
    fn live_state_has_no_demo_usage() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let rt = usage_rt(vw, vh, AppState::live());
            assert!(rt.state.usage.summary.is_none());
            assert!(find(&rt, "usage-loading").is_some());
            for key in [
                "quota-card-claude",
                "usage-summary",
                "usage-chart",
                "usage-models",
            ] {
                assert!(find(&rt, key).is_none(), "{key} leaked into live at {vw}");
            }
        }
    }

    #[test]
    fn auto_summary_footnote_reads_like_vue() {
        let auto = UsageTokens {
            input_tokens: 40_000,
            output_tokens: 10_000,
            cache_read_tokens: 90_000,
            responses: 1_021,
            cost_usd: 0.42,
            ..UsageTokens::default()
        };
        assert_eq!(
            auto_summary_note(&auto),
            "Includes auto-summaries: 1,021 model responses, 50k tokens excluding cache reads, $0.42 at API prices."
        );
    }
}

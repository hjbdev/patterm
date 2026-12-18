//! Usage & quotas (`UsagePage.vue`): remaining quota (`QuotaCard.vue`), the token
//! breakdown with its range pills, the daily chart (`UsageDailyChart.vue`) drawn with Rune
//! layout primitives, then the model, project and skill lists, in one centred column.

use patterm_protocol::usage::{UsageLimit, UsagePlanValue, UsageSkill, UsageSummary, UsageTokens};
use rune::{Color, El, ScrollSpec, TextStyle, col, el, row, spacer, text};
use rune_kit::Kit;

use crate::components;
use crate::ds::{self, r, ty};
use crate::state::routines::harness_label;
use crate::state::usage::{
    QuotaGroup, SKILL_LIMIT, UsageMetric, UsagePeriod, ago_label, chart_series,
    chart_ticks, compact_tokens, daily_columns, day_label, format_metric, format_tick, format_usd,
    pace_label, processed_tokens, quota_groups, remaining_percent, series_color,
    until_label,
};
use crate::state::hosts::HostList;
use crate::state::{AppState, ConnState};

/// `max-w-[44rem]`: 704px including the column's `px-4`, so 672px of content.
const CONTENT_MAX_W: f32 = 704.0;
/// `HEIGHT` and `PLOT` in `UsageDailyChart.vue`: 18px under the plot hold the day labels.
const CHART_H: f32 = 180.0;
const PLOT_H: f32 = CHART_H - 18.0;
const AXIS_W: f32 = 40.0;
const SUBTITLE: &str = "Tokens from agent conversations and auto-summaries, plus remaining quota.";

/// Optional subtitle shown in the 44px standalone header (`UsagePage.vue:5-9`).
pub fn header_subtitle(_s: &AppState) -> Option<&'static str> {
    Some(SUBTITLE)
}

/// `UsagePage.vue:11`: the Host select, shown when a paired host is connected.
pub fn host_picker(s: &AppState, k: &Kit, layer: &mut Vec<El>, mobile: bool) -> Option<El> {
    let choose = |st: &mut AppState, host, tx: &mut rune::Tx| {
        tx.instant();
        st.select_usage_host(host);
    };
    if mobile {
        components::host_picker_mobile(
            "usage-host",
            s,
            HostList::Connected,
            &s.usage.host,
            |st: &mut AppState| &mut st.usage.host,
            choose,
            k,
            layer,
            s.sheet_bottom_inset(),
        )
    } else {
        components::host_picker(
            "usage-host",
            s,
            HostList::Connected,
            &s.usage.host,
            |st: &mut AppState| &mut st.usage.host,
            choose,
            k,
            layer,
        )
    }
}

/// `text-xl font-semibold` figures in the token strip.
fn stat_value_font() -> TextStyle {
    TextStyle::new(20.0, 600.0).lh(28.0)
}

/// `text-2xl font-semibold` remaining percentage on a quota tile.
fn remaining_font() -> TextStyle {
    TextStyle::new(24.0, 600.0).lh(32.0)
}

pub fn view(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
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
    // The standalone shell's 44px header carries the desktop title and subtitle
    // (`header_subtitle`); phones keep their own back-button header.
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
        .children(mobile.then(|| mobile_header(host_picker(s, k, layer, mobile))))
        .child(
            col()
                .key("usage-scroll")
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .key(if mobile {
                            "usage-column"
                        } else {
                            "usage-header"
                        })
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .child(content),
                ),
        )
}

/// Phone header: back, then the page's title and subtitle.
fn mobile_header(picker: Option<El>) -> El {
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
        .children(picker)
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
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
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

/// `formatMoney` from `lib/usage.ts`: whole amounts show no cents, smaller
/// fractions show two; the currency code follows the plan.
fn money(value: f64, currency: &str) -> String {
    let whole = value >= 100.0 || value.fract() == 0.0;
    let number = if whole {
        group_thousands(value.round() as i64)
    } else {
        format!("{value:.2}")
    };
    match currency {
        "GBP" => format!("£{number}"),
        "EUR" => format!("€{number}"),
        "USD" => format!("${number}"),
        "JPY" => format!("¥{number}"),
        other => format!("{number} {other}"),
    }
}

/// `usage-plan-value`: what the plan's quota is worth at API prices.
fn plan_value(plan: &UsagePlanValue, mobile: bool) -> Option<El> {
    let c = ds::c();
    let per_point = plan.value_per_point_usd?;
    let mut cells = vec![
        stat_cell(
            "API value per 1%",
            format_usd(per_point),
            ty::ui_control(),
        ),
        stat_cell(
            "API value per week",
            format_usd(plan.weekly_capacity_usd.unwrap_or(0.0)),
            ty::ui_control(),
        ),
    ];
    if let Some(v) = plan.value_per_unit {
        cells.push(stat_cell(
            "Value for money",
            format!("{v:.1}×"),
            ty::ui_control(),
        ));
    }
    if let Some(unused) = &plan.unused_at_last_reset {
        let mut text = format!("{}%", unused.percent.round() as i64);
        if let Some(value) = unused.value.filter(|v| *v != 0.0 && unused.percent >= 0.5) {
            text.push(' ');
            text.push_str(&money(value, &plan.currency));
        }
        cells.push(stat_cell("Unused at last reset", text, ty::ui_control()));
    }
    let mut section = col()
        .key("usage-plan-value")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(grid(cells, if mobile { 2 } else { 4 }, 16.0, 12.0));
    if plan.monthly_price.is_none() {
        section = section.child(footnote(
            "Add the plan's price in Settings › Usage to compare it with what you pay.".into(),
            c.text_muted_80,
        ));
    }
    Some(section)
}

fn quota_card(s: &AppState, g: &QuotaGroup<'_>, mobile: bool) -> El {
    let c = ds::c();
    let now = s.usage.now();
    let price = g.plan.and_then(|p| {
        p.monthly_price
            .filter(|price| *price != 0.0)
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

/// `QuotaCard.vue` `toneClass` / `barClass`: thresholds read off the used percentage
/// (`>= 90` destructive, `>= 75` warning), so a window at 89.6% used stays warning even
/// though its rounded remaining reads 10%.
fn tone_colors(used: f64) -> (Color, Color) {
    let c = ds::c();
    if used >= 90.0 {
        (c.danger, c.danger)
    } else if used >= 75.0 {
        (c.warning, c.warning)
    } else {
        (c.primary, c.primary.alpha(0.5))
    }
}

/// `QuotaCard.vue:58`: the bar fills to the used share (`width: usedPercent%`), so a window
/// 48% used and 52% left fills 48% of its track.
fn quota_bar_fraction(used: f64) -> f32 {
    (used.clamp(0.0, 100.0) / 100.0) as f32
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
            el().key(format!("quota-fill-{}-{}", l.harness, l.label))
                .w_frac(quota_bar_fraction(used))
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
                .child(range_pills(s)),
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
        section = section.child(chart(s, summary));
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
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if value < 0 { format!("-{out}") } else { out }
}

/// `UsageDailyChart.vue`: processed tokens or API cost per day, stacked by harness, with a
/// legend above and a hover card listing the day's figures.
fn chart(s: &AppState, summary: &UsageSummary) -> El {
    let c = ds::c();
    let metric = s.usage.metric;
    let columns = daily_columns(summary, metric);
    let series = chart_series(summary, metric);
    let max = columns.iter().map(|d| d.total).fold(0.0, f64::max);
    let ticks = chart_ticks(max, metric);
    let scale = ticks.last().copied().unwrap_or(1.0).max(1e-9);
    let hovered = s.usage.hovered_day.filter(|i| *i < columns.len());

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

    // `flex flex-wrap gap-x-4 gap-y-1 text-xs`, only when more than one harness shows.
    let legend = (series.len() > 1).then(|| {
        row()
            .key("usage-legend")
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .gaps(4.0, 16.0)
            .children(series.iter().map(|h| {
                row()
                    .key(format!("usage-legend-{h}"))
                    .gap(6.0)
                    .center_y()
                    .child(swatch(h))
                    .child(caption(harness_label(h)))
            }))
    });

    let n = columns.len().max(1);
    let gap = if n > 45 { 1.0 } else { 2.0 };
    let bars = columns.iter().enumerate().map(|(i, day)| {
        let count = day.segments.len();
        // Top segment first; a 2px surface gap separates stacked segments.
        let segments = day.segments.iter().enumerate().rev().map(|(j, (h, v))| {
            let full = (*v / scale) as f32 * PLOT_H;
            let height = (full - if j > 0 { 2.0 } else { 0.0 }).max(1.0);
            let top = j + 1 == count;
            let round = 4.0_f32.min(height / 2.0);
            el().key(format!("usage-seg-{i}-{h}"))
                .w_full()
                .max_w(28.0)
                .h(height)
                .mb(if j > 0 { 2.0 } else { 0.0 })
                .corners(if top {
                    [round, round, 0.0, 0.0]
                } else {
                    [0.0; 4]
                })
                .fill(series_color(h))
        });
        let dim = hovered.is_some_and(|h| h != i);
        col()
            .key(format!("usage-bar-{i}"))
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .items_center()
            .opacity(if dim { 0.45 } else { 1.0 })
            .label(format!(
                "{} · {}",
                day_label(&day.day, true),
                format_metric(day.total, metric)
            ))
            .on_hover_change(move |st: &mut AppState, inside, _| {
                if inside {
                    st.usage.hovered_day = Some(i);
                } else if st.usage.hovered_day == Some(i) {
                    st.usage.hovered_day = None;
                }
            })
            .child(spacer())
            .children(segments)
    });

    // Gridlines at every tick, pinned behind the bars.
    let mut plot = row()
        .key("usage-plot")
        .grow(1.0)
        .min_w(0.0)
        .h(PLOT_H)
        .gap(gap);
    for t in &ticks {
        let y = PLOT_H - (*t / scale) as f32 * PLOT_H;
        plot = plot.child(
            el().pin(Some(0.0), Some(y.min(PLOT_H - 1.0)), Some(0.0), None)
                .h(1.0)
                .fill(c.border_shell),
        );
    }
    let plot = plot.children(bars);

    let axis = col().w(AXIS_W).h(PLOT_H).children(ticks.iter().map(|t| {
        let y = PLOT_H - (*t / scale) as f32 * PLOT_H;
        el().pin(None, Some(y - 6.5), Some(6.0), None).child(
            text(format_tick(*t, metric))
                .font(ty::micro())
                .color(c.text_muted)
                .font_features([(*b"tnum", 1)])
                .single_line(),
        )
    }));

    let day_text = |i: usize| {
        text(day_label(&columns[i].day, false))
            .font(ty::micro())
            .color(c.text_muted)
            .single_line()
    };
    let x_labels = if n <= 7 {
        row().w_full().min_w(0.0).gap(gap).children(
            (0..columns.len()).map(|i| row().grow(1.0).min_w(0.0).center().child(day_text(i))),
        )
    } else {
        row()
            .w_full()
            .min_w(0.0)
            .child(day_text(0))
            .child(spacer())
            .child(day_text((n - 1) / 2))
            .child(spacer())
            .child(day_text(n - 1))
    };

    // The hover card sits on the side of the plot away from the hovered day.
    let tooltip = hovered.and_then(|i| columns.get(i)).map(|day| {
        let flip = hovered.is_some_and(|i| i * 2 >= n);
        let figure = |label: El, value: String| {
            row()
                .w_full()
                .min_w(0.0)
                .gap(16.0)
                .center_y()
                .child(label)
                .child(spacer())
                .child(
                    text(value)
                        .font(ty::caption())
                        .color(c.primary)
                        .font_features([(*b"tnum", 1)])
                        .single_line(),
                )
        };
        col()
            .key("usage-tooltip")
            .pin(
                (!flip).then_some(AXIS_W + 10.0),
                Some(24.0),
                flip.then_some(10.0),
                None,
            )
            .min_w(160.0)
            .px(10.0)
            .py(8.0)
            .gap(2.0)
            .radius(r::MD)
            .fill(c.popover)
            .border(1.0, Color::WHITE.alpha(0.10))
            .shadow(10.0, 15.0, Color::BLACK.alpha(0.25))
            .hover_passes_below()
            .child(
                text(day_label(&day.day, true))
                    .font(ty::compact())
                    .color(c.primary)
                    .single_line()
                    .pb(2.0),
            )
            .children(day.segments.iter().rev().map(|(h, v)| {
                figure(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(swatch(h))
                        .child(caption(harness_label(h))),
                    format_metric(*v, metric),
                )
            }))
            .child(figure(caption("Total"), format_metric(day.total, metric)))
    });

    col()
        .key("usage-chart")
        .w_full()
        .min_w(0.0)
        .pt(24.0)
        .gap(8.0)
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
            col()
                .key("usage-plot-wrap")
                .w_full()
                .min_w(0.0)
                .h(CHART_H)
                .gap(0.0)
                .children(legend.map(|l| l.pb(4.0)))
                .child(row().w_full().min_w(0.0).child(axis).child(plot))
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .h(CHART_H - PLOT_H)
                        .pl(AXIS_W)
                        .items_end()
                        .child(x_labels),
                )
                .children(tooltip),
        )
}

/// `h-2 w-2 rounded-[2px]` in the harness's series colour.
fn swatch(harness: &str) -> El {
    el().w(8.0).h(8.0).radius(2.0).fill(series_color(harness))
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
        // `ul.-mx-2`: rows bleed 8px either side so their text aligns with the caption.
        .child(
            col()
                .key(format!("{key}-list"))
                .min_w(0.0)
                .mx(-8.0)
                .children(rows),
        )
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

fn num(value: String, width: f32, color: Color, font: TextStyle) -> El {
    row().w(width).justify_end().child(
        text(value)
            .font(font)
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
    second: (String, f32, TextStyle),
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
        .child(num(first.0, first.1, c.text_muted, ty::ui_row()))
        .child(num(second.0, second.1, c.text_muted_80, second.2))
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
            (cost_cell(&m.tokens), 64.0, ty::ui_row()),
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
            (cost_cell(&p.tokens), 64.0, ty::ui_row()),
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
                    // `text-[11px] text-muted-foreground/80`
                    ty::meta_11(),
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
        // `QuotaCard.vue:58`: 48% used, 52% left fills 48% of the track.
        let track = find(&rt, &format!("quota-bar-claude-{label}")).expect("quota bar");
        let fill = find(&rt, &format!("quota-fill-claude-{label}")).expect("quota fill");
        let share = fill.target[2] / track.target[2];
        assert!((share - 0.48).abs() < 0.01, "bar fills the used share, got {share}");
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
            // Desktop puts the title and subtitle in the standalone shell's 44px header;
            // phones keep their own back-button header.
            assert!(find(&rt, "usage-header").is_some(), "usage header at {vw}");
            assert!(
                find(&rt, "usage-refresh").is_none(),
                "no invented refresh button"
            );
            if vw >= 600.0 {
                let sub = find(&rt, "standalone-subtitle").expect("subtitle in the shell header");
                assert_eq!(sub.text.as_deref(), Some(SUBTITLE));
                let shell = find(&rt, "standalone-header").unwrap();
                assert!(sub.target[1] + sub.target[3] <= shell.target[1] + shell.target[3] + 0.5);
                assert_eq!(
                    live_keys(&rt)
                        .iter()
                        .filter(|e| e.text.as_deref() == Some(SUBTITLE))
                        .count(),
                    1,
                    "subtitle shows once"
                );
            }
            assert!(find(&rt, "usage-content").unwrap().target[2] <= CONTENT_MAX_W + 0.5);
        }
    }

    #[test]
    fn desktop_column_matches_vue_and_chart_stacks_per_harness() {
        let mut rt = usage_rt(1280.0, 800.0, AppState::demo());
        // `max-w-[44rem] px-4`: 672px of content.
        let content = find(&rt, "usage-content").unwrap();
        assert!((content.target[2] - CONTENT_MAX_W).abs() < 0.5);
        let summary = find(&rt, "usage-summary").unwrap();
        assert!(
            (summary.target[2] - 672.0).abs() < 0.5,
            "{:?}",
            summary.target
        );

        // The chart is 180px with a legend for each harness and no invented readout.
        let plot = find(&rt, "usage-plot-wrap").unwrap();
        assert!((plot.target[3] - CHART_H).abs() < 0.5);
        for h in ["claude", "codex", "opencode"] {
            assert!(
                find(&rt, &format!("usage-legend-{h}")).is_some(),
                "{h} legend"
            );
        }
        assert!(find(&rt, "usage-readout").is_none());
        assert!(
            live_keys(&rt)
                .iter()
                .all(|e| e.text.as_deref().is_none_or(|t| !t.contains(" over "))),
            "no \"over N days\" line"
        );
        // Day 0 of the demo stacks Claude under Codex, each in its series colour.
        let claude = find(&rt, "usage-seg-0-claude").expect("claude segment");
        let codex = find(&rt, "usage-seg-0-codex").expect("codex segment");
        assert!(codex.target[1] + codex.target[3] <= claude.target[1] + 0.5);
        assert_eq!(claude.fill, series_color("claude"));
        assert_eq!(codex.fill, series_color("codex"));

        // Hovering a day shows its card with per-harness figures and a total.
        rt.update(|s, _| s.usage.hovered_day = Some(3));
        settle(&mut rt);
        assert!(find(&rt, "usage-tooltip").is_some());

        // Quota card headers are text only, and list rows bleed 8px like `-mx-2`.
        let card = find(&rt, "quota-card-claude").unwrap();
        let row = find(&rt, "usage-model-0").unwrap();
        assert!(
            (row.target[0] - (content.target[0] + 8.0)).abs() < 0.5,
            "{:?}",
            row.target
        );
        assert!(card.target[2] > 0.0);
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
    fn plan_values_follow_saved_prices_currency_and_rate() {
        assert_eq!(super::money(90.0, "GBP"), "£90");
        assert_eq!(super::money(90.5, "GBP"), "£90.50");
        assert_eq!(super::money(1_234.0, "EUR"), "€1,234");
        assert_eq!(super::money(42.5, "USD"), "$42.50");

        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut s = AppState::demo();
            let plan = &mut s.usage.summary.as_mut().unwrap().plans[0];
            plan.currency = "GBP".into();
            plan.monthly_price = Some(90.5);
            plan.value_per_point_usd = Some(6.4);
            plan.weekly_capacity_usd = Some(640.0);
            plan.monthly_capacity = Some(2_120.0);
            plan.value_per_unit = Some(23.5);
            plan.unused_at_last_reset = Some(patterm_protocol::usage::UnusedAtReset {
                percent: 65.0,
                value: Some(12.5),
            });
            let mut rt = usage_rt(vw, vh, s);
            let texts = |rt: &Runtime<AppState>| -> Vec<String> {
                rt.elements()
                    .into_iter()
                    .filter(|e| !e.exiting)
                    .filter_map(|e| e.text)
                    .collect()
            };
            let shown = texts(&rt);
            assert!(shown.iter().any(|t| t == "£90.50 a month"), "{shown:?}");
            assert!(shown.iter().any(|t| t == "Unused at last reset"), "{shown:?}");
            assert!(shown.iter().any(|t| t == "65% £12.50"), "{shown:?}");
            assert!(!shown.iter().any(|t| t.starts_with("Add the plan's price")));

            rt.update(|st, _| {
                let plan = &mut st.usage.summary.as_mut().unwrap().plans[0];
                plan.monthly_price = None;
            });
            settle(&mut rt);
            let shown = texts(&rt);
            assert!(
                shown
                    .iter()
                    .any(|t| t == "Add the plan's price in Settings › Usage to compare it with what you pay."),
                "{shown:?}"
            );
            assert!(!shown.iter().any(|t| t.contains("a month")));
            let plan = find(&rt, "usage-plan-value").expect("plan values stay visible");
            let [x, _, w, _] = plan.target;
            assert!(x >= -0.5 && x + w <= vw + 0.5, "{:?} escapes {vw}", plan.target);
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

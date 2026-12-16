//! Sandboxed `@rune/ui` (`rune-psychoscript`) figure hosts with custom `rune-kit` host nodes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rune::{Cx, El, Tx, col, text};
use rune_kit::{Badge, BadgeVariant, BarChart};
use rune_psychoscript::{
    Data, HostNode, Metrics, Palette, Script, ScriptOptions, Sources, Val, default_palette,
};
use serde_json::Value;

use crate::theme;

const DEMO_FIGURE_JS: &str = include_str!("demo_figure.js");

#[derive(Clone, Debug)]
pub struct FigureAnswer {
    pub id: String,
    pub label: String,
    pub value: Value,
}

pub struct FigureHost {
    script: Script,
    answers: Rc<RefCell<Vec<FigureAnswer>>>,
    title: String,
}

impl FigureHost {
    pub fn demo() -> Self {
        Self::from_source("Architecture Figure", DEMO_FIGURE_JS)
    }

    pub fn from_source(title: &str, js: &str) -> Self {
        let answers = Rc::new(RefCell::new(Vec::new()));
        let answers_sink = answers.clone();
        let options = host_options()
            .setup(move |host| {
                let sink = answers_sink.clone();
                let ctx = host.ctx();
                let patterm_mod = ctx.new_object(1);
                let answer_fn = ctx.new_local_fn("answer", move |ctx, args| {
                    let id = ctx.as_str(args.get(0)).unwrap_or_default();
                    let label = ctx.as_str(args.get(1)).unwrap_or_else(|| id.clone());
                    let value = Data::from_val(ctx, args.get(2)).to_json();
                    sink.borrow_mut().push(FigureAnswer { id, label, value });
                    Ok(Val::bool(true))
                });
                ctx.obj_set_str(patterm_mod, "answer", answer_fn);
                host.register_module("patterm", patterm_mod);
                Ok(())
            });
        let script = Script::with_options(title, sources(js), options);
        Self {
            script,
            answers,
            title: title.to_owned(),
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn set_waker(&self, waker: rune::Waker) {
        self.script.set_waker(waker);
    }

    pub fn poll(&self, now: f64, tx: &mut Tx) -> bool {
        self.script.poll(now, tx)
    }

    pub fn view<S: 'static>(&self, cx: &Cx<S>) -> El {
        self.script.view(cx)
    }

    pub fn metrics(&self) -> Metrics {
        self.script.metrics()
    }

    pub fn error(&self) -> Option<String> {
        self.script.error().map(|e| e.message)
    }

    pub fn answers(&self) -> Vec<FigureAnswer> {
        self.answers.borrow().clone()
    }

    pub fn clear_answers(&self) {
        self.answers.borrow_mut().clear();
    }

    pub fn reload_demo(&self) {
        self.answers.borrow_mut().clear();
        let _ = self.script.reload(sources(DEMO_FIGURE_JS));
    }
}

/// One pick a native `patterm.answer(...)` call sent from a figure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FigureAnswerPick {
    pub item: Option<String>,
    pub label: String,
    pub value: String,
}

/// A native figure's pending answer, staged by the host for explicit
/// confirmation before it can be sent as a user prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FigureAnswerRequest {
    pub id: String,
    pub picks: Vec<FigureAnswerPick>,
}

#[derive(Default)]
struct NativeBridge {
    answers: HashMap<String, String>,
    can_answer: bool,
    pending: Vec<FigureAnswerRequest>,
}

/// A sandboxed native figure rendered from agent-authored PsychoScript.
pub struct NativeFigureHost {
    /// Cancelling suppresses all requests from this VM until the next press inside it.
    pub(crate) dismissed: std::cell::Cell<bool>,
    script: Script,
    title: String,
    source: String,
    bridge: Rc<RefCell<NativeBridge>>,
}

impl NativeFigureHost {
    pub fn new(
        title: &str,
        script_source: &str,
        data: &Value,
        source_text: String,
        answers: HashMap<String, String>,
        can_answer: bool,
    ) -> Self {
        let bridge = Rc::new(RefCell::new(NativeBridge {
            answers,
            can_answer,
            pending: Vec::new(),
        }));
        let answer_bridge = bridge.clone();
        let answered_bridge = bridge.clone();
        let data = data.clone();
        let options = host_options().setup(move |host| {
            let answer_bridge = answer_bridge.clone();
            let answered_bridge = answered_bridge.clone();
            let data = data.clone();
            let ctx = host.ctx();
            let patterm_mod = ctx.new_object(6);
            let data_val = Data::from_json(&data).to_val(ctx);
            ctx.obj_set_str(patterm_mod, "data", data_val);
            ctx.obj_set_str(patterm_mod, "canAnswer", Val::bool(can_answer));
            let answer_fn = ctx.new_local_fn("answer", move |ctx, args| {
                let id = ctx.as_str(args.get(0)).unwrap_or_default();
                if !valid_figure_id(&id) {
                    return Err(ctx.error("patterm.answer needs a valid figure id"));
                }
                let picks = parse_answer_picks(ctx, args)?;
                {
                    let mut bridge = answer_bridge.borrow_mut();
                    if !bridge.can_answer {
                        return Err(ctx.error("Only the window in control of this agent can answer."));
                    }
                    if bridge.answers.contains_key(&id)
                        || bridge.pending.iter().any(|request| request.id == id)
                    {
                        return Err(ctx.error("Already answered."));
                    }
                    if !bridge.pending.is_empty() {
                        return Err(ctx.error("Patterm is already preparing an answer."));
                    }
                    bridge.pending.push(FigureAnswerRequest { id, picks });
                }
                Ok(Val::bool(true))
            });
            ctx.obj_set_str(patterm_mod, "answer", answer_fn);
            let answered_fn = ctx.new_local_fn("answered", move |ctx, args| {
                let id = ctx.as_str(args.get(0)).unwrap_or_default();
                let found = answered_bridge.borrow().answers.get(&id).cloned();
                Ok(match found {
                    Some(text) => ctx.new_str(&text),
                    None => Val::NULL,
                })
            });
            ctx.obj_set_str(patterm_mod, "answered", answered_fn);
            let noop = ctx.new_local_fn("onChange", |_ctx, _args| Ok(Val::UNDEFINED));
            ctx.obj_set_str(patterm_mod, "onChange", noop);
            host.register_module("patterm", patterm_mod);
            Ok(())
        });
        let script = Script::with_options(title, sources(script_source), options);
        Self {
            script,
            title: title.to_owned(),
            source: source_text,
            dismissed: std::cell::Cell::new(false),
            bridge,
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn set_waker(&self, waker: rune::Waker) {
        self.script.set_waker(waker);
    }

    pub fn poll(&self, now: f64, tx: &mut Tx) -> bool {
        self.script.poll(now, tx)
    }

    pub fn view<S: 'static>(&self, cx: &Cx<S>) -> El {
        self.script.view(cx)
    }

    pub fn error(&self) -> Option<String> {
        self.script.error().map(|error| error.message)
    }

    pub fn take_pending(&self) -> Vec<FigureAnswerRequest> {
        std::mem::take(&mut self.bridge.borrow_mut().pending)
    }
}

fn sources(js: &str) -> Sources {
    let mut sources = Sources::new();
    sources.insert("init.js", js);
    sources
}

fn host_options() -> ScriptOptions {
    let mermaid_node = HostNode::new("mermaid", |args| {
        let p = theme::c();
        let kit = theme::patterm_kit();
        let src = args
            .content()
            .or_else(|| args.string("src"))
            .unwrap_or("")
            .trim();
        if src.is_empty() {
            return Ok(col()
                .padding(12.0)
                .radius(8.0)
                .fill(p.tool_block_bg)
                .border(1.0, p.border_subtle)
                .child(text("Empty mermaid diagram").font(kit.ty.small).color(kit.c.text_muted)));
        }
        let style = theme::patterm_markdown_style(kit);
        let diagram = rune_kit::mermaid::render(src, &style).unwrap_or_else(|| {
            col()
                .padding(12.0)
                .radius(8.0)
                .fill(p.tool_block_bg)
                .border(1.0, p.border_subtle)
                .child(
                    text(src)
                        .font(kit.ty.mono)
                        .color(kit.c.text_weak)
                        .wrap(),
                )
        });
        Ok(diagram)
    })
    .props(|name| matches!(name, "src"));

    let bar_chart_node = HostNode::new("barChart", |args| {
        let kit = theme::patterm_kit();
        let key = args.string("key").unwrap_or("figure-bars").to_owned();
        let unit = args.string("unit").unwrap_or("").to_owned();
        let mut chart = BarChart::new(key);
        if let Some(label) = args.string("label") {
            chart = chart.label(label);
        }
        if args.flag("horizontal") {
            chart = chart.horizontal();
        }
        if !unit.is_empty() {
            chart = chart.format(move |v| format!("{:.0} {}", v, unit));
        }
        if let Some(Data::List(items)) = args.data("bars") {
            for item in items {
                let label = item.get("label").as_str().unwrap_or("Item");
                let value = item.get("value").as_f64().unwrap_or(0.0) as f32;
                chart = chart.bar(label, value);
            }
        }
        Ok(chart.build(kit))
    })
    .props(|name| matches!(name, "bars" | "horizontal" | "label" | "unit"));

    let badge_node = HostNode::new("badge", |args| {
        let kit = theme::patterm_kit();
        let label = args
            .content()
            .or_else(|| args.string("label"))
            .unwrap_or("badge");
        let variant = match args.string("variant").unwrap_or("neutral") {
            "success" => BadgeVariant::Success,
            "warning" => BadgeVariant::Warning,
            "danger" => BadgeVariant::Danger,
            "accent" => BadgeVariant::Accent,
            "subtle" => BadgeVariant::Subtle,
            _ => BadgeVariant::Neutral,
        };
        Ok(Badge::new(label).variant(variant).standard().build(kit))
    })
    .props(|name| matches!(name, "label" | "variant"));

    ScriptOptions::new()
        .palette(patterm_palette())
        .node(mermaid_node)
        .node(bar_chart_node)
        .node(badge_node)
}

/// Figure and answer ids: a letter, digit or `_`, then letters, digits, `_` or `-`, up to 48.
pub fn valid_figure_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 48
        && (bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_')
        && bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_' || *byte == b'-')
}

fn clean_pick_text(value: &Value, max: usize) -> Option<String> {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        return None;
    }
    Some(compact.chars().take(max).collect())
}

fn parse_pick(value: &Value, ctx: &mut rune_psychoscript::HostCtx<'_>) -> Result<FigureAnswerPick, Val> {
    let Some(object) = value.as_object() else {
        return Err(ctx.error("patterm.answer picks need { label, value } objects"));
    };
    let label = object
        .get("label")
        .and_then(|value| clean_pick_text(value, 200))
        .ok_or_else(|| ctx.error("patterm.answer picks need a label"))?;
    let value = object
        .get("value")
        .and_then(|value| clean_pick_text(value, 200))
        .ok_or_else(|| ctx.error("patterm.answer picks need a value"))?;
    let item = match object.get("item") {
        None => None,
        Some(raw) => Some(
            clean_pick_text(raw, 120)
                .ok_or_else(|| ctx.error("patterm.answer item must be a non-empty string or number"))?,
        ),
    };
    Ok(FigureAnswerPick { item, label, value })
}

fn parse_answer_picks(
    ctx: &mut rune_psychoscript::HostCtx<'_>,
    args: rune_psychoscript::DirectArgs<'_>,
) -> Result<Vec<FigureAnswerPick>, Val> {
    // Three-argument shorthand: patterm.answer(id, label, value), kept for
    // simple scripts and the old demo.
    if args.len() >= 3 {
        let label = args
            .get(1)
            .to_json_value(ctx)
            .and_then(|value| clean_pick_text(&value, 200))
            .ok_or_else(|| ctx.error("patterm.answer picks need a label"))?;
        let value = args
            .get(2)
            .to_json_value(ctx)
            .and_then(|value| match value {
                Value::String(_) | Value::Number(_) => clean_pick_text(&value, 200),
                other => Some(other.to_string().chars().take(200).collect()),
            })
            .ok_or_else(|| ctx.error("patterm.answer picks need a value"))?;
        return Ok(vec![FigureAnswerPick {
            item: None,
            label,
            value,
        }]);
    }
    let raw = Data::from_val(ctx, args.get(1)).to_json();
    let picks = match raw {
        Value::Object(_) => vec![parse_pick(&raw, ctx)?],
        Value::Array(items) if !items.is_empty() && items.len() <= 50 => items
            .iter()
            .map(|item| parse_pick(item, ctx))
            .collect::<Result<Vec<_>, _>>()?,
        _ => {
            return Err(ctx.error(
                "patterm.answer needs an id and { label, value } picks (or an array of up to 50)",
            ));
        }
    };
    Ok(picks)
}

trait ValJson {
    fn to_json_value(self, ctx: &mut rune_psychoscript::HostCtx<'_>) -> Option<Value>;
}

impl ValJson for Val {
    fn to_json_value(self, ctx: &mut rune_psychoscript::HostCtx<'_>) -> Option<Value> {
        let value = Data::from_val(ctx, self).to_json();
        (!value.is_null()).then_some(value)
    }
}

fn patterm_palette() -> Palette {
    let base = default_palette();
    Rc::new(move |name, dark| {
        let p = theme::c();
        Some(match name {
            "bg" => p.surface,
            "card" => p.composer_bg,
            "card-border" => p.border_subtle,
            "text" => p.primary,
            "text-secondary" => p.text_muted,
            "separator" => p.border_shell,
            "hover" => p.row_hover,
            "press" => p.row_active,
            "control-off" => p.muted,
            "control-track" => p.border_strong,
            "indicator" => p.accent_blue,
            "accent" => p.accent_blue,
            "success" => p.success,
            "warning" => p.warning,
            "danger" => p.danger,
            _ => return base(name, dark),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_figure_compiles_and_renders_cleanly() {
        let host = FigureHost::demo();
        assert!(host.error().is_none(), "script start error: {:?}", host.error());
        let _el = host.script.render_uncached::<()>("render", true);
        assert!(host.error().is_none(), "script render error: {:?}", host.error());
    }

    #[test]
    fn native_figure_exposes_data_and_answers_inside_the_sandbox() {
        let script = r#"
const ui = require("@rune/ui");
const patterm = require("patterm");
module.exports = {
  render() {
    return ui.col({ key: "figure-root" }, [
      ui.text(`value=${patterm.data && patterm.data.value} answered=${patterm.answered("q1") || "none"} can=${patterm.canAnswer}`),
      ui.row({ key: "pick", onPress() { patterm.answer("q1", { label: "Yes", value: "yes" }); } }, ["Pick"]),
    ]);
  },
};
"#;
        let host = NativeFigureHost::new(
            "Native test",
            script,
            &serde_json::json!({ "value": 7 }),
            script.to_owned(),
            HashMap::from([("q1".to_owned(), "Answer to q1: Old (old)".to_owned())]),
            true,
        );
        assert!(host.error().is_none(), "script start error: {:?}", host.error());
        let _el = host.script.render_uncached::<()>("render", true);
        assert!(host.error().is_none(), "script render error: {:?}", host.error());
        assert!(valid_figure_id("fig_1"));
        assert!(!valid_figure_id("bad/id"));
    }
}

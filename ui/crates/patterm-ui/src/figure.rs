//! Sandboxed `@rune/ui` (`rune-psychoscript`) figure host with custom `rune-kit` host nodes.

use std::cell::RefCell;
use std::rc::Rc;

use rune::{Cx, El, Tx, col, text};
use rune_kit::{Badge, BadgeVariant, BarChart, MarkdownStyle};
use rune_psychoscript::{Data, HostNode, Metrics, Palette, Script, ScriptOptions, Sources, default_palette};
use serde_json::Value;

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

        let mermaid_node = HostNode::new("mermaid", |args| {
            let dark = args.dark();
            let kit = rune_theme_opencode::kit(dark);
            let src = args
                .content()
                .or_else(|| args.string("src"))
                .unwrap_or("")
                .trim();
            if src.is_empty() {
                return Ok(col()
                    .padding(12.0)
                    .radius(8.0)
                    .fill(kit.c.layer_02)
                    .border(1.0, kit.c.border_weak)
                    .child(text("Empty mermaid diagram").font(kit.ty.small).color(kit.c.text_muted)));
            }
            let style = MarkdownStyle::from_kit(kit);
            let diagram = rune_kit::mermaid::render(src, &style).unwrap_or_else(|| {
                col()
                    .padding(12.0)
                    .radius(8.0)
                    .fill(kit.c.layer_02)
                    .border(1.0, kit.c.border_weak)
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
            let dark = args.dark();
            let kit = rune_theme_opencode::kit(dark);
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
            let dark = args.dark();
            let kit = rune_theme_opencode::kit(dark);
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

        let mut sources = Sources::new();
        sources.insert("init.js", js);

        let options = ScriptOptions::new()
            .palette(opencode_palette())
            .node(mermaid_node)
            .node(bar_chart_node)
            .node(badge_node)
            .setup(move |host| {
                let sink = answers_sink.clone();
                let ctx = host.ctx();
                let patterm_mod = ctx.new_object(1);
                let answer_fn = ctx.new_local_fn("answer", move |ctx, args| {
                    let id = ctx.as_str(args.get(0)).unwrap_or_default();
                    let label = ctx.as_str(args.get(1)).unwrap_or_else(|| id.clone());
                    let value = Data::from_val(ctx, args.get(2)).to_json();
                    sink.borrow_mut().push(FigureAnswer { id, label, value });
                    Ok(rune_psychoscript::Val::Bool(true))
                });
                ctx.obj_set_str(patterm_mod, "answer", answer_fn);
                host.register_module("patterm", patterm_mod);
                Ok(())
            });

        let script = Script::with_options(title, sources, options);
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
        let mut sources = Sources::new();
        sources.insert("init.js", DEMO_FIGURE_JS);
        let _ = self.script.reload(sources);
    }
}

fn opencode_palette() -> Palette {
    let base = default_palette();
    Rc::new(move |name, dark| {
        let kit = rune_theme_opencode::kit(dark);
        Some(match name {
            "bg" => kit.c.bg_base,
            "card" => kit.c.layer_01,
            "card-border" => kit.c.border_weak,
            "text" => kit.c.text_base,
            "text-secondary" => kit.c.text_muted,
            "separator" => kit.c.border_weak,
            "hover" => kit.c.hover,
            "press" => kit.c.pressed,
            "control-off" => kit.c.layer_02,
            "control-track" => kit.c.border_base,
            "indicator" => kit.c.bg_accent,
            "accent" => kit.c.bg_accent,
            "success" => kit.c.success.fg,
            "warning" => kit.c.warning.fg,
            "danger" => kit.c.danger.fg,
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
}

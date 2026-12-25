//! Native figures: `figure_render`, and the saved templates it can fill. The
//! HTML tools before them are retired, and only say what replaced them.
//!
//! Their input schemas are written out as the TypeScript server's were:
//! types only, with the limits checked after, so each mistake gets its own
//! message.

use std::borrow::Cow;

use patterm_protocol::changes::ChangeTopic;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::app::App;
use crate::browser::preview;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::figures::{
    self, MAX_HTML_CHARS, TEMPLATE_NAME, TEMPLATE_NAME_MESSAGE, native, native_templates, page,
    templates,
};
use crate::mcp::{Availability, Call, Caller, Registry};

const LAYOUT_GUIDE: &str = "The page sits inside the reply, on the transcript background: no page background, no outer padding, no card or title banner (the title is shown for you), and fluid width (the column is 320 to 900 px). The frame grows to fit the page, so give charts a fixed pixel height and never size anything to the viewport: no vh units, window.innerHeight, or height:100% on html or body. Never set preserveAspectRatio=\"none\": it stretches text. Size SVG to its width (redraw on resize) and keep labels inside it. Boxes that need their own surface use var(--muted) or a 1px var(--border) with border-radius var(--radius) and 16px padding. Keep text 13 to 14 px; use muted text, not colour, for secondary detail.";
const THEME_GUIDE: &str = "Theme variables are set on :root: --background, --foreground, --card, --popover, --muted, --muted-foreground, --border, --primary, --primary-foreground, --accent, --success, --warning, --destructive, --chart-1, --chart-2, --chart-3, --chart-4, --chart-5, --chart-6, --radius, --font-sans, --font-mono. Use --chart-1..6 for series in order, --success/--warning/--destructive only for good/warn/bad meaning, --accent for one highlight. Tables, links and code already follow the theme.";
const BRIDGE_GUIDE: &str = "To ask the user, call patterm.answer(id, { label, value }) (or an array of { item, label, value }) in the handler of their click; it sends at once, and only during a click or key press in the page. The pick reaches you as \"Answer to <id>: <label> (<value>)\", so end your turn to wait. The promise rejects if it was not sent. patterm.answered(id) gives the earlier answer text or null and patterm.canAnswer says whether this window may answer; patterm.onChange(fn) runs when either changes. Clicked http(s) links open in the browser once the user confirms.";
const NATIVE_GUIDE: &str = "A native figure's `script` is a PsychoScript CommonJS module for Rune's sandboxed `@rune/ui` VM: start with `const ui = require(\"@rune/ui\"); const patterm = require(\"patterm\");` and `module.exports = { render(view) { return ui.col({ pad: 12, gap: 8 }, [...]); } };`. Use @rune/ui layout/text props; host nodes `ui.mermaid({ src })`, `ui.barChart({ bars: [{ label, value }], horizontal, unit, label })` and `ui.badge({ label, variant })` are available. There is no HTML, DOM, network or file access; never send HTML. The figure sits on the transcript background: no outer card/title banner or page background (the title is shown for you), fluid width (320 to 900 px), keep text 12-14 px, and use muted text for secondary detail.";
const NATIVE_BRIDGE_GUIDE: &str = "With a template, `patterm.data` holds the data it draws; for direct scripts it is null. To ask the user, call `patterm.answer(id, { label, value })` (or an array of `{ item, label, value }`) inside an `onPress` handler; Patterm stages the answer and shows the user its exact message to confirm before sending it as a user message. `patterm.answered(id)` returns the earlier answer text or null and `patterm.canAnswer` says whether this window may answer. The pick reaches you as \"Answer to <id>: <label> (<value>)\", so end your turn to wait.";
/// Agents started before an update still have the HTML tools in their launch
/// text, tool list or conversation.
const NO_HTML: &str = "Patterm no longer shows HTML pages, and nothing was shown. Use figure_render, which draws a native figure from a PsychoScript script; read help for figure_render first.";
const NO_HTML_TEMPLATES: &str = "Patterm no longer uses HTML templates. Native figures have their own: figure_template_list, figure_template_get and figure_template_publish.";
const MAX_DESCRIPTION_CHARS: usize = 500;

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "html_render",
            "cli.ui",
            // Claude Code cuts tool descriptions at about 2,000 characters, notes included.
            "Show a chart, table, diagram, mockup, or small interactive tool in your reply as an HTML page. It returns ref [patterm_figure:id]; put it on its own line in your reply where the page belongs. Unplaced, it never shows.",
        )
        .usage(&[
            LAYOUT_GUIDE,
            THEME_GUIDE,
            BRIDGE_GUIDE,
            "Do not describe or restate what the page shows.",
            "Or fill a saved template: send template and data instead of html.",
        ])
        .changes(&[])
        .retired(NO_HTML)
        .unavailable(|caller, availability| off(caller, availability, "html_render"))
        .handle(async |call: Call, args: RenderArgs| {
            switched_on(&call.app.db, "html_render").await?;
            figures::render(&call.app, &call.caller, &args.0).await
        });
    registry
        .tool(
            "html_preview",
            "cli.ui",
            "Screenshot an HTML page as html_render would show it, with its height and console output, before you render it. The user never sees a preview.",
        )
        .usage(&["Check a new or changed page once before html_render: fix console errors, overflow, and clipped text. Try width 360 for phones."])
        .changes(&[])
        .retired(NO_HTML)
        .unavailable(|caller, availability| off(caller, availability, "html_preview"))
        .handle(async |call: Call, args: PreviewArgs| {
            switched_on(&call.app.db, "html_preview").await?;
            preview(&call.app, &call.caller, &args.0).await
        });
    registry
        .tool(
            "template_list",
            "cli.ui",
            "List the saved html_render templates: each one's name, latest version, description, and who published it and when.",
        )
        .usage(&["Read one with template_get, then call html_render with template and data instead of html."])
        .reads()
        .retired(NO_HTML_TEMPLATES)
        .unavailable(|caller, availability| off(caller, availability, "template_list"))
        .handle(async |call: Call, ListArgs(_ignored): ListArgs| {
            switched_on(&call.app.db, "template_list").await?;
            Ok(json!({ "templates": templates::list(&call.app.db).await? }))
        });
    registry
        .tool(
            "template_get",
            "cli.ui",
            "Read a saved html_render template's JSON Schema and example data, to fill it with html_render's template and data. The page itself is not returned.",
        )
        .reads()
        .retired(NO_HTML_TEMPLATES)
        .unavailable(|caller, availability| off(caller, availability, "template_get"))
        .handle(async |call: Call, args: GetArgs| {
            switched_on(&call.app.db, "template_get").await?;
            let args = Fields::new("template_get", args.0, &["name", "version"])?;
            let name = args.template_name("name")?;
            let version = args.version("version")?;
            templates::get(&call.app.db, &name, version).await
        });
    registry
        .tool(
            "template_publish",
            "cli.ui",
            "Publish a new version of a saved html_render template: an HTML page, a JSON Schema for its data, and an example. Earlier versions never change, and the user sees every version in Settings with who published it.",
        )
        .usage(&[
            "Publish only templates the user asked for, such as from their own skills. Publishing the same page, schema, example and description as the latest version changes nothing.",
            "Check the page first with html_preview when it is available, using the example in the data block.",
        ])
        .changes(&[ChangeTopic::Settings])
        .retired(NO_HTML_TEMPLATES)
        .unavailable(|caller, _| caller.and_then(|caller| for_bots(caller, "template_publish")))
        .handle(async |call: Call, args: PublishArgs| {
            let args = Fields::new(
                "template_publish",
                args.0,
                &["name", "description", "html", "schema", "example"],
            )?;
            let input = templates::PublishInput {
                name: args.template_name("name")?,
                description: args.description()?,
                html: args.html()?,
                schema: args.args.get("schema").and_then(Value::as_object).cloned().unwrap_or_default(),
                example: args.args.get("example").cloned(),
            };
            templates::publish(&call.app.db, input, &call.caller).await
        });
    registry
        .tool(
            "figure_render",
            "cli.ui",
            "Show a chart, table, diagram, mockup, or small interactive tool in your reply as a native Patterm figure. It returns ref [patterm_figure:id]; put it on its own line in your reply where the page belongs. Unplaced, it never shows.",
        )
        .usage(&[
            NATIVE_GUIDE,
            NATIVE_BRIDGE_GUIDE,
            "Do not describe or restate what the figure shows.",
            "Or fill a saved native template: send template and data instead of script.",
        ])
        .changes(&[])
        .unavailable(|caller, availability| off(caller, availability, "figure_render"))
        .handle(async |call: Call, args: NativeRenderArgs| {
            switched_on(&call.app.db, "figure_render").await?;
            native::render(&call.app, &call.caller, &args.0).await
        });
    registry
        .tool(
            "figure_template_list",
            "cli.ui",
            "List the saved native figure_render templates: each one's name, latest version, description, and who published it and when.",
        )
        .usage(&["Read one with figure_template_get, then call figure_render with template and data instead of script."])
        .reads()
        .unavailable(|caller, availability| off(caller, availability, "figure_template_list"))
        .handle(async |call: Call, ListArgs(_ignored): ListArgs| {
            switched_on(&call.app.db, "figure_template_list").await?;
            Ok(json!({ "templates": native_templates::list(&call.app.db).await? }))
        });
    registry
        .tool(
            "figure_template_get",
            "cli.ui",
            "Read a saved native figure_render template's JSON Schema and example data, to fill it with figure_render's template and data. The page script itself is not returned.",
        )
        .reads()
        .unavailable(|caller, availability| off(caller, availability, "figure_template_get"))
        .handle(async |call: Call, args: GetArgs| {
            switched_on(&call.app.db, "figure_template_get").await?;
            let args = Fields::new("figure_template_get", args.0, &["name", "version"])?;
            let name = args.template_name("name")?;
            let version = args.version("version")?;
            native_templates::get(&call.app.db, &name, version).await
        });
    registry
        .tool(
            "figure_template_publish",
            "cli.ui",
            "Publish a new version of a saved native figure_render template: a PsychoScript page, a JSON Schema for its data, and an example. Earlier versions never change, and the user sees every version in Settings with who published it.",
        )
        .usage(&[
            NATIVE_GUIDE,
            "Publish only templates the user asked for, such as from their own skills. Publishing the same script, schema, example and description as the latest version changes nothing.",
            "With a template, read the data from `patterm.data` (Patterm puts the figure's data there). No HTML or local files.",
        ])
        .changes(&[ChangeTopic::Settings])
        .unavailable(|caller, _| caller.and_then(|caller| for_bots(caller, "figure_template_publish")))
        .handle(async |call: Call, args: NativePublishArgs| {
            let args = Fields::new(
                "figure_template_publish",
                args.0,
                &["name", "description", "script", "schema", "example"],
            )?;
            let input = native_templates::PublishInput {
                name: args.template_name("name")?,
                description: args.description()?,
                script: args.script()?,
                schema: args.args.get("schema").and_then(Value::as_object).cloned().unwrap_or_default(),
                example: args.args.get("example").cloned(),
            };
            native_templates::publish(&call.app.db, input, &call.caller).await
        });
}

/// Why a figure tool is off for an agent: it is a bot, or the owner turned
/// figures off. A catalogue listed without an identity still shows it, as
/// in TypeScript.
fn off(caller: Option<&Caller>, _availability: &Availability, tool: &str) -> Option<String> {
    let caller = caller?;
    for_bots(caller, tool).or_else(|| figures::switched_off().then(|| turned_off(tool)))
}

/// Bots, the assistant among them, answer in chat text: figures are for
/// project agents.
fn for_bots(caller: &Caller, tool: &str) -> Option<String> {
    (caller.is_bot() || caller.is_assistant())
        .then(|| format!("{tool} is not available to bots. Answer in text instead."))
}

fn turned_off(tool: &str) -> String {
    format!("{tool} is turned off in Patterm settings. Answer in text instead.")
}

/// Reads the switch before a figure tool runs, so a change made elsewhere
/// is seen by the next call.
async fn switched_on(db: &Database, tool: &str) -> AppResult<()> {
    if figures::enabled(db).await? {
        Ok(())
    } else {
        Err(AppError::refused(turned_off(tool)))
    }
}

/// A tool's arguments as an object, checked field by field.
struct Fields {
    tool: &'static str,
    args: Map<String, Value>,
}

impl Fields {
    fn new(tool: &'static str, args: Map<String, Value>, accepted: &[&str]) -> AppResult<Self> {
        if let Some(unknown) = args.keys().find(|key| !accepted.contains(&key.as_str())) {
            return Err(AppError::refused(format!(
                "invalid arguments for {tool}: {unknown} is not an accepted argument"
            )));
        }
        Ok(Self { tool, args })
    }

    fn invalid(&self, field: &str, problem: &str) -> AppError {
        AppError::refused(format!(
            "invalid arguments for {}: {field} {problem}",
            self.tool
        ))
    }

    fn text(&self, field: &str) -> &str {
        self.args
            .get(field)
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    fn template_name(&self, field: &str) -> AppResult<String> {
        let name = self.text(field);
        if name.encode_utf16().count() > 120 {
            return Err(self.invalid(field, "must be at most 120 characters"));
        }
        if !TEMPLATE_NAME.is_match(name) {
            return Err(self.invalid(field, &format!("must {TEMPLATE_NAME_MESSAGE}")));
        }
        Ok(name.to_owned())
    }

    fn version(&self, field: &str) -> AppResult<Option<i64>> {
        let Some(version) = self.args.get(field).and_then(Value::as_f64) else {
            return Ok(None);
        };
        if version < 1.0 {
            return Err(self.invalid(field, "must be at least 1"));
        }
        Ok(Some(version as i64))
    }

    fn description(&self) -> AppResult<String> {
        let description = crate::util::js_trim(self.text("description"));
        if description.encode_utf16().count() > MAX_DESCRIPTION_CHARS {
            return Err(self.invalid(
                "description",
                &format!("must be at most {MAX_DESCRIPTION_CHARS} characters"),
            ));
        }
        Ok(description.to_owned())
    }

    fn html(&self) -> AppResult<String> {
        let html = self.text("html");
        if html.is_empty() {
            return Err(self.invalid("html", "is empty: send the page as html"));
        }
        if html.encode_utf16().count() > MAX_HTML_CHARS {
            return Err(self.invalid(
                "html",
                &format!("is too long: keep the page under {MAX_HTML_CHARS} characters"),
            ));
        }
        Ok(html.to_owned())
    }

    fn script(&self) -> AppResult<String> {
        let script = self.text("script");
        if script.is_empty() {
            return Err(self.invalid("script", "is empty: send the figure as script"));
        }
        let max = native::MAX_SCRIPT_CHARS;
        if script.encode_utf16().count() > max {
            return Err(self.invalid(
                "script",
                &format!("is too long: keep the script under {max} characters"),
            ));
        }
        Ok(script.to_owned())
    }
}

/// Arguments as an object, under a schema written out as TypeScript's was.
macro_rules! loose_arguments {
    ($name:ident, $schema:tt) => {
        #[derive(Deserialize)]
        #[serde(transparent)]
        struct $name(Map<String, Value>);

        impl JsonSchema for $name {
            fn schema_name() -> Cow<'static, str> {
                stringify!($name).into()
            }

            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                json_schema!($schema)
            }
        }
    };
}

loose_arguments!(RenderArgs, {
    "type": "object",
    "required": ["title"],
    "properties": {
        "id": { "type": "string", "description": "Reuse an id to replace that page everywhere it appears." },
        "title": { "type": "string", "description": "Shown above the page; do not repeat it inside." },
        "html": {
            "type": "string",
            "description": "A complete, self-contained HTML document, up to 512000 characters. Inline <style> and <script>; CDN scripts load. Local images in <img src> or CSS url(), and local MP4 (H.264) or WebM videos in <video src> or <source src> (up to 100 MB each; add controls), must be in your working directory."
        },
        "template": { "type": "string", "description": "A saved template to fill instead of sending html, such as status-cards/verdict. template_list shows them." },
        "data": { "description": "With template: the data it draws, checked against its schema (template_get)." },
        "version": { "type": "integer", "description": "With template: the version to use. Defaults to the latest." },
        "height": { "type": "integer", "description": "Initial height in px (80-2000); the frame then follows the page." }
    }
});

loose_arguments!(NativeRenderArgs, {
    "type": "object",
    "required": ["title"],
    "properties": {
        "id": { "type": "string", "description": "Reuse an id to replace that page everywhere it appears." },
        "title": { "type": "string", "description": "Shown above the figure; do not repeat it inside." },
        "script": {
            "type": "string",
            "description": "A self-contained PsychoScript module for the sandboxed @rune/ui VM, up to 512000 characters, exporting { render(view) }. Use require(\"@rune/ui\") and require(\"patterm\"); no HTML, DOM, network or files."
        },
        "template": { "type": "string", "description": "A saved native template to fill instead of sending script, such as status-cards/verdict. figure_template_list shows them." },
        "data": { "description": "With template: the data it draws, checked against its schema (figure_template_get) and available as patterm.data." },
        "version": { "type": "integer", "description": "With template: the version to use. Defaults to the latest." },
        "height": { "type": "integer", "description": "Initial height in px (80-2000); the figure then follows its content." }
    }
});

loose_arguments!(NativePublishArgs, {
    "type": "object",
    "required": ["name", "script", "schema", "example"],
    "properties": {
        "name": { "type": "string", "description": "Lowercase words and -, in parts split by /, such as status-cards/verdict." },
        "description": { "type": "string", "description": "What the template shows and when to use it, up to 500 characters." },
        "script": {
            "type": "string",
            "description": "The PsychoScript page, up to 512000 characters, exporting { render(view) } for the sandboxed @rune/ui VM. With a template, read the data from patterm.data. No HTML, DOM, network or local files."
        },
        "schema": { "type": "object", "description": "A JSON Schema (draft-07 by default; 2019-09 and 2020-12 by $schema) the data must match." },
        "example": { "description": "Example data. It must match the schema; figure_template_get shows it to agents." }
    }
});

loose_arguments!(PreviewArgs, {
    "type": "object",
    "required": ["html"],
    "properties": {
        "html": {
            "type": "string",
            "description": "A complete, self-contained HTML document, up to 512000 characters. Inline <style> and <script>; CDN scripts load. Local images in <img src> or CSS url(), and local MP4 (H.264) or WebM videos in <video src> or <source src> (up to 100 MB each; add controls), must be in your working directory."
        },
        "width": { "type": "integer", "description": "Viewport width in px (240-1600, default 728, the reply column)." }
    }
});

loose_arguments!(ListArgs, { "type": "object", "properties": {} });

loose_arguments!(GetArgs, {
    "type": "object",
    "required": ["name"],
    "properties": {
        "name": { "type": "string", "description": "The template, such as status-cards/verdict." },
        "version": { "type": "integer", "description": "A version to read. Defaults to the latest." }
    }
});

loose_arguments!(PublishArgs, {
    "type": "object",
    "required": ["name", "html", "schema", "example"],
    "properties": {
        "name": { "type": "string", "description": "Lowercase words and -, in parts split by /, such as status-cards/verdict." },
        "description": { "type": "string", "description": "What the template shows and when to use it, up to 500 characters." },
        "html": {
            "type": "string",
            "description": "The page, up to 512000 characters. It reads its data from the first <script type=\"application/json\" id=\"data\"> (Patterm puts the data there, ahead of any sample in the page) or from patterm.data. No local files."
        },
        "schema": { "type": "object", "description": "A JSON Schema (draft-07 by default; 2019-09 and 2020-12 by $schema) the data must match." },
        "example": { "description": "Example data. It must match the schema; template_get shows it to agents." }
    }
});

/// `html_preview`: shows the agent its page as the user would see it,
/// before it renders it. Local images and videos are stored as
/// `html_render` would store them; nothing else is kept, and the user never
/// sees it.
async fn preview(app: &App, caller: &Caller, args: &Map<String, Value>) -> AppResult<Value> {
    let (min, max, initial) = preview::WIDTH;
    let mut issues = Vec::new();
    let html = args.get("html").and_then(Value::as_str).unwrap_or_default();
    if html.is_empty() {
        issues.push("html: send the page as html".to_owned());
    } else if html.encode_utf16().count() > MAX_HTML_CHARS {
        issues.push(format!(
            "html: keep the page under {MAX_HTML_CHARS} characters"
        ));
    }
    let width = args.get("width").and_then(Value::as_f64);
    if let Some(width) = width {
        if width.fract() != 0.0 {
            issues.push("width: Expected integer, received float".to_owned());
        }
        if width < f64::from(min) {
            issues.push(format!(
                "width: Number must be greater than or equal to {min}"
            ));
        } else if width > f64::from(max) {
            issues.push(format!("width: Number must be less than or equal to {max}"));
        }
    }
    let unknown: Vec<String> = args
        .keys()
        .filter(|key| !["html", "width"].contains(&key.as_str()))
        .map(|key| format!("'{key}'"))
        .collect();
    if !unknown.is_empty() {
        issues.push(format!(
            "input: Unrecognized key(s) in object: {}",
            unknown.join(", ")
        ));
    }
    if !issues.is_empty() {
        issues.truncate(8);
        return Err(AppError::refused(format!(
            "html_preview: {}",
            issues.join("; ")
        )));
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked to be in range"
    )]
    let width = width.map_or(initial, |width| width as u32);
    let local = figures::store_local(&app.figures, caller, html).await?;
    // Figure images live in the transcript image store.
    let directory = crate::transcript_images::directory(&app.config.data_dir);
    let mut urls = Vec::new();
    for (requested, sha256) in &local.images {
        if let Some(image) =
            crate::transcript_images::read(&directory, sha256.as_str().unwrap_or_default()).await
        {
            urls.push((
                requested.clone(),
                format!("data:{};base64,{}", image.mime, image.data),
            ));
        }
    }
    let appearance =
        crate::settings::read::<patterm_protocol::settings::AppearanceSettings>(&app.db).await?;
    let fonts = page::font_css(&appearance, &app.config.renderer_dir.join("figure-fonts")).await;
    let prepared = page::prepare(&page::replace_images(html, &urls), &fonts);
    let drawn = preview::capture(app, prepared, width)
        .await
        .map_err(AppError::refused)?;
    let mut reply = Map::new();
    reply.insert("width".into(), json!(drawn.width));
    reply.insert("contentHeight".into(), json!(drawn.content_height));
    reply.insert("capturedHeight".into(), json!(drawn.captured_height));
    reply.insert("consoleMessages".into(), json!(drawn.console));
    if !local.image_errors.is_empty() {
        reply.insert("missingImages".into(), json!(local.image_errors));
    }
    if !local.video_errors.is_empty() {
        reply.insert("missingVideos".into(), json!(local.video_errors));
    }
    if !local.videos.is_empty() {
        reply.insert(
            "videos".into(),
            json!("Videos are not drawn in previews; a poster image shows in their place."),
        );
    }
    // The MCP shim sends these as image content, not text.
    reply.insert(
        "mcp_images".into(),
        json!([{ "mimeType": "image/png", "data": drawn.png }]),
    );
    Ok(Value::Object(reply))
}

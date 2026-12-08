//! OpenDocument text (.odt): the package's `mimetype` must name a text
//! document, and a password-protected one is refused before its scrambled
//! parts are read. List styles and the outline style give list and heading
//! numbers as LibreOffice shows them; tracked deletions live apart from the
//! body, so the body is the accepted text.

use std::collections::HashMap;

use super::xml::{Event, Tokens, attr, decode};
use super::{Builder, DocumentError, MAX_PART_BYTES, MAX_SMALL_PART_BYTES, Package};

const TEXT: &str = "application/vnd.oasis.opendocument.text";

/// The body text of a .odt package.
pub(super) fn text(package: &mut Package) -> Result<String, DocumentError> {
    let mimetype = package
        .part("mimetype", 256)
        .map_err(|_| DocumentError::NotDocument)?
        .unwrap_or_default();
    let mimetype = mimetype.trim();
    if mimetype != TEXT {
        return Err(
            match mimetype.strip_prefix("application/vnd.oasis.opendocument.") {
                Some(kind) if kind.starts_with("text") => DocumentError::Unsupported(
                    "OpenDocument templates and master documents aren't supported. Save it as an OpenDocument text document (.odt).",
                ),
                Some(_) => DocumentError::Unsupported(
                    "OpenDocument spreadsheets and presentations aren't supported yet. Export it as a PDF.",
                ),
                None => DocumentError::NotDocument,
            },
        );
    }
    let manifest = package
        .part("META-INF/manifest.xml", MAX_SMALL_PART_BYTES)?
        .unwrap_or_default();
    if manifest.contains("encryption-data") {
        return Err(DocumentError::Unsupported(
            "Password-protected OpenDocument files aren't supported. Save it without a password.",
        ));
    }
    let content = package
        .part("content.xml", MAX_PART_BYTES)?
        .ok_or_else(|| package.unreadable("its content part is missing"))?;
    let mut styles = Styles::default();
    if let Some(xml) = package.part("styles.xml", MAX_PART_BYTES)? {
        styles.parse(&xml);
    }
    styles.parse(&content);
    Ok(Body::new(styles).read(&content))
}

// ---------------------------------------------------------------------------
// Styles

/// How one level of a list or of the outline is labelled.
#[derive(Clone, Default)]
struct Level {
    bullet: Option<String>,
    /// Word's names for ODF's `1`, `a`, `A`, `i` and `I`; empty for none.
    format: &'static str,
    prefix: String,
    suffix: String,
    display: usize,
    start: i64,
}

#[derive(Default)]
struct Styles {
    /// List style → its levels, 1 to 10.
    lists: HashMap<String, HashMap<usize, Level>>,
    outline: HashMap<usize, Level>,
    /// Paragraph style → the list style it puts its paragraphs in.
    paragraph_lists: HashMap<String, String>,
    /// Paragraph style → its parent.
    parents: HashMap<String, String>,
}

impl Styles {
    fn parse(&mut self, xml: &str) {
        // The list style being read, or None for the outline style.
        let mut list: Option<Option<String>> = None;
        for event in Tokens::new(xml) {
            match event {
                Event::Start { name, attrs, empty } => {
                    let value = |key| attr(attrs, key).map(|value| value.into_owned());
                    match name {
                        "list-style" if !empty => {
                            list = Some(Some(value("name").unwrap_or_default()))
                        }
                        "outline-style" if !empty => list = Some(None),
                        "list-level-style-number"
                        | "list-level-style-bullet"
                        | "list-level-style-image"
                        | "outline-level-style" => {
                            let (Some(style), Some(level)) = (
                                list.as_ref(),
                                value("level").and_then(|level| level.parse::<usize>().ok()),
                            ) else {
                                continue;
                            };
                            let level_style =
                                if name.ends_with("number") || name.starts_with("outline") {
                                    Level {
                                        bullet: None,
                                        format: match value("num-format").as_deref() {
                                            Some("1") => "decimal",
                                            Some("a") => "lowerLetter",
                                            Some("A") => "upperLetter",
                                            Some("i") => "lowerRoman",
                                            Some("I") => "upperRoman",
                                            _ => "",
                                        },
                                        prefix: value("num-prefix").unwrap_or_default(),
                                        suffix: value("num-suffix").unwrap_or_default(),
                                        display: value("display-levels")
                                            .and_then(|levels| levels.parse().ok())
                                            .unwrap_or(1),
                                        start: value("start-value")
                                            .and_then(|start| start.parse().ok())
                                            .unwrap_or(1),
                                    }
                                } else {
                                    Level {
                                        bullet: Some(
                                            value("bullet-char")
                                                .filter(|bullet| !bullet.trim().is_empty())
                                                .unwrap_or_else(|| "•".to_owned()),
                                        ),
                                        ..Level::default()
                                    }
                                };
                            match style {
                                Some(name) => {
                                    self.lists
                                        .entry(name.clone())
                                        .or_default()
                                        .insert(level, level_style);
                                }
                                None => {
                                    self.outline.insert(level, level_style);
                                }
                            }
                        }
                        "style" => {
                            if let Some(style) = value("name") {
                                if let Some(list) = value("list-style-name") {
                                    self.paragraph_lists.insert(style.clone(), list);
                                }
                                if let Some(parent) = value("parent-style-name") {
                                    self.parents.insert(style, parent);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Event::End("list-style" | "outline-style") => list = None,
                _ => {}
            }
        }
    }

    /// The list style a paragraph style puts its paragraphs in.
    fn paragraph_list(&self, style: &str) -> Option<&str> {
        let mut next = Some(style);
        for _ in 0..16 {
            let style = next?;
            if let Some(list) = self.paragraph_lists.get(style) {
                return Some(list);
            }
            next = self.parents.get(style).map(String::as_str);
        }
        None
    }
}

/// A label from `counters` (1-based levels) at `level`.
fn label(
    levels: &HashMap<usize, Level>,
    counters: &[Option<i64>; 11],
    level: usize,
) -> Option<String> {
    let style = levels.get(&level)?;
    if let Some(bullet) = &style.bullet {
        return Some(bullet.clone());
    }
    if style.format.is_empty() {
        return None;
    }
    let first = level + 1 - style.display.clamp(1, level);
    let numbers: Vec<String> = (first..=level)
        .map(|at| {
            let format = levels.get(&at).map_or("decimal", |level| level.format);
            let start = levels.get(&at).map_or(1, |level| level.start);
            super::number(
                counters[at].unwrap_or(start),
                if format.is_empty() { "decimal" } else { format },
            )
        })
        .collect();
    let label = format!("{}{}{}", style.prefix, numbers.join("."), style.suffix);
    let label = label.trim().to_owned();
    (!label.is_empty()).then_some(label)
}

fn count(
    levels: &HashMap<usize, Level>,
    counters: &mut [Option<i64>; 11],
    level: usize,
    start: Option<i64>,
) {
    let first = levels.get(&level).map_or(1, |level| level.start);
    counters[level] =
        Some(start.unwrap_or_else(|| counters[level].map_or(first, |count| count + 1)));
    for deeper in counters.iter_mut().skip(level + 1) {
        *deeper = None;
    }
}

// ---------------------------------------------------------------------------
// The body

/// Elements whose content isn't body text: comments, tracked deletions,
/// footnotes and endnotes, drawing descriptions, forms, and the templates
/// and declarations an index or field is built from.
const SKIPPED: [&str; 9] = [
    "annotation",
    "tracked-changes",
    "note",
    "desc",
    "title",
    "forms",
    "sequence-decls",
    "variable-decls",
    "user-field-decls",
];

/// An open `text:list`.
struct List {
    style: Option<String>,
    /// Whether the current item has had its number: it counts on its first
    /// paragraph, so an item holding only a deeper list doesn't.
    counted: bool,
    /// An item's `text:start-value`.
    start: Option<i64>,
    header: bool,
}

struct Body {
    styles: Styles,
    out: Builder,
    lists: Vec<List>,
    counters: HashMap<String, [Option<i64>; 11]>,
    outline: [Option<i64>; 11],
    /// Each open paragraph: its heading level and its label.
    paragraphs: Vec<(usize, Option<String>)>,
    in_body: bool,
}

impl Body {
    fn new(styles: Styles) -> Self {
        Self {
            styles,
            out: Builder::default(),
            lists: Vec::new(),
            counters: HashMap::new(),
            outline: [None; 11],
            paragraphs: Vec::new(),
            in_body: false,
        }
    }

    fn read(mut self, xml: &str) -> String {
        let mut skip = 0usize;
        for event in Tokens::new(xml) {
            match event {
                Event::Start { name, attrs, empty } => {
                    if skip > 0 {
                        skip += usize::from(!empty);
                        continue;
                    }
                    if name == "text" && !empty {
                        self.in_body = true;
                        continue;
                    }
                    if !self.in_body {
                        continue;
                    }
                    // A cell hidden by a merge still holds its column, but
                    // not its text.
                    if name == "covered-table-cell" {
                        self.out.begin_cell();
                    }
                    if SKIPPED.contains(&name)
                        || name == "covered-table-cell"
                        || name.ends_with("-source")
                    {
                        skip = usize::from(!empty);
                        continue;
                    }
                    self.start(name, attrs, empty);
                }
                Event::Text(text) if skip == 0 && self.out.in_paragraph() => {
                    self.text(&decode(text));
                }
                Event::Cdata(text) if skip == 0 && self.out.in_paragraph() => self.text(text),
                Event::End(name) => {
                    if skip > 0 {
                        skip -= 1;
                        continue;
                    }
                    match name {
                        "text" => self.in_body = false,
                        "p" | "h" => self.end_paragraph(),
                        "list" => {
                            self.lists.pop();
                        }
                        "table" => self.out.end_table(),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        while !self.paragraphs.is_empty() {
            self.end_paragraph();
        }
        self.out.finish()
    }

    fn start(&mut self, name: &str, attrs: &str, empty: bool) {
        let value = |key| attr(attrs, key).map(|value| value.into_owned());
        match name {
            "p" | "h" => {
                let heading = if name == "h" {
                    value("outline-level")
                        .and_then(|level| level.parse::<usize>().ok())
                        .unwrap_or(1)
                        .clamp(1, 10)
                } else {
                    0
                };
                let label = self.label(
                    heading,
                    value("style-name"),
                    value("is-list-header").as_deref() == Some("true"),
                );
                self.paragraphs.push((heading, label));
                self.out.begin_paragraph();
                if empty {
                    self.end_paragraph();
                }
            }
            "list" if !empty => {
                let style = value("style-name")
                    .or_else(|| self.lists.last().and_then(|list| list.style.clone()));
                let continues = value("continue-numbering").as_deref() == Some("true")
                    || value("continue-list").is_some();
                if self.lists.is_empty()
                    && !continues
                    && let Some(style) = &style
                {
                    self.counters.remove(style);
                }
                self.lists.push(List {
                    style,
                    counted: true,
                    start: None,
                    header: false,
                });
            }
            "list-item" | "list-header" => {
                if let Some(list) = self.lists.last_mut() {
                    list.counted = false;
                    list.header = name == "list-header";
                    list.start = value("start-value").and_then(|start| start.parse().ok());
                }
            }
            "s" => {
                let spaces = value("c")
                    .and_then(|count| count.parse::<usize>().ok())
                    .unwrap_or(1);
                self.out.push_str(&" ".repeat(spaces.min(1000)));
            }
            "tab" => self.out.push('\t'),
            "line-break" => self.out.push('\n'),
            "table" if !empty => self.out.begin_table(),
            "table-row" if !empty => self.out.begin_row(),
            "table-cell" => {
                self.out.begin_cell();
            }
            _ => {}
        }
    }

    /// The label a paragraph starting now gets: its list item's number the
    /// first time, or its heading's outline number.
    fn label(
        &mut self,
        heading: usize,
        style: Option<String>,
        list_header: bool,
    ) -> Option<String> {
        let level = self.lists.len().min(10);
        if let Some(list) = self.lists.last_mut()
            && !list.counted
        {
            list.counted = true;
            if list.header {
                return None;
            }
            let style = list.style.clone().or_else(|| {
                style
                    .as_deref()
                    .and_then(|style| self.styles.paragraph_list(style))
                    .map(str::to_owned)
            })?;
            let levels = self.styles.lists.get(&style)?;
            let counters = self.counters.entry(style.clone()).or_insert([None; 11]);
            count(levels, counters, level, list.start);
            return label(levels, counters, level);
        }
        if heading > 0 && self.lists.is_empty() && !list_header {
            count(&self.styles.outline, &mut self.outline, heading, None);
            return label(&self.styles.outline, &self.outline, heading);
        }
        None
    }

    /// Body text, its whitespace collapsed as ODF lays it out: spaces that
    /// matter are `text:s` elements.
    fn text(&mut self, text: &str) {
        let mut collapsed = String::with_capacity(text.len());
        let mut space =
            self.out.current().ends_with([' ', '\n', '\t']) || self.out.current().is_empty();
        for character in text.chars() {
            if matches!(character, ' ' | '\t' | '\r' | '\n') {
                if !space {
                    collapsed.push(' ');
                    space = true;
                }
            } else {
                collapsed.push(character);
                space = false;
            }
        }
        self.out.push_str(&collapsed);
    }

    fn end_paragraph(&mut self) {
        if let Some((heading, label)) = self.paragraphs.pop() {
            self.out.end_paragraph(heading, label.as_deref());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::package;
    use super::super::{Format, extract};
    use super::*;

    const NS: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0""#;

    fn odt(content: &str, styles: &str) -> Vec<u8> {
        package(&[
            ("mimetype", TEXT),
            ("META-INF/manifest.xml", "<manifest:manifest/>"),
            (
                "styles.xml",
                &format!("<office:document-styles {NS}>{styles}</office:document-styles>"),
            ),
            (
                "content.xml",
                &format!("<office:document-content {NS}>{content}</office:document-content>"),
            ),
        ])
    }

    #[test]
    fn reads_headings_list_numbers_tables_and_accepted_changes() {
        let styles = r#"<office:styles><text:outline-style style:name="Outline"><text:outline-level-style text:level="1" style:num-format="1" style:num-suffix="."/></text:outline-style>
            <text:list-style style:name="Clauses"><text:list-level-style-number text:level="1" style:num-format="1" style:num-suffix="."/><text:list-level-style-number text:level="2" style:num-format="1" text:display-levels="2"/><text:list-level-style-number text:level="3" style:num-format="a" style:num-prefix="(" style:num-suffix=")"/></text:list-style>
            <text:list-style style:name="Dots"><text:list-level-style-bullet text:level="1" text:bullet-char="•"/></text:list-style></office:styles>"#;
        let content = r#"<office:body><office:text><text:tracked-changes><text:changed-region><text:deletion><text:p>sixty</text:p></text:deletion></text:changed-region></text:tracked-changes>
            <text:h text:outline-level="1">Fees   and payment</text:h>
            <text:list text:style-name="Clauses"><text:list-item><text:p>The fee is £1,200.</text:p>
              <text:list><text:list-item><text:p>Invoices are due in <text:change text:change-id="c1"/>thirty days.</text:p>
                <text:list><text:list-item><text:p>by transfer;<text:s text:c="2"/>or</text:p></text:list-item><text:list-item><text:p>by card.<office:annotation><text:p>check</text:p></office:annotation></text:p></text:list-item></text:list>
              </text:list-item></text:list></text:list-item></text:list>
            <table:table><table:table-row><table:table-cell><text:p>Party</text:p></table:table-cell><table:table-cell><text:p>Trading as</text:p></table:table-cell><table:table-cell><text:p>Role</text:p></table:table-cell></table:table-row>
              <table:table-row><table:table-cell table:number-columns-spanned="2"><text:p>Acme | Ltd</text:p></table:table-cell><table:covered-table-cell><text:p>hidden</text:p></table:covered-table-cell><table:table-cell><text:p>Supplier</text:p></table:table-cell></table:table-row></table:table>
            <text:list text:style-name="Dots"><text:list-item><text:p>Signed<text:tab/>here<text:note><text:note-body><text:p>A note</text:p></text:note-body></text:note></text:p></text:list-item></text:list>
            </office:text></office:body>"#;
        assert_eq!(
            extract(&odt(content, styles)),
            Ok((
                Format::Odt,
                "# 1. Fees and payment\n1. The fee is £1,200.\n1.1 Invoices are due in thirty days.\n(a) by transfer;  or\n(b) by card.\n\n| Party | Trading as | Role |\n| Acme \\| Ltd |  | Supplier |\n\n• Signed\there"
                    .to_owned()
            ))
        );
    }

    #[test]
    fn refuses_other_opendocument_files_and_passwords() {
        let ods = package(&[("mimetype", "application/vnd.oasis.opendocument.spreadsheet")]);
        assert!(
            matches!(extract(&ods), Err(DocumentError::Unsupported(message)) if message.starts_with("OpenDocument spreadsheets"))
        );
        let locked = package(&[
            ("mimetype", TEXT),
            (
                "META-INF/manifest.xml",
                "<manifest:file-entry><manifest:encryption-data/></manifest:file-entry>",
            ),
            ("content.xml", "scrambled"),
        ]);
        assert!(
            matches!(extract(&locked), Err(DocumentError::Unsupported(message)) if message.starts_with("Password-protected OpenDocument"))
        );
        let missing = package(&[("mimetype", TEXT)]);
        assert_eq!(
            extract(&missing),
            Err(DocumentError::Unreadable {
                format: Format::Odt,
                reason: "its content part is missing"
            })
        );
    }
}

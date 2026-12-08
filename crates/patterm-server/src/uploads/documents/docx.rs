//! Word documents (.docx): the package must declare a Word document's main
//! part. Paragraph styles give headings and, through `basedOn`, list
//! numbering; numbering definitions give clause numbers as Word shows them.

use std::borrow::Cow;
use std::collections::HashMap;

use super::xml::{Event, Tokens, attr, decode};
use super::{Builder, DocumentError, MAX_PART_BYTES, MAX_SMALL_PART_BYTES, Package};

pub(super) const MAIN: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
const NUMBERING: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml";
const STYLES: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml";

/// The body text of a .docx package.
pub(super) fn text(package: &mut Package) -> Result<String, DocumentError> {
    let types = package
        .part("[Content_Types].xml", MAX_SMALL_PART_BYTES)
        .map_err(|_| DocumentError::NotDocument)?
        .ok_or(DocumentError::NotDocument)?;
    let overrides = content_types(&types);
    let part = |wanted: &str| {
        overrides
            .iter()
            .find(|(_, kind)| kind == wanted)
            .map(|(name, _)| name.trim_start_matches('/').to_owned())
    };
    let Some(main) = part(MAIN) else {
        return Err(other_office(&overrides));
    };
    let document = package
        .part(&main, MAX_PART_BYTES)?
        .ok_or_else(|| package.unreadable("its document part is missing"))?;
    let styles = match part(STYLES) {
        Some(name) => package
            .part(&name, MAX_PART_BYTES)?
            .map(|xml| Styles::parse(&xml))
            .unwrap_or_default(),
        None => Styles::default(),
    };
    let numbering = match part(NUMBERING) {
        Some(name) => package
            .part(&name, MAX_PART_BYTES)?
            .map(|xml| Numbering::parse(&xml))
            .unwrap_or_default(),
        None => Numbering::default(),
    };
    Ok(Body::new(&styles, numbering).read(&document))
}

/// Why an Office package without a Word document's main part is refused.
fn other_office(overrides: &[(String, String)]) -> DocumentError {
    let main = |words: &[&str]| {
        overrides.iter().any(|(_, kind)| {
            kind.ends_with(".main+xml") && words.iter().any(|word| kind.contains(word))
        })
    };
    if main(&["wordprocessingml", "ms-word"]) {
        DocumentError::Unsupported(
            "Macro-enabled Word documents and Word templates aren't supported. Save it as a Word document (.docx).",
        )
    } else if main(&[
        "spreadsheetml",
        "presentationml",
        "ms-excel",
        "ms-powerpoint",
    ]) {
        DocumentError::Unsupported(
            "Excel workbooks and PowerPoint presentations aren't supported yet. Export it as a PDF.",
        )
    } else {
        DocumentError::NotDocument
    }
}

fn content_types(xml: &str) -> Vec<(String, String)> {
    Tokens::new(xml)
        .filter_map(|event| match event {
            Event::Start {
                name: "Override",
                attrs,
                ..
            } => Some((
                attr(attrs, "PartName")?.into_owned(),
                attr(attrs, "ContentType")?.into_owned(),
            )),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Styles and numbering

#[derive(Default)]
struct Style {
    name: String,
    based_on: Option<String>,
    num_id: Option<String>,
    ilvl: Option<u8>,
}

#[derive(Default)]
struct Styles(HashMap<String, Style>);

impl Styles {
    fn parse(xml: &str) -> Self {
        let mut styles = HashMap::new();
        let mut current: Option<(String, Style)> = None;
        for event in Tokens::new(xml) {
            match event {
                Event::Start {
                    name: "style",
                    attrs,
                    empty,
                } => {
                    if let Some(id) = attr(attrs, "styleId") {
                        let style = (id.into_owned(), Style::default());
                        if empty {
                            styles.insert(style.0, style.1);
                        } else {
                            current = Some(style);
                        }
                    }
                }
                Event::Start { name, attrs, .. } => {
                    if let Some((_, style)) = current.as_mut() {
                        let value = attr(attrs, "val").map(Cow::into_owned);
                        match name {
                            "name" => style.name = value.unwrap_or_default().to_lowercase(),
                            "basedOn" => style.based_on = value,
                            "numId" => style.num_id = value,
                            "ilvl" => style.ilvl = value.and_then(|value| value.parse().ok()),
                            _ => {}
                        }
                    }
                }
                Event::End("style") => {
                    if let Some((id, style)) = current.take() {
                        styles.insert(id, style);
                    }
                }
                _ => {}
            }
        }
        Self(styles)
    }

    /// Heading level: 1 for a title, N for "heading N".
    fn heading(&self, id: &str) -> Option<usize> {
        let name = self
            .0
            .get(id)
            .map_or_else(|| id.to_lowercase(), |style| style.name.clone());
        if name == "title" {
            return Some(1);
        }
        let level = name.strip_prefix("heading")?.trim().parse::<usize>().ok()?;
        (1..=9).contains(&level).then_some(level)
    }

    /// The list a paragraph style puts its paragraphs in, through `basedOn`.
    fn numbering(&self, id: &str) -> (Option<String>, Option<u8>) {
        let (mut num_id, mut ilvl) = (None, None);
        let mut next = Some(id.to_owned());
        for _ in 0..16 {
            let Some(style) = next.as_deref().and_then(|id| self.0.get(id)) else {
                break;
            };
            num_id = num_id.or_else(|| style.num_id.clone());
            ilvl = ilvl.or(style.ilvl);
            next = style.based_on.clone();
        }
        (num_id, ilvl)
    }
}

#[derive(Clone, Default)]
struct Level {
    start: Option<i64>,
    format: String,
    text: String,
}

#[derive(Default)]
struct Numbering {
    abstracts: HashMap<String, HashMap<u8, Level>>,
    /// numId → its abstract numbering and any per-level start overrides.
    nums: HashMap<String, (String, HashMap<u8, i64>)>,
    /// Counters per list; lists sharing an abstract numbering share them
    /// unless they restart it.
    counters: HashMap<String, [Option<i64>; 9]>,
}

impl Numbering {
    fn parse(xml: &str) -> Self {
        let mut numbering = Self::default();
        let mut abstract_id: Option<String> = None;
        let mut level: Option<(u8, Level)> = None;
        let mut num: Option<(String, String, HashMap<u8, i64>)> = None;
        let mut override_level: Option<u8> = None;
        for event in Tokens::new(xml) {
            match event {
                Event::Start { name, attrs, empty } => {
                    let value = |key| attr(attrs, key).map(Cow::into_owned);
                    match name {
                        "abstractNum" if !empty => abstract_id = value("abstractNumId"),
                        "lvl" if !empty && num.is_none() => {
                            level = value("ilvl")
                                .and_then(|ilvl| ilvl.parse().ok())
                                .map(|ilvl| (ilvl, Level::default()));
                        }
                        "start" => {
                            if let Some((_, level)) = level.as_mut() {
                                level.start = value("val").and_then(|start| start.parse().ok());
                            }
                        }
                        "numFmt" => {
                            if let Some((_, level)) = level.as_mut() {
                                level.format = value("val").unwrap_or_default();
                            }
                        }
                        "lvlText" => {
                            if let Some((_, level)) = level.as_mut() {
                                level.text = value("val").unwrap_or_default();
                            }
                        }
                        "num" if !empty => {
                            num = value("numId").map(|id| (id, String::new(), HashMap::new()))
                        }
                        "abstractNumId" => {
                            if let Some(num) = num.as_mut() {
                                num.1 = value("val").unwrap_or_default();
                            }
                        }
                        "lvlOverride" => {
                            override_level = value("ilvl").and_then(|ilvl| ilvl.parse().ok())
                        }
                        "startOverride" => {
                            if let (Some(num), Some(ilvl)) = (num.as_mut(), override_level)
                                && let Some(start) =
                                    value("val").and_then(|start| start.parse().ok())
                            {
                                num.2.insert(ilvl, start);
                            }
                        }
                        _ => {}
                    }
                }
                Event::End("lvl") => {
                    if let (Some(id), Some((ilvl, level))) = (abstract_id.as_ref(), level.take()) {
                        numbering
                            .abstracts
                            .entry(id.clone())
                            .or_default()
                            .insert(ilvl, level);
                    }
                }
                Event::End("abstractNum") => abstract_id = None,
                Event::End("num") => {
                    if let Some((id, abstract_id, starts)) = num.take() {
                        numbering.nums.insert(id, (abstract_id, starts));
                    }
                }
                _ => {}
            }
        }
        numbering
    }

    /// The next label in list `num_id` at `ilvl`, such as `4.2.` or `(b)`.
    fn label(&mut self, num_id: &str, ilvl: u8) -> Option<String> {
        let (abstract_id, starts) = self.nums.get(num_id)?;
        let levels = self.abstracts.get(abstract_id)?;
        let ilvl = usize::from(ilvl.min(8));
        let start = |level: usize| {
            let key = level as u8;
            starts
                .get(&key)
                .copied()
                .or_else(|| levels.get(&key).and_then(|level| level.start))
                .unwrap_or(1)
        };
        let key = if starts.is_empty() {
            format!("a{abstract_id}")
        } else {
            format!("n{num_id}")
        };
        let counters = self.counters.entry(key).or_insert([None; 9]);
        counters[ilvl] = Some(counters[ilvl].map_or_else(|| start(ilvl), |count| count + 1));
        for deeper in counters.iter_mut().skip(ilvl + 1) {
            *deeper = None;
        }
        let level = levels.get(&(ilvl as u8))?;
        match level.format.as_str() {
            "none" => return None,
            "bullet" => return Some("•".to_owned()),
            _ => {}
        }
        let mut label = String::new();
        let mut chars = level.text.chars().peekable();
        while let Some(character) = chars.next() {
            if character == '%'
                && let Some(digit) = chars.peek().and_then(|digit| digit.to_digit(10))
                && (1..=9).contains(&digit)
            {
                chars.next();
                let at = digit as usize - 1;
                let count = counters[at].unwrap_or_else(|| start(at));
                let format = levels
                    .get(&(at as u8))
                    .map_or("decimal", |level| level.format.as_str());
                label.push_str(&super::number(count, format));
            } else {
                label.push(character);
            }
        }
        let label = label.trim().to_owned();
        (!label.is_empty()).then_some(label)
    }
}

// ---------------------------------------------------------------------------
// The body

/// What a paragraph's properties say about it.
#[derive(Default)]
struct Paragraph {
    style: Option<String>,
    num_id: Option<String>,
    ilvl: Option<u8>,
}

struct Body<'a> {
    styles: &'a Styles,
    numbering: Numbering,
    out: Builder,
    /// The open paragraphs' properties, beside the builder's text.
    paragraphs: Vec<Paragraph>,
}

/// Elements whose content isn't part of the accepted text: tracked
/// deletions, moved-from text, field codes, paragraph properties from before
/// a tracked change, and the fallback copy of content that also appears in
/// its preferred form.
const SKIPPED: [&str; 6] = [
    "del",
    "moveFrom",
    "delText",
    "instrText",
    "pPrChange",
    "Fallback",
];
/// Property elements: their `tab` is a tab stop, not a tab.
const PROPERTIES: [&str; 7] = ["pPr", "rPr", "sectPr", "tblPr", "trPr", "tcPr", "tabs"];

impl<'a> Body<'a> {
    fn new(styles: &'a Styles, numbering: Numbering) -> Self {
        Self {
            styles,
            numbering,
            out: Builder::default(),
            paragraphs: Vec::new(),
        }
    }

    fn read(mut self, xml: &str) -> String {
        let (mut skip, mut properties, mut in_text) = (0usize, 0usize, false);
        for event in Tokens::new(xml) {
            match event {
                Event::Start { name, attrs, empty } => {
                    if skip > 0 {
                        skip += usize::from(!empty);
                        continue;
                    }
                    if SKIPPED.contains(&name) {
                        skip = usize::from(!empty);
                        continue;
                    }
                    if PROPERTIES.contains(&name) && !empty {
                        properties += 1;
                    }
                    let value = || attr(attrs, "val").map(Cow::into_owned);
                    let paragraph = self.paragraphs.last_mut();
                    match name {
                        "p" => {
                            self.paragraphs.push(Paragraph::default());
                            self.out.begin_paragraph();
                            if empty {
                                self.end_paragraph();
                            }
                        }
                        "pStyle" => paragraph.into_iter().for_each(|p| p.style = value()),
                        "numId" => paragraph.into_iter().for_each(|p| p.num_id = value()),
                        "ilvl" => paragraph
                            .into_iter()
                            .for_each(|p| p.ilvl = value().and_then(|v| v.parse().ok())),
                        "t" if properties == 0 => in_text = !empty,
                        "tab" | "ptab" if properties == 0 => self.out.push('\t'),
                        "br" | "cr" if properties == 0 => self.out.push('\n'),
                        "noBreakHyphen" if properties == 0 => self.out.push('-'),
                        "tbl" if !empty => self.out.begin_table(),
                        "tr" if !empty => self.out.begin_row(),
                        "tc" if !empty => self.out.begin_cell(),
                        _ => {}
                    }
                }
                Event::Text(text) => {
                    if in_text && skip == 0 {
                        self.out.push_str(&decode(text));
                    }
                }
                Event::Cdata(text) => {
                    if in_text && skip == 0 {
                        self.out.push_str(text);
                    }
                }
                Event::End(name) => {
                    if skip > 0 {
                        skip -= 1;
                        continue;
                    }
                    if PROPERTIES.contains(&name) {
                        properties = properties.saturating_sub(1);
                    }
                    match name {
                        "t" => in_text = false,
                        "p" => self.end_paragraph(),
                        "tbl" => self.out.end_table(),
                        _ => {}
                    }
                }
            }
        }
        while !self.paragraphs.is_empty() {
            self.end_paragraph();
        }
        self.out.finish()
    }

    fn end_paragraph(&mut self) {
        let Some(paragraph) = self.paragraphs.pop() else {
            return;
        };
        let (style_num, style_ilvl) = paragraph
            .style
            .as_deref()
            .map_or((None, None), |style| self.styles.numbering(style));
        let num_id = paragraph.num_id.or(style_num).filter(|id| id != "0");
        let label = num_id.and_then(|id| {
            self.numbering
                .label(&id, paragraph.ilvl.or(style_ilvl).unwrap_or(0))
        });
        let heading = paragraph
            .style
            .as_deref()
            .and_then(|style| self.styles.heading(style))
            .unwrap_or(0);
        self.out.end_paragraph(heading, label.as_deref());
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::package;
    use super::super::{Format, extract};
    use super::*;

    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

    fn types(main: &str) -> String {
        format!(
            r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/document.xml" ContentType="{main}"/><Override PartName="/word/styles.xml" ContentType="{STYLES}"/><Override PartName="/word/numbering.xml" ContentType="{NUMBERING}"/></Types>"#
        )
    }

    fn docx(body: &str, styles: &str, numbering: &str) -> Vec<u8> {
        package(&[
            ("[Content_Types].xml", &types(MAIN)),
            (
                "word/document.xml",
                &format!("<w:document {W}><w:body>{body}</w:body></w:document>"),
            ),
            (
                "word/styles.xml",
                &format!("<w:styles {W}>{styles}</w:styles>"),
            ),
            (
                "word/numbering.xml",
                &format!("<w:numbering {W}>{numbering}</w:numbering>"),
            ),
        ])
    }

    fn p(text: &str) -> String {
        format!("<w:p><w:r><w:t xml:space=\"preserve\">{text}</w:t></w:r></w:p>")
    }

    #[test]
    fn reads_headings_clause_numbers_tables_and_accepted_changes() {
        let styles = r#"<w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style>
            <w:style w:type="paragraph" w:styleId="Clause"><w:name w:val="Clause"/><w:pPr><w:numPr><w:numId w:val="7"/></w:numPr></w:pPr></w:style>"#;
        let numbering = r#"<w:abstractNum w:abstractNumId="3"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl>
            <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="(%2)"/></w:lvl></w:abstractNum>
            <w:num w:numId="7"><w:abstractNumId w:val="3"/></w:num>"#;
        let body = format!(
            r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/><w:pPrChange w:id="9"><w:pPr><w:pStyle w:val="Clause"/></w:pPr></w:pPrChange></w:pPr><w:r><w:t>Services Agreement</w:t></w:r></w:p>
            <w:p><w:pPr><w:pStyle w:val="Clause"/></w:pPr><w:r><w:t>Fees &amp; payment</w:t></w:r></w:p>
            <w:p><w:pPr><w:pStyle w:val="Clause"/><w:numPr><w:ilvl w:val="1"/><w:numId w:val="7"/></w:numPr></w:pPr><w:r><w:t>Invoices are due in </w:t></w:r><w:del><w:r><w:delText>60</w:delText></w:r></w:del><w:ins><w:r><w:t>30</w:t></w:r></w:ins><w:r><w:t> days.</w:t></w:r></w:p>
            <w:p><w:pPr><w:pStyle w:val="Clause"/><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr><w:r><w:t>Term</w:t><w:tab/><w:t>12 months</w:t></w:r></w:p>
            <w:tbl><w:tr><w:tc>{}</w:tc><w:tc>{}</w:tc></w:tr><w:tr><w:tc>{}</w:tc><w:tc>{}</w:tc></w:tr></w:tbl>{}"#,
            p("Party"),
            p("Role"),
            p("Acme Ltd"),
            p("Supplier | vendor"),
            p("Signed.")
        );
        assert_eq!(
            extract(&docx(&body, styles, numbering)),
            Ok((
                Format::Docx,
                "# Services Agreement\n1. Fees & payment\n(a) Invoices are due in 30 days.\n2. Term\t12 months\n\n| Party | Role |\n| Acme Ltd | Supplier \\| vendor |\n\nSigned."
                    .to_owned()
            ))
        );
    }

    #[test]
    fn refuses_other_office_files_and_damage_explicitly() {
        let docm = package(&[
            (
                "[Content_Types].xml",
                &types("application/vnd.ms-word.document.macroEnabled.main+xml"),
            ),
            ("word/document.xml", "<w:document/>"),
        ]);
        assert!(
            matches!(extract(&docm), Err(DocumentError::Unsupported(message)) if message.starts_with("Macro-enabled"))
        );
        let xlsx = package(&[(
            "[Content_Types].xml",
            &types("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"),
        )]);
        assert!(
            matches!(extract(&xlsx), Err(DocumentError::Unsupported(message)) if message.starts_with("Excel workbooks"))
        );
        let missing = package(&[("[Content_Types].xml", &types(MAIN))]);
        assert_eq!(
            extract(&missing),
            Err(DocumentError::Unreadable {
                format: Format::Docx,
                reason: "its document part is missing"
            })
        );
        let mut truncated = docx(&p("x"), "", "");
        truncated.truncate(truncated.len() / 2);
        assert!(extract(&truncated).is_err());
    }
}

//! Word documents (.docx) as text an agent can read. No harness takes Word
//! files, but every one takes text, so the body's text is extracted, in the
//! accepted state of tracked changes, with list and clause numbers, headings
//! and tables kept. The package is checked first: it must declare a Word
//! document's main part, and every part read is bounded, so an archive that
//! isn't a Word document stays refused and a small file can't expand without
//! limit. `app/Http/DocxText.ts` does the same for the TypeScript backend.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{Cursor, Read};

const MAIN: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
const NUMBERING: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml";
const STYLES: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml";
const MAX_ENTRIES: usize = 5_000;
const MAX_TYPES_BYTES: u64 = 1024 * 1024;
const MAX_PART_BYTES: u64 = 32 * 1024 * 1024;
/// As much text as any other text attachment.
pub const MAX_TEXT_BYTES: usize = super::MAX_UPLOAD_BYTES;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DocxError {
    /// An archive that isn't a Word document: refused like any archive.
    #[error("not a Word document")]
    NotWord,
    #[error(
        "Macro-enabled Word documents and Word templates aren't supported. Save it as a Word document (.docx)."
    )]
    OtherWord,
    #[error("The Word document can't be read: {0}")]
    Unreadable(&'static str),
    #[error("The Word document has more than 10 MiB of text")]
    TooMuchText,
}

/// A ZIP container, as Office Open XML files are.
pub fn is_zip(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && bytes[0] == 0x50
        && bytes[1] == 0x4b
        && matches!(bytes[2], 0x03 | 0x05 | 0x07)
}

/// An OLE compound file: an older .doc, or any password-protected Office file.
pub fn is_compound_file(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1])
}

/// The body text of a .docx, or why it can't be had.
pub fn text(bytes: &[u8]) -> Result<String, DocxError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| DocxError::NotWord)?;
    if archive.len() > MAX_ENTRIES {
        return Err(DocxError::Unreadable("it has too many parts"));
    }
    let types = read_part(&mut archive, "[Content_Types].xml", MAX_TYPES_BYTES)
        .map_err(|_| DocxError::NotWord)?
        .ok_or(DocxError::NotWord)?;
    let overrides = content_types(&types);
    let part = |wanted: &str| {
        overrides
            .iter()
            .find(|(_, kind)| kind == wanted)
            .map(|(name, _)| name.trim_start_matches('/').to_owned())
    };
    let Some(main) = part(MAIN) else {
        let word = overrides.iter().any(|(_, kind)| {
            kind.ends_with(".main+xml")
                && (kind.contains("wordprocessingml") || kind.contains("ms-word"))
        });
        return Err(if word {
            DocxError::OtherWord
        } else {
            DocxError::NotWord
        });
    };
    let document = read_part(&mut archive, &main, MAX_PART_BYTES)?
        .ok_or(DocxError::Unreadable("its document part is missing"))?;
    let styles = match part(STYLES) {
        Some(name) => read_part(&mut archive, &name, MAX_PART_BYTES)?
            .map(|xml| Styles::parse(&xml))
            .unwrap_or_default(),
        None => Styles::default(),
    };
    let numbering = match part(NUMBERING) {
        Some(name) => read_part(&mut archive, &name, MAX_PART_BYTES)?
            .map(|xml| Numbering::parse(&xml))
            .unwrap_or_default(),
        None => Numbering::default(),
    };
    let text = Body::new(&styles, numbering).read(&document);
    if text.len() > MAX_TEXT_BYTES {
        return Err(DocxError::TooMuchText);
    }
    Ok(text)
}

/// One part's XML, at most `limit` bytes once inflated; `None` if absent.
fn read_part(
    archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    name: &str,
    limit: u64,
) -> Result<Option<String>, DocxError> {
    let file = match archive.by_name(name) {
        Ok(file) => file,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(_) => {
            return Err(DocxError::Unreadable(
                "a part is encrypted or packed in an unsupported way",
            ));
        }
    };
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| DocxError::Unreadable("a part is damaged"))?;
    if bytes.len() as u64 > limit {
        return Err(DocxError::Unreadable("a part is too large"));
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    String::from_utf8(bytes.to_vec())
        .map(Some)
        .map_err(|_| DocxError::Unreadable("a part isn't UTF-8 XML"))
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
                label.push_str(&number(count, format));
            } else {
                label.push(character);
            }
        }
        let label = label.trim().to_owned();
        (!label.is_empty()).then_some(label)
    }
}

fn number(count: i64, format: &str) -> String {
    match format {
        "decimalZero" => format!("{count:02}"),
        "lowerLetter" => letters(count),
        "upperLetter" => letters(count).to_uppercase(),
        "lowerRoman" => roman(count),
        "upperRoman" => roman(count).to_uppercase(),
        _ => count.to_string(),
    }
}

/// As Word counts letters: a…z, then aa…zz.
fn letters(count: i64) -> String {
    if count < 1 {
        return count.to_string();
    }
    let index = (count - 1) as usize;
    let letter = char::from(b'a' + (index % 26) as u8);
    std::iter::repeat_n(letter, index / 26 + 1).collect()
}

fn roman(count: i64) -> String {
    if !(1..4000).contains(&count) {
        return count.to_string();
    }
    let mut count = count;
    let mut out = String::new();
    for (value, digits) in [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ] {
        while count >= value {
            out.push_str(digits);
            count -= value;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The body

#[derive(Default)]
struct Paragraph {
    text: String,
    style: Option<String>,
    num_id: Option<String>,
    ilvl: Option<u8>,
}

struct Body<'a> {
    styles: &'a Styles,
    numbering: Numbering,
    lines: Vec<String>,
    paragraphs: Vec<Paragraph>,
    /// Open tables, innermost last: rows of cells.
    tables: Vec<Vec<Vec<String>>>,
}

/// Elements whose content isn't part of the accepted text: tracked
/// deletions, moved-from text, field codes, and the fallback copy of content
/// that also appears in its preferred form.
const SKIPPED: [&str; 5] = ["del", "moveFrom", "delText", "instrText", "Fallback"];
/// Property elements: their `tab` is a tab stop, not a tab.
const PROPERTIES: [&str; 7] = ["pPr", "rPr", "sectPr", "tblPr", "trPr", "tcPr", "tabs"];

impl<'a> Body<'a> {
    fn new(styles: &'a Styles, numbering: Numbering) -> Self {
        Self {
            styles,
            numbering,
            lines: Vec::new(),
            paragraphs: Vec::new(),
            tables: Vec::new(),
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
                    match name {
                        "p" => {
                            self.paragraphs.push(Paragraph::default());
                            if empty {
                                self.end_paragraph();
                            }
                        }
                        "pStyle" => self.with_paragraph(|paragraph| paragraph.style = value()),
                        "numId" => self.with_paragraph(|paragraph| paragraph.num_id = value()),
                        "ilvl" => self.with_paragraph(|paragraph| {
                            paragraph.ilvl = value().and_then(|v| v.parse().ok())
                        }),
                        "t" if properties == 0 => in_text = !empty,
                        "tab" | "ptab" if properties == 0 => self.push('\t'),
                        "br" | "cr" if properties == 0 => self.push('\n'),
                        "noBreakHyphen" if properties == 0 => self.push('-'),
                        "tbl" if !empty => self.tables.push(Vec::new()),
                        "tr" if !empty => {
                            if let Some(table) = self.tables.last_mut() {
                                table.push(Vec::new());
                            }
                        }
                        "tc" if !empty => {
                            if let Some(row) =
                                self.tables.last_mut().and_then(|table| table.last_mut())
                            {
                                row.push(String::new());
                            }
                        }
                        _ => {}
                    }
                }
                Event::Text(text) => {
                    if in_text && skip == 0 {
                        let text = decode(text);
                        self.with_paragraph(|paragraph| paragraph.text.push_str(&text));
                    }
                }
                Event::Cdata(text) => {
                    if in_text && skip == 0 {
                        self.with_paragraph(|paragraph| paragraph.text.push_str(text));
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
                        "tbl" => self.end_table(),
                        _ => {}
                    }
                }
            }
        }
        while !self.paragraphs.is_empty() {
            self.end_paragraph();
        }
        while !self.tables.is_empty() {
            self.end_table();
        }
        tidy(&self.lines)
    }

    fn with_paragraph(&mut self, change: impl FnOnce(&mut Paragraph)) {
        if let Some(paragraph) = self.paragraphs.last_mut() {
            change(paragraph);
        }
    }

    fn push(&mut self, character: char) {
        self.with_paragraph(|paragraph| paragraph.text.push(character));
    }

    fn end_paragraph(&mut self) {
        let Some(paragraph) = self.paragraphs.pop() else {
            return;
        };
        let line = self.render(paragraph);
        if let Some(parent) = self.paragraphs.last_mut() {
            // A text box's paragraph, inside a paragraph of the page.
            if !line.is_empty() {
                if !parent.text.is_empty() {
                    parent.text.push(' ');
                }
                parent.text.push_str(&line);
            }
        } else if let Some(cell) = self
            .tables
            .last_mut()
            .and_then(|table| table.last_mut())
            .and_then(|row| row.last_mut())
        {
            if !line.is_empty() {
                if !cell.is_empty() {
                    cell.push(' ');
                }
                cell.push_str(&line);
            }
        } else {
            self.lines.push(line);
        }
    }

    fn render(&mut self, paragraph: Paragraph) -> String {
        let (style_num, style_ilvl) = paragraph
            .style
            .as_deref()
            .map_or((None, None), |style| self.styles.numbering(style));
        let num_id = paragraph.num_id.or(style_num).filter(|id| id != "0");
        let label = num_id.and_then(|id| {
            self.numbering
                .label(&id, paragraph.ilvl.or(style_ilvl).unwrap_or(0))
        });
        let text = paragraph.text.trim_end();
        if text.trim().is_empty() && label.is_none() {
            return String::new();
        }
        let mut line = String::new();
        if let Some(level) = paragraph
            .style
            .as_deref()
            .and_then(|style| self.styles.heading(style))
        {
            line.push_str(&"#".repeat(level));
            line.push(' ');
        }
        if let Some(label) = label {
            line.push_str(&label);
            line.push(' ');
        }
        line.push_str(text);
        line
    }

    fn end_table(&mut self) {
        let Some(rows) = self.tables.pop() else {
            return;
        };
        let rendered: Vec<String> = rows
            .iter()
            .filter(|row| !row.is_empty())
            .map(|row| {
                let cells: Vec<String> = row
                    .iter()
                    .map(|cell| cell.replace('\n', " ").replace('|', "\\|"))
                    .collect();
                format!("| {} |", cells.join(" | "))
            })
            .collect();
        if let Some(cell) = self
            .tables
            .last_mut()
            .and_then(|table| table.last_mut())
            .and_then(|row| row.last_mut())
        {
            // A table inside a cell: its rows, one after another.
            if !cell.is_empty() {
                cell.push(' ');
            }
            cell.push_str(&rendered.join(" "));
        } else {
            self.lines.push(String::new());
            self.lines.extend(rendered);
            self.lines.push(String::new());
        }
    }
}

/// One blank line at most between paragraphs, none at either end.
fn tidy(lines: &[String]) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut blank = false;
    for line in lines {
        if line.trim().is_empty() {
            blank = !out.is_empty();
            continue;
        }
        if blank {
            out.push("");
            blank = false;
        }
        out.push(line);
    }
    out.join("\n")
}

// ---------------------------------------------------------------------------
// XML: enough for the well-formed parts Word writes. Names lose their
// prefix, since Word's prefixes aren't fixed.

#[derive(Debug, PartialEq, Eq)]
enum Event<'a> {
    Start {
        name: &'a str,
        attrs: &'a str,
        empty: bool,
    },
    End(&'a str),
    Text(&'a str),
    Cdata(&'a str),
}

struct Tokens<'a> {
    source: &'a str,
    position: usize,
}

impl<'a> Tokens<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            position: 0,
        }
    }
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Event<'a>;

    fn next(&mut self) -> Option<Event<'a>> {
        loop {
            let rest = &self.source[self.position..];
            if rest.is_empty() {
                return None;
            }
            if !rest.starts_with('<') {
                let end = rest.find('<').unwrap_or(rest.len());
                self.position += end;
                return Some(Event::Text(&rest[..end]));
            }
            if let Some(body) = rest.strip_prefix("<!--") {
                self.position += body.find("-->").map_or(rest.len(), |end| 4 + end + 3);
                continue;
            }
            if let Some(body) = rest.strip_prefix("<![CDATA[") {
                let end = body.find("]]>").unwrap_or(body.len());
                self.position += (9 + end + 3).min(rest.len());
                return Some(Event::Cdata(&body[..end]));
            }
            if rest.starts_with("<?") || rest.starts_with("<!") {
                self.position += rest.find('>').map_or(rest.len(), |end| end + 1);
                continue;
            }
            // The tag ends at the first `>` outside quotes.
            let mut quote = None;
            let mut end = None;
            for (index, character) in rest.char_indices().skip(1) {
                match (quote, character) {
                    (None, '"' | '\'') => quote = Some(character),
                    (Some(open), _) if open == character => quote = None,
                    (None, '>') => {
                        end = Some(index);
                        break;
                    }
                    _ => {}
                }
            }
            let Some(end) = end else {
                self.position = self.source.len();
                return None;
            };
            self.position += end + 1;
            let inner = &rest[1..end];
            if let Some(name) = inner.strip_prefix('/') {
                return Some(Event::End(local(name.trim())));
            }
            let (inner, empty) = match inner.strip_suffix('/') {
                Some(inner) => (inner, true),
                None => (inner, false),
            };
            let split = inner.find(char::is_whitespace).unwrap_or(inner.len());
            return Some(Event::Start {
                name: local(&inner[..split]),
                attrs: &inner[split..],
                empty,
            });
        }
    }
}

/// An attribute's decoded value, by local name.
fn attr<'a>(attrs: &'a str, wanted: &str) -> Option<Cow<'a, str>> {
    let mut rest = attrs;
    loop {
        rest = rest.trim_start();
        let equals = rest.find('=')?;
        let name = rest[..equals].trim();
        let after = rest[equals + 1..].trim_start();
        let quote = after
            .chars()
            .next()
            .filter(|quote| matches!(quote, '"' | '\''))?;
        let close = after[1..].find(quote)? + 1;
        if local(name) == wanted {
            return Some(decode(&after[1..close]));
        }
        rest = &after[close + 1..];
    }
}

fn decode(text: &str) -> Cow<'_, str> {
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find(';').filter(|end| *end <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .map(|hex| u32::from_str_radix(hex, 16))
                .or_else(|| entity.strip_prefix('#').map(str::parse::<u32>))
                .and_then(Result::ok)
                .and_then(char::from_u32),
        };
        match decoded {
            Some(character) => {
                out.push(character);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

    fn package(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut out);
        for (name, body) in parts {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        out.into_inner()
    }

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
            r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Services Agreement</w:t></w:r></w:p>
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
        let text = text(&docx(&body, styles, numbering)).unwrap();
        assert_eq!(
            text,
            "# Services Agreement\n1. Fees & payment\n(a) Invoices are due in 30 days.\n2. Term\t12 months\n\n| Party | Role |\n| Acme Ltd | Supplier \\| vendor |\n\nSigned."
        );
    }

    #[test]
    fn refuses_archives_templates_and_damage_explicitly() {
        let zip = package(&[("readme.txt", "hello")]);
        assert_eq!(text(&zip), Err(DocxError::NotWord));
        let docm = package(&[
            (
                "[Content_Types].xml",
                &types("application/vnd.ms-word.document.macroEnabled.main+xml"),
            ),
            ("word/document.xml", "<w:document/>"),
        ]);
        assert_eq!(text(&docm), Err(DocxError::OtherWord));
        let missing = package(&[("[Content_Types].xml", &types(MAIN))]);
        assert_eq!(
            text(&missing),
            Err(DocxError::Unreadable("its document part is missing"))
        );
        let mut truncated = docx(&p("x"), "", "");
        truncated.truncate(truncated.len() / 2);
        assert!(text(&truncated).is_err());
        assert!(is_compound_file(&[
            0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0
        ]));
    }

    #[test]
    fn bounds_inflated_parts() {
        // 40 MiB of zeros compresses to a few KiB but is over the part limit.
        let big = format!(
            "<w:document {W}><w:body>{}</w:body></w:document>",
            " ".repeat(40 * 1024 * 1024)
        );
        let bomb = package(&[
            ("[Content_Types].xml", &types(MAIN)),
            ("word/document.xml", &big),
        ]);
        assert!(bomb.len() < 1024 * 1024);
        assert_eq!(
            text(&bomb),
            Err(DocxError::Unreadable("a part is too large"))
        );
    }

    #[test]
    fn counts_letters_and_roman_numerals_like_word() {
        assert_eq!(letters(1), "a");
        assert_eq!(letters(27), "aa");
        assert_eq!(roman(14), "xiv");
    }
}

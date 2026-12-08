//! Word, OpenDocument and Rich Text documents as text an agent can read. No
//! harness takes these files, but every one takes text, so the body's text is
//! extracted: in the accepted state of tracked changes, with headings, list
//! and clause numbers, and tables kept. Each format only walks its own
//! structure; this module holds what they share: telling them apart, reading
//! a package's parts within bounds, and laying the text out. An archive that
//! isn't a supported document stays refused, and a small file can't expand
//! without limit. `app/Http/Documents` does the same for the TypeScript
//! backend.

mod docx;
mod odt;
mod rtf;
mod xml;

use std::io::{Cursor, Read};

const MAX_ENTRIES: usize = 5_000;
const MAX_SMALL_PART_BYTES: u64 = 1024 * 1024;
const MAX_PART_BYTES: u64 = 32 * 1024 * 1024;
/// As much text as any other text attachment.
pub const MAX_TEXT_BYTES: usize = super::MAX_UPLOAD_BYTES;

/// A document format Patterm reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Docx,
    Odt,
    Rtf,
}

impl Format {
    /// What the owner calls it, as in "the Word document".
    pub fn noun(self) -> &'static str {
        match self {
            Self::Docx => "Word document",
            Self::Odt => "OpenDocument text document",
            Self::Rtf => "Rich Text document",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Docx => ".docx",
            Self::Odt => ".odt",
            Self::Rtf => ".rtf",
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DocumentError {
    /// An archive that isn't a document: refused like any archive.
    #[error("not a document")]
    NotDocument,
    /// A document of a kind that isn't read, with what to do instead.
    #[error("{0}")]
    Unsupported(&'static str),
    #[error("The {} can't be read: {reason}", .format.noun())]
    Unreadable {
        format: Format,
        reason: &'static str,
    },
    #[error("The {} has more than 10 MiB of text", .format.noun())]
    TooMuchText { format: Format },
}

/// A ZIP container, as Office Open XML and OpenDocument files are.
pub fn is_zip(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && bytes[0] == 0x50
        && bytes[1] == 0x4b
        && matches!(bytes[2], 0x03 | 0x05 | 0x07)
}

/// An OLE compound file: an older .doc, or a password-protected Office file.
pub fn is_compound_file(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1])
}

/// Rich Text, which is ASCII and would otherwise pass as plain text.
pub fn is_rtf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"{\\rtf")
}

/// A document's format and its body text, or why it can't be had.
pub fn extract(bytes: &[u8]) -> Result<(Format, String), DocumentError> {
    let (format, text) = if is_rtf(bytes) {
        (Format::Rtf, rtf::text(bytes)?)
    } else {
        let mut package = Package::open(bytes)?;
        if package.has("mimetype") {
            package.format = Format::Odt;
            (Format::Odt, odt::text(&mut package)?)
        } else {
            (Format::Docx, docx::text(&mut package)?)
        }
    };
    if text.len() > MAX_TEXT_BYTES {
        return Err(DocumentError::TooMuchText { format });
    }
    Ok((format, text))
}

/// A ZIP package whose parts are read whole, each within a limit.
struct Package<'a> {
    archive: zip::ZipArchive<Cursor<&'a [u8]>>,
    format: Format,
}

impl<'a> Package<'a> {
    fn open(bytes: &'a [u8]) -> Result<Self, DocumentError> {
        let archive =
            zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| DocumentError::NotDocument)?;
        let package = Self {
            archive,
            format: Format::Docx,
        };
        if package.archive.len() > MAX_ENTRIES {
            return Err(package.unreadable("it has too many parts"));
        }
        Ok(package)
    }

    fn has(&self, name: &str) -> bool {
        self.archive.index_for_name(name).is_some()
    }

    fn unreadable(&self, reason: &'static str) -> DocumentError {
        DocumentError::Unreadable {
            format: self.format,
            reason,
        }
    }

    /// One part's text, at most `limit` bytes once inflated; `None` if absent.
    fn part(&mut self, name: &str, limit: u64) -> Result<Option<String>, DocumentError> {
        let format = self.format;
        let unreadable = |reason| DocumentError::Unreadable { format, reason };
        let file = match self.archive.by_name(name) {
            Ok(file) => file,
            Err(zip::result::ZipError::FileNotFound) => return Ok(None),
            Err(_) => {
                return Err(unreadable(
                    "a part is encrypted or packed in an unsupported way",
                ));
            }
        };
        let mut bytes = Vec::new();
        if file.take(limit + 1).read_to_end(&mut bytes).is_err() {
            return Err(unreadable("a part is damaged"));
        }
        if bytes.len() as u64 > limit {
            return Err(unreadable("a part is too large"));
        }
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        String::from_utf8(bytes.to_vec())
            .map(Some)
            .map_err(|_| unreadable("a part isn't UTF-8 XML"))
    }
}

/// Lays a document out as lines: `#` headings, labelled paragraphs, and
/// tables as `| a | b |` rows. Paragraphs can nest, as a text box's do in a
/// page's paragraph, and sit in table cells; both join their container.
#[derive(Default)]
struct Builder {
    lines: Vec<String>,
    paragraphs: Vec<String>,
    /// Open tables, innermost last: rows of cells.
    tables: Vec<Vec<Vec<String>>>,
}

impl Builder {
    fn begin_paragraph(&mut self) {
        self.paragraphs.push(String::new());
    }

    fn in_paragraph(&self) -> bool {
        !self.paragraphs.is_empty()
    }

    fn push_str(&mut self, text: &str) {
        if let Some(paragraph) = self.paragraphs.last_mut() {
            paragraph.push_str(text);
        }
    }

    fn push(&mut self, character: char) {
        if let Some(paragraph) = self.paragraphs.last_mut() {
            paragraph.push(character);
        }
    }

    /// The open paragraph's text so far.
    fn current(&self) -> &str {
        self.paragraphs.last().map_or("", String::as_str)
    }

    /// Closes the innermost paragraph as a heading of `heading` level (0 for
    /// none) with an optional list label.
    fn end_paragraph(&mut self, heading: usize, label: Option<&str>) {
        let Some(text) = self.paragraphs.pop() else {
            return;
        };
        let text = text.trim_end();
        let line = if text.trim().is_empty() && label.is_none() {
            String::new()
        } else {
            let mut line = String::new();
            if heading > 0 {
                line.push_str(&"#".repeat(heading.min(9)));
                line.push(' ');
            }
            if let Some(label) = label {
                line.push_str(label);
                line.push(' ');
            }
            line.push_str(text);
            line
        };
        self.place(line);
    }

    /// Puts a finished line in its paragraph, its cell or the page.
    fn place(&mut self, line: String) {
        let container = match self.paragraphs.last_mut() {
            Some(parent) => Some(parent),
            None => self
                .tables
                .last_mut()
                .and_then(|table| table.last_mut())
                .and_then(|row| row.last_mut()),
        };
        match container {
            Some(container) => {
                if !line.is_empty() {
                    if !container.is_empty() && !container.ends_with(char::is_whitespace) {
                        container.push(' ');
                    }
                    container.push_str(&line);
                }
            }
            None => self.lines.push(line),
        }
    }

    fn in_table(&self) -> bool {
        !self.tables.is_empty()
    }

    fn begin_table(&mut self) {
        self.tables.push(Vec::new());
    }

    fn begin_row(&mut self) {
        if let Some(table) = self.tables.last_mut() {
            table.push(Vec::new());
        }
    }

    fn begin_cell(&mut self) {
        if let Some(row) = self.tables.last_mut().and_then(|table| table.last_mut()) {
            row.push(String::new());
        }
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
        if self.in_table() || self.in_paragraph() {
            // A table inside a cell: its rows, one after another.
            self.place(rendered.join(" "));
        } else {
            self.lines.push(String::new());
            self.lines.extend(rendered);
            self.lines.push(String::new());
        }
    }

    /// The text, with one blank line at most between paragraphs.
    fn finish(mut self) -> String {
        while self.in_paragraph() {
            self.end_paragraph(0, None);
        }
        while self.in_table() {
            self.end_table();
        }
        let mut out: Vec<&str> = Vec::new();
        let mut blank = false;
        for line in &self.lines {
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
}

/// A list counter as text: `decimal`, `decimalZero`, `lowerLetter`,
/// `upperLetter`, `lowerRoman` or `upperRoman`, as Word names them.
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

/// As word processors count letters: a…z, then aa…zz.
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    /// A stored ZIP of `parts`, in order.
    pub fn package(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut out);
        for (name, body) in parts {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .expect("part");
            zip.write_all(body.as_bytes()).expect("part");
        }
        zip.finish().expect("zip");
        out.into_inner()
    }

    #[test]
    fn refuses_other_archives_and_bounds_inflated_parts() {
        assert_eq!(
            extract(&package(&[("readme.txt", "hello")])),
            Err(DocumentError::NotDocument)
        );
        // 40 MiB of spaces packs to a few KiB but is over the part limit.
        let big = format!("<a>{}</a>", " ".repeat(40 * 1024 * 1024));
        let bomb = package(&[
            ("mimetype", "application/vnd.oasis.opendocument.text"),
            ("content.xml", &big),
        ]);
        assert!(bomb.len() < 1024 * 1024);
        assert_eq!(
            extract(&bomb),
            Err(DocumentError::Unreadable {
                format: Format::Odt,
                reason: "a part is too large"
            })
        );
        assert!(is_compound_file(&[
            0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0
        ]));
    }

    #[test]
    fn counts_letters_and_roman_numerals_like_word() {
        assert_eq!(letters(1), "a");
        assert_eq!(letters(27), "aa");
        assert_eq!(roman(14), "xiv");
        assert_eq!(number(3, "upperRoman"), "III");
    }
}

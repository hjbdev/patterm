//! Rich Text (.rtf). Word and LibreOffice write each list label out as text
//! (`\listtext`), so labels need no numbering model; headings are paragraphs
//! with an outline level. Deleted and hidden text is left out, as are the
//! destinations that aren't body text: fonts, styles, pictures, headers,
//! footers, footnotes, comments and field codes (their results stay).

use super::{Builder, DocumentError, Format};

/// Deeper groups than this are damage or an attack, not a document.
const MAX_DEPTH: usize = 512;

/// Destinations whose content isn't body text, besides any `\*` one.
const SKIPPED: [&str; 27] = [
    "fonttbl",
    "colortbl",
    "stylesheet",
    "info",
    "pict",
    "nonshppict",
    "header",
    "headerl",
    "headerr",
    "headerf",
    "footer",
    "footerl",
    "footerr",
    "footerf",
    "footnote",
    "annotation",
    "atnid",
    "atnauthor",
    "atndate",
    "listtable",
    "listoverridetable",
    "revtbl",
    "rsidtbl",
    "xe",
    "tc",
    "pn",
    "filetbl",
];

/// Formatting that lasts until its group ends.
#[derive(Clone)]
struct State {
    skip: bool,
    /// Characters standing in for each `\u`, skipped after it.
    uc: usize,
    deleted: bool,
    hidden: bool,
    /// Inside `\listtext` or `\pntext`, where a tab separates label and text.
    label: bool,
    outline: Option<usize>,
    in_table: bool,
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    out: Builder,
    states: Vec<State>,
    state: State,
    /// Windows code page for `\'hh`: 1252 unless `\ansicpg` says otherwise.
    codepage: u32,
    /// Its characters for bytes 0x80–0xFF, read when first needed.
    upper: Option<Option<Vec<char>>>,
    /// Fallback characters still to skip after a `\u`.
    pending: usize,
    /// A high surrogate waiting for its low half.
    high: Option<u16>,
    /// Whether a table row has an open cell.
    cell: bool,
    row: bool,
}

pub(super) fn text(bytes: &[u8]) -> Result<String, DocumentError> {
    let mut reader = Reader {
        bytes,
        at: 0,
        out: Builder::default(),
        states: Vec::new(),
        state: State {
            skip: false,
            uc: 1,
            deleted: false,
            hidden: false,
            label: false,
            outline: None,
            in_table: false,
        },
        codepage: 1252,
        upper: None,
        pending: 0,
        high: None,
        cell: false,
        row: false,
    };
    reader.read()?;
    Ok(reader.out.finish())
}

impl Reader<'_> {
    fn read(&mut self) -> Result<(), DocumentError> {
        while self.at < self.bytes.len() {
            let byte = self.bytes[self.at];
            self.at += 1;
            match byte {
                b'{' => {
                    if self.states.len() >= MAX_DEPTH {
                        return Err(DocumentError::Unreadable {
                            format: Format::Rtf,
                            reason: "its groups nest too deeply",
                        });
                    }
                    self.states.push(self.state.clone());
                    self.pending = 0;
                    // `{\*\dest …}`: a destination a reader may ignore.
                    if self.bytes[self.at..].starts_with(b"\\*") {
                        self.state.skip = true;
                    }
                }
                b'}' => {
                    if let Some(state) = self.states.pop() {
                        self.state = state;
                    }
                    self.pending = 0;
                }
                b'\\' => self.control()?,
                b'\r' | b'\n' => {}
                byte => self.byte(byte)?,
            }
        }
        if self.out.in_paragraph() {
            self.end_paragraph();
        }
        Ok(())
    }

    fn control(&mut self) -> Result<(), DocumentError> {
        let Some(&first) = self.bytes.get(self.at) else {
            return Ok(());
        };
        if !first.is_ascii_alphabetic() {
            self.at += 1;
            match first {
                b'\'' => {
                    let hex = self.bytes.get(self.at..self.at + 2).unwrap_or_default();
                    self.at += hex.len();
                    if let Some(byte) = std::str::from_utf8(hex)
                        .ok()
                        .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                    {
                        self.byte(byte)?;
                    }
                }
                b'~' => self.character(' '),
                b'_' => self.character('-'),
                b'\\' | b'{' | b'}' => self.character(char::from(first)),
                b'\r' | b'\n' => self.paragraph(),
                _ => {}
            }
            return Ok(());
        }
        let start = self.at;
        while self.at < self.bytes.len()
            && self.bytes[self.at].is_ascii_alphabetic()
            && self.at - start < 32
        {
            self.at += 1;
        }
        let word = std::str::from_utf8(&self.bytes[start..self.at]).unwrap_or_default();
        let digits = self.at;
        if self.bytes.get(self.at) == Some(&b'-') {
            self.at += 1;
        }
        while self.at < self.bytes.len()
            && self.bytes[self.at].is_ascii_digit()
            && self.at - digits < 11
        {
            self.at += 1;
        }
        let parameter = std::str::from_utf8(&self.bytes[digits..self.at])
            .ok()
            .and_then(|digits| digits.parse::<i64>().ok());
        if self.bytes.get(self.at) == Some(&b' ') {
            self.at += 1;
        }
        self.word(word, parameter)
    }

    fn word(&mut self, word: &str, parameter: Option<i64>) -> Result<(), DocumentError> {
        if word == "bin" {
            // Raw bytes, whatever the destination.
            let skip = usize::try_from(parameter.unwrap_or(0)).unwrap_or(0);
            self.at = self.at.saturating_add(skip).min(self.bytes.len());
            return Ok(());
        }
        if self.pending > 0 {
            self.pending -= 1;
            return Ok(());
        }
        let on = parameter != Some(0);
        match word {
            _ if SKIPPED.contains(&word) => self.state.skip = true,
            "ansicpg" => self.set_codepage(
                parameter
                    .and_then(|page| u32::try_from(page).ok())
                    .unwrap_or(1252),
            ),
            "mac" => self.set_codepage(10000),
            "pc" => self.set_codepage(437),
            "pca" => self.set_codepage(850),
            "uc" => self.state.uc = usize::try_from(parameter.unwrap_or(1)).unwrap_or(1).min(16),
            "u" => {
                if let Some(code) = parameter {
                    self.unicode(code);
                    self.pending = self.state.uc;
                }
            }
            "plain" => {
                self.state.deleted = false;
                self.state.hidden = false;
            }
            "deleted" => self.state.deleted = on,
            "v" => self.state.hidden = on,
            "listtext" | "pntext" => self.state.label = true,
            "pard" => {
                self.state.outline = None;
                self.state.in_table = false;
            }
            "outlinelevel" => {
                self.state.outline = parameter
                    .and_then(|level| usize::try_from(level).ok())
                    .map(|level| level + 1);
            }
            "intbl" => self.state.in_table = true,
            "par" => self.paragraph(),
            "sect" | "page" if self.out.in_paragraph() && !self.state.in_table => {
                self.end_paragraph()
            }
            "line" => self.character('\n'),
            "tab" => self.character(if self.state.label { ' ' } else { '\t' }),
            "cell" => self.end_cell(),
            "nestcell" | "nestrow" => self.character(' '),
            "row" => self.end_row(),
            "emdash" => self.character('—'),
            "endash" => self.character('–'),
            "bullet" => self.character('•'),
            "lquote" => self.character('‘'),
            "rquote" => self.character('’'),
            "ldblquote" => self.character('“'),
            "rdblquote" => self.character('”'),
            "emspace" | "enspace" | "qmspace" => self.character(' '),
            _ => {}
        }
        Ok(())
    }

    fn set_codepage(&mut self, codepage: u32) {
        self.codepage = codepage;
        self.upper = None;
    }

    /// A byte of text, decoded by the document's code page. Text in a code
    /// page that can't be read is refused rather than sent as replacement
    /// characters.
    fn byte(&mut self, byte: u8) -> Result<(), DocumentError> {
        if byte.is_ascii() {
            self.character(if byte == b'\t' && self.state.label {
                ' '
            } else {
                char::from(byte)
            });
            return Ok(());
        }
        if self.pending > 0 {
            self.pending -= 1;
            return Ok(());
        }
        if self.state.skip || self.state.deleted || self.state.hidden {
            return Ok(());
        }
        let codepage = self.codepage;
        let Some(upper) = self.upper.get_or_insert_with(|| upper_half(codepage)) else {
            return Err(DocumentError::Unreadable {
                format: Format::Rtf,
                reason: "its text uses an unsupported code page; save it as .docx or PDF",
            });
        };
        let character = upper[usize::from(byte - 0x80)];
        self.character(character);
        Ok(())
    }

    fn unicode(&mut self, code: i64) {
        let unit = if code < 0 { code + 65_536 } else { code };
        let Ok(unit) = u16::try_from(unit) else {
            return;
        };
        if (0xd800..0xdc00).contains(&unit) {
            self.high = Some(unit);
            return;
        }
        let character = match self.high.take() {
            Some(high) if (0xdc00..0xe000).contains(&unit) => {
                char::decode_utf16([high, unit]).next().and_then(Result::ok)
            }
            _ => char::from_u32(u32::from(unit)),
        };
        if let Some(character) = character {
            self.pending = 0;
            self.character(character);
        }
    }

    fn character(&mut self, character: char) {
        if self.pending > 0 {
            self.pending -= 1;
            return;
        }
        if self.state.skip || self.state.deleted || self.state.hidden {
            return;
        }
        if self.state.in_table {
            if !self.out.in_table() {
                self.out.begin_table();
                self.row = false;
            }
            if !self.row {
                self.out.begin_row();
                self.row = true;
                self.cell = false;
            }
            if !self.cell {
                self.out.begin_cell();
                self.cell = true;
            }
        } else if self.out.in_table() && !self.out.in_paragraph() {
            self.out.end_table();
        }
        if !self.out.in_paragraph() {
            self.out.begin_paragraph();
        }
        self.out.push(character);
    }

    /// `\par`: a paragraph ends; inside a cell, the cell goes on.
    fn paragraph(&mut self) {
        if self.state.skip {
            return;
        }
        if self.state.in_table {
            if self.out.in_paragraph() {
                self.out.end_paragraph(0, None);
            }
        } else if self.out.in_paragraph() {
            self.end_paragraph();
        } else if self.out.in_table() {
            self.out.end_table();
        }
    }

    fn end_paragraph(&mut self) {
        self.out
            .end_paragraph(self.state.outline.unwrap_or(0).min(9), None);
    }

    fn end_cell(&mut self) {
        if self.state.skip {
            return;
        }
        // An empty cell still takes its place in the row.
        if !self.cell {
            self.state.in_table = true;
            self.character_free_cell();
        }
        if self.out.in_paragraph() {
            self.out.end_paragraph(0, None);
        }
        self.cell = false;
    }

    fn character_free_cell(&mut self) {
        if !self.out.in_table() {
            self.out.begin_table();
            self.row = false;
        }
        if !self.row {
            self.out.begin_row();
            self.row = true;
        }
        self.out.begin_cell();
        self.cell = true;
    }

    fn end_row(&mut self) {
        if self.state.skip {
            return;
        }
        if self.out.in_paragraph() {
            self.out.end_paragraph(0, None);
        }
        self.row = false;
        self.cell = false;
    }
}

/// The WHATWG name of each single-byte Windows code page `\'hh` can use.
/// Multi-byte ones (Chinese, Japanese and Korean) aren't read. The desktop's
/// `app/Http/Documents/Rtf.ts` decodes the same names with `TextDecoder`.
fn encoding_name(codepage: u32) -> Option<String> {
    Some(match codepage {
        874 | 1250..=1258 => format!("windows-{codepage}"),
        28592..=28605 => format!("iso-8859-{}", codepage - 28590),
        866 => "ibm866".to_owned(),
        10000 => "macintosh".to_owned(),
        10007 => "x-mac-cyrillic".to_owned(),
        20866 => "koi8-r".to_owned(),
        21866 => "koi8-u".to_owned(),
        _ => return None,
    })
}

/// The characters a code page gives bytes 0x80–0xFF, or None if it can't be
/// read.
fn upper_half(codepage: u32) -> Option<Vec<char>> {
    // Latin-1, which WHATWG would read as Windows-1252.
    if codepage == 28591 {
        return Some((0x80..=0xff_u8).map(char::from).collect());
    }
    let encoding = encoding_rs::Encoding::for_label(encoding_name(codepage)?.as_bytes())?;
    Some(
        (0x80..=0xff_u8)
            .map(|byte| {
                let bytes = [byte];
                let (text, _) = encoding.decode_without_bom_handling(&bytes);
                text.chars().next().unwrap_or(char::REPLACEMENT_CHARACTER)
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::super::{Format, extract};
    use super::*;

    #[test]
    fn reads_labels_headings_tables_and_accepted_changes() {
        let rtf = br#"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0 Calibri;}}{\colortbl;\red0\green0\blue0;}{\*\generator Test;}{\info{\title Secret title}}
{\header Page header\par}
\pard\plain\s1\outlinelevel0 Services Agreement\par
\pard\plain{\listtext 1.\tab}The fee is \'a31,200 \endash\~monthly.\par
\pard\plain{\listtext (a)\tab}Invoices are due in {\deleted sixty}thirty days.{\v hidden}\par
\pard\plain Caf\'e9 \u8364?5 \u-10179?\u-8704? and {\field{\*\fldinst HYPERLINK "x"}{\fldrslt the site}}{\*\bkmkstart b}.\par
\trowd\cellx1000\cellx2000\pard\plain\intbl Party\cell\pard\plain\intbl Role\cell\row
\trowd\cellx1000\cellx2000\pard\plain\intbl Acme | Ltd\cell\pard\plain\intbl\cell\row
\pard\plain Signed{\footnote\pard A note\par}.\par}"#;
        assert_eq!(
            extract(rtf),
            Ok((
                Format::Rtf,
                "# Services Agreement\n1. The fee is £1,200 – monthly.\n(a) Invoices are due in thirty days.\nCafé €5 😀 and the site.\n\n| Party | Role |\n| Acme \\| Ltd |  |\n\nSigned."
                    .to_owned()
            ))
        );
    }

    #[test]
    fn decodes_single_byte_code_pages_and_refuses_others() {
        let cyrillic = br"{\rtf1\ansi\ansicpg1251{\fonttbl{\f0\fcharset204 Arial;}}\f0 \'cf\'f0\'e8\'e2\'e5\'f2\par}";
        assert_eq!(extract(cyrillic), Ok((Format::Rtf, "Привет".to_owned())));
        // A font name in an unreadable code page doesn't matter; text does.
        let japanese = br"{\rtf1\ansi\ansicpg932{\fonttbl{\f0 \'82\'6c;}}Fee\par}";
        assert_eq!(extract(japanese), Ok((Format::Rtf, "Fee".to_owned())));
        let text = br"{\rtf1\ansi\ansicpg932 \'82\'a0\par}";
        assert!(matches!(
            extract(text),
            Err(DocumentError::Unreadable {
                format: Format::Rtf,
                ..
            })
        ));
    }

    #[test]
    fn bounds_nesting() {
        let mut rtf = b"{\\rtf1 ".to_vec();
        rtf.extend(std::iter::repeat_n(b'{', 10_000));
        assert_eq!(
            extract(&rtf),
            Err(DocumentError::Unreadable {
                format: Format::Rtf,
                reason: "its groups nest too deeply"
            })
        );
    }
}

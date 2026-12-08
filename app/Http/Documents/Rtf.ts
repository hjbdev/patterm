// Rich Text (.rtf). Word and LibreOffice write each list label out as text
// (`\listtext`), so labels need no numbering model; headings are paragraphs
// with an outline level. Deleted and hidden text is left out, as are the
// destinations that aren't body text: fonts, styles, pictures, headers,
// footers, footnotes, comments and field codes (their results stay). The
// Rust server's `uploads/documents/rtf.rs` matches it.
import { Builder, unreadable } from './Shared';

// Deeper groups than this are damage or an attack, not a document.
const MAX_DEPTH = 512;

// Destinations whose content isn't body text, besides any `\*` one.
const SKIPPED = new Set([
  'fonttbl', 'colortbl', 'stylesheet', 'info', 'pict', 'nonshppict', 'header', 'headerl', 'headerr', 'headerf',
  'footer', 'footerl', 'footerr', 'footerf', 'footnote', 'annotation', 'atnid', 'atnauthor', 'atndate', 'listtable',
  'listoverridetable', 'revtbl', 'rsidtbl', 'xe', 'tc', 'pn', 'filetbl'
]);

const SYMBOLS: Record<string, string> = {
  emdash: '—', endash: '–', bullet: '•', lquote: '‘', rquote: '’', ldblquote: '“', rdblquote: '”',
  emspace: ' ', enspace: ' ', qmspace: ' ', line: '\n', nestcell: ' ', nestrow: ' '
};

// The WHATWG name of each single-byte Windows code page `\'hh` can use.
// Multi-byte ones (Chinese, Japanese and Korean) aren't read. The Rust
// server decodes the same names with encoding_rs.
function encodingName(codepage: number): string | null {
  if (codepage === 874 || (codepage >= 1250 && codepage <= 1258)) return `windows-${codepage}`;
  if (codepage >= 28592 && codepage <= 28605) return `iso-8859-${codepage - 28590}`;
  return ({ 866: 'ibm866', 10000: 'macintosh', 10007: 'x-mac-cyrillic', 20866: 'koi8-r', 21866: 'koi8-u' } as Record<number, string>)[codepage] ?? null;
}

// The characters a code page gives bytes 0x80–0xFF, or null if it can't be read.
function upperHalf(codepage: number): string[] | null {
  // Latin-1, which WHATWG would read as Windows-1252.
  if (codepage === 28591) return Array.from({ length: 128 }, (_, index) => String.fromCharCode(0x80 + index));
  const name = encodingName(codepage);
  if (!name) return null;
  let decoder: TextDecoder;
  try { decoder = new TextDecoder(name); } catch { return null; }
  return Array.from({ length: 128 }, (_, index) => decoder.decode(Uint8Array.of(0x80 + index)));
}

// Formatting that lasts until its group ends.
interface State {
  skip: boolean;
  // Characters standing in for each `\u`, skipped after it.
  uc: number;
  deleted: boolean;
  hidden: boolean;
  // Inside `\listtext` or `\pntext`, where a tab separates label and text.
  label: boolean;
  outline: number | null;
  inTable: boolean;
}

export function rtfText(bytes: Buffer): string {
  return new Reader(bytes).read();
}

class Reader {
  private at = 0;
  private readonly out = new Builder();
  private readonly states: State[] = [];
  private state: State = { skip: false, uc: 1, deleted: false, hidden: false, label: false, outline: null, inTable: false };
  // Windows code page for `\'hh`: 1252 unless `\ansicpg` says otherwise.
  private codepage = 1252;
  // Its characters for bytes 0x80–0xFF, read when first needed.
  private upper: string[] | null | undefined;
  // Fallback characters still to skip after a `\u`.
  private pending = 0;
  // A high surrogate waiting for its low half.
  private high: number | null = null;
  // Whether a table row has an open cell.
  private cell = false;
  private row = false;

  constructor(private readonly bytes: Buffer) {}

  read(): string {
    while (this.at < this.bytes.length) {
      const byte = this.bytes[this.at++]!;
      if (byte === 0x7b) {
        if (this.states.length >= MAX_DEPTH) throw unreadable('rtf', 'its groups nest too deeply');
        this.states.push({ ...this.state });
        this.pending = 0;
        // `{\*\dest …}`: a destination a reader may ignore.
        if (this.bytes[this.at] === 0x5c && this.bytes[this.at + 1] === 0x2a) this.state.skip = true;
      } else if (byte === 0x7d) {
        const state = this.states.pop();
        if (state) this.state = state;
        this.pending = 0;
      } else if (byte === 0x5c) {
        this.control();
      } else if (byte !== 0x0d && byte !== 0x0a) {
        this.byte(byte);
      }
    }
    if (this.out.inParagraph()) this.endParagraph();
    return this.out.finish();
  }

  private control(): void {
    const first = this.bytes[this.at];
    if (first === undefined) return;
    if (!isLetter(first)) {
      this.at++;
      const symbol = String.fromCharCode(first);
      if (symbol === "'") {
        const hex = this.bytes.subarray(this.at, this.at + 2).toString('latin1');
        this.at += hex.length;
        if (/^[0-9a-fA-F]{2}$/.test(hex)) this.byte(parseInt(hex, 16));
      } else if (symbol === '~') this.character(' ');
      else if (symbol === '_') this.character('-');
      else if (symbol === '\\' || symbol === '{' || symbol === '}') this.character(symbol);
      else if (symbol === '\r' || symbol === '\n') this.paragraph();
      return;
    }
    const start = this.at;
    while (this.at < this.bytes.length && isLetter(this.bytes[this.at]!) && this.at - start < 32) this.at++;
    const word = this.bytes.subarray(start, this.at).toString('latin1');
    const digits = this.at;
    if (this.bytes[this.at] === 0x2d) this.at++;
    while (this.at < this.bytes.length && this.bytes[this.at]! >= 0x30 && this.bytes[this.at]! <= 0x39 && this.at - digits < 11) this.at++;
    const raw = this.bytes.subarray(digits, this.at).toString('latin1');
    const parameter = /^-?\d+$/.test(raw) ? Number(raw) : null;
    if (this.bytes[this.at] === 0x20) this.at++;
    this.word(word, parameter);
  }

  private word(word: string, parameter: number | null): void {
    if (word === 'bin') {
      // Raw bytes, whatever the destination.
      this.at = Math.min(this.bytes.length, this.at + Math.max(0, parameter ?? 0));
      return;
    }
    if (this.pending > 0) { this.pending--; return; }
    const on = parameter !== 0;
    if (SKIPPED.has(word)) { this.state.skip = true; return; }
    switch (word) {
      case 'ansicpg': this.setCodepage(parameter !== null && parameter >= 0 ? parameter : 1252); break;
      case 'mac': this.setCodepage(10000); break;
      case 'pc': this.setCodepage(437); break;
      case 'pca': this.setCodepage(850); break;
      case 'uc': this.state.uc = parameter !== null && parameter >= 0 ? Math.min(parameter, 16) : 1; break;
      case 'u': if (parameter !== null) { this.unicode(parameter); this.pending = this.state.uc; } break;
      case 'plain': this.state.deleted = false; this.state.hidden = false; break;
      case 'deleted': this.state.deleted = on; break;
      case 'v': this.state.hidden = on; break;
      case 'listtext': case 'pntext': this.state.label = true; break;
      case 'pard': this.state.outline = null; this.state.inTable = false; break;
      case 'outlinelevel': this.state.outline = parameter !== null && parameter >= 0 ? parameter + 1 : null; break;
      case 'intbl': this.state.inTable = true; break;
      case 'par': this.paragraph(); break;
      case 'sect': case 'page': if (this.out.inParagraph() && !this.state.inTable) this.endParagraph(); break;
      case 'tab': this.character(this.state.label ? ' ' : '\t'); break;
      case 'cell': this.endCell(); break;
      case 'row': this.endRow(); break;
      default: if (word in SYMBOLS) this.character(SYMBOLS[word]!);
    }
  }

  private setCodepage(codepage: number): void {
    this.codepage = codepage;
    this.upper = undefined;
  }

  // A byte of text, decoded by the document's code page. Text in a code page
  // that can't be read is refused rather than sent as replacement characters.
  private byte(byte: number): void {
    if (byte < 0x80) {
      this.character(byte === 0x09 && this.state.label ? ' ' : String.fromCharCode(byte));
      return;
    }
    if (this.pending > 0) { this.pending--; return; }
    if (this.state.skip || this.state.deleted || this.state.hidden) return;
    if (this.upper === undefined) this.upper = upperHalf(this.codepage);
    if (!this.upper) throw unreadable('rtf', 'its text uses an unsupported code page; save it as .docx or PDF');
    this.character(this.upper[byte - 0x80]!);
  }

  private unicode(code: number): void {
    const unit = code < 0 ? code + 65536 : code;
    if (unit < 0 || unit > 0xffff) return;
    if (unit >= 0xd800 && unit < 0xdc00) { this.high = unit; return; }
    const high = this.high;
    this.high = null;
    let character: string | null;
    if (high !== null && unit >= 0xdc00 && unit < 0xe000) character = String.fromCharCode(high, unit);
    else if (unit >= 0xd800 && unit < 0xe000) character = null;
    else character = String.fromCharCode(unit);
    if (character !== null) {
      this.pending = 0;
      this.character(character);
    }
  }

  private character(character: string): void {
    if (this.pending > 0) { this.pending--; return; }
    if (this.state.skip || this.state.deleted || this.state.hidden) return;
    if (this.state.inTable) {
      this.openCell();
    } else if (this.out.inTable() && !this.out.inParagraph()) {
      this.out.endTable();
    }
    if (!this.out.inParagraph()) this.out.beginParagraph();
    this.out.push(character);
  }

  private openCell(): void {
    if (!this.out.inTable()) { this.out.beginTable(); this.row = false; }
    if (!this.row) { this.out.beginRow(); this.row = true; this.cell = false; }
    if (!this.cell) { this.out.beginCell(); this.cell = true; }
  }

  // `\par`: a paragraph ends; inside a cell, the cell goes on.
  private paragraph(): void {
    if (this.state.skip) return;
    if (this.state.inTable) {
      if (this.out.inParagraph()) this.out.endParagraph(0, null);
    } else if (this.out.inParagraph()) {
      this.endParagraph();
    } else if (this.out.inTable()) {
      this.out.endTable();
    }
  }

  private endParagraph(): void {
    this.out.endParagraph(Math.min(this.state.outline ?? 0, 9), null);
  }

  private endCell(): void {
    if (this.state.skip) return;
    // An empty cell still takes its place in the row.
    if (!this.cell) { this.state.inTable = true; this.openCell(); }
    if (this.out.inParagraph()) this.out.endParagraph(0, null);
    this.cell = false;
  }

  private endRow(): void {
    if (this.state.skip) return;
    if (this.out.inParagraph()) this.out.endParagraph(0, null);
    this.row = false;
    this.cell = false;
  }
}

const isLetter = (byte: number) => (byte >= 0x41 && byte <= 0x5a) || (byte >= 0x61 && byte <= 0x7a);
